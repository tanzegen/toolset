//! binlog 变更追踪的纯逻辑：SELECT 只读校验、跨源取值规范化、追踪锚点挑选、时间范围夹取。
//! 无 I/O、无 mysql 依赖（上层负责把 mysql 值映射进来），可独立单测。

use serde::Serialize;

use crate::error::{AppError, AppResult};

// ============================ SELECT 只读校验 ============================

/// 去掉 SQL 开头的注释与空白（`-- `、`#`、`/* */` 三种形态，可叠加）。
/// 块注释未闭合视为非法。
fn strip_leading_comments(sql: &str) -> AppResult<&str> {
    let mut s = sql.trim_start();
    loop {
        if let Some(rest) = s.strip_prefix("--") {
            s = rest.split_once('\n').map(|(_, r)| r).unwrap_or("");
        } else if let Some(rest) = s.strip_prefix('#') {
            s = rest.split_once('\n').map(|(_, r)| r).unwrap_or("");
        } else if let Some(rest) = s.strip_prefix("/*") {
            s = rest
                .split_once("*/")
                .map(|(_, r)| r)
                .ok_or_else(|| AppError::Invalid("SQL 块注释未闭合".to_string()))?;
        } else {
            return Ok(s);
        }
        s = s.trim_start();
    }
}

/// 首关键字判定：`kw` 之后必须是边界（非字母数字下划线）。
fn starts_with_keyword(s: &str, kw: &str) -> bool {
    s.len() >= kw.len()
        && s.as_bytes()[..kw.len()].eq_ignore_ascii_case(kw.as_bytes())
        && s[kw.len()..]
            .chars()
            .next()
            .map_or(true, |c| !c.is_ascii_alphanumeric() && c != '_')
}

/// 校验用户输入为「单条只读 SELECT」，通过则返回清理后的语句（去注释、去尾分号）。
/// 规则：
/// - 去开头注释后，首关键字必须为 SELECT（WITH 亦被拒：MySQL 8 中 WITH 可前缀 UPDATE/DELETE）；
/// - 去掉一个尾分号后，语句内不得再出现 `;`（防多语句拼接；字符串字面量中的分号也会被保守拒绝）；
/// - 拒绝 `INTO OUTFILE` / `INTO DUMPFILE`（服务器端写文件）。
/// 会话层另有 `transaction_read_only=ON` 兜底，本函数是第一道门。
pub fn validate_select(sql: &str) -> AppResult<String> {
    let s = strip_leading_comments(sql)?.trim_end();
    let s = s.strip_suffix(';').map(str::trim_end).unwrap_or(s);
    if s.is_empty() {
        return Err(AppError::Invalid("请输入 SELECT 语句".to_string()));
    }
    if !starts_with_keyword(s, "SELECT") {
        return Err(AppError::Invalid("仅允许 SELECT 查询".to_string()));
    }
    if s.contains(';') {
        return Err(AppError::Invalid("不允许多条语句".to_string()));
    }
    let squashed = s.split_whitespace().collect::<Vec<_>>().join(" ").to_uppercase();
    if squashed.contains("INTO OUTFILE") || squashed.contains("INTO DUMPFILE") {
        return Err(AppError::Invalid("不允许 INTO OUTFILE / DUMPFILE".to_string()));
    }
    Ok(s.to_string())
}

// ============================ 取值规范化（跨源比较形） ============================

/// 规范化比较形：SELECT 端与 binlog 端的列值分别映射到此形后比对锚点。
/// 两侧必须走同一套构造函数，等值即认定同一行。
/// Hash 供批量追踪用：锚点元组 → 下标的 HashMap，逐行 O(1) 命中判定。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum CanonValue {
    Null,
    /// 有符号/无符号整数统一收敛
    Int(i128),
    /// 小数/浮点的规范化文本（去尾零、-0 归一、去前导 +）
    Num(String),
    /// UTF-8 文本（VARCHAR/CHAR/TEXT 等）
    Text(String),
    /// 非 UTF-8 字节串（BINARY/BLOB 等）
    Bytes(Vec<u8>),
    /// 时间文本 `YYYY-MM-DD HH:MM:SS[.ffffff]`，小数秒去尾零
    Time(String),
}

impl CanonValue {
    pub fn int(v: i64) -> Self {
        CanonValue::Int(v as i128)
    }

    pub fn uint(v: u64) -> Self {
        CanonValue::Int(v as i128)
    }

    /// DECIMAL/FLOAT/DOUBLE 的文本形态规范化：
    /// `"10.50"` 与 `"10.5"` 等值、`"-0"` 归一为 `"0"`、`"+3"` 归一为 `"3"`。
    pub fn num(s: &str) -> Self {
        let t = s.trim();
        let t = t.strip_prefix('+').unwrap_or(t);
        let mut out = if t.contains('.') {
            t.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            t.to_string()
        };
        if out.is_empty() || out == "-" || out == "-0" {
            out = "0".to_string();
        }
        // 纯整数形态直接并入 Int，使 DECIMAL(10,0) 与 INT 等值可比
        if let Ok(i) = out.parse::<i128>() {
            return CanonValue::Int(i);
        }
        CanonValue::Num(out)
    }

    /// 字节串：合法 UTF-8 → Text，否则 Bytes。两侧同规则即一致。
    pub fn text_or_bytes(b: &[u8]) -> Self {
        match std::str::from_utf8(b) {
            Ok(s) => CanonValue::Text(s.to_string()),
            Err(_) => CanonValue::Bytes(b.to_vec()),
        }
    }

    /// 时间文本：小数秒去尾零（`10:00:00.000000` ≡ `10:00:00`）。
    pub fn time(s: &str) -> Self {
        let t = s.trim();
        let out = if t.contains('.') {
            t.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            t.to_string()
        };
        CanonValue::Time(out)
    }
}

/// 锚点输入值（前端点选行回传或手动输入的文本）→ 按列类型的规范化比较形。
/// `data_type` 为 information_schema.COLUMNS.DATA_TYPE（小写）。
/// 与扫描侧的 binlog 值规范化走同一套 CanonValue 规则，两侧等值即认定同一行。
pub fn canon_from_input(s: &str, data_type: &str) -> CanonValue {
    match data_type {
        "tinyint" | "smallint" | "mediumint" | "int" | "bigint" | "year" => s
            .trim()
            .parse::<i128>()
            .map(CanonValue::Int)
            .unwrap_or_else(|_| CanonValue::Text(s.trim().to_string())),
        "decimal" | "float" | "double" => CanonValue::num(s),
        // DATE 列只取日期部分（binlog 侧同样只格式化日期）
        "date" => CanonValue::time(s.trim().split_whitespace().next().unwrap_or("")),
        "datetime" | "timestamp" | "time" => CanonValue::time(s),
        _ => CanonValue::Text(s.trim().to_string()),
    }
}

// ============================ 追踪锚点挑选 ============================

/// information_schema.STATISTICS 的一行（上层查询映射进来，按 index_name、seq_in_index 有序）。
#[derive(Debug, Clone)]
pub struct IndexColumn {
    pub index_name: String,
    pub non_unique: bool,
    pub nullable: bool,
    pub column_name: String,
}

/// 追踪锚点：主键，或退化的非空唯一键（RQ-005 / CQ-004）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Anchor {
    /// "primary" | "unique"
    pub kind: String,
    /// 索引名（PRIMARY 或唯一键名）
    pub name: String,
    /// 锚点列名，按索引内次序
    pub columns: Vec<String>,
}

/// 挑选锚点：PRIMARY 优先；无主键时取首个「全列 NOT NULL」的唯一索引；皆无 → None（不可追踪）。
pub fn pick_anchor(cols: &[IndexColumn]) -> Option<Anchor> {
    let mut groups: Vec<(&str, Vec<&IndexColumn>)> = Vec::new();
    for c in cols {
        match groups.iter_mut().find(|(n, _)| *n == c.index_name) {
            Some((_, v)) => v.push(c),
            None => groups.push((c.index_name.as_str(), vec![c])),
        }
    }
    if let Some((_, v)) = groups.iter().find(|(n, _)| *n == "PRIMARY") {
        return Some(Anchor {
            kind: "primary".to_string(),
            name: "PRIMARY".to_string(),
            columns: v.iter().map(|c| c.column_name.clone()).collect(),
        });
    }
    groups
        .iter()
        .find(|(_, v)| v.iter().all(|c| !c.non_unique && !c.nullable))
        .map(|(n, v)| Anchor {
            kind: "unique".to_string(),
            name: n.to_string(),
            columns: v.iter().map(|c| c.column_name.clone()).collect(),
        })
}

// ============================ 时间范围夹取 ============================

/// 请求的起止时间对保留起点的夹取结果（RQ-008）。
#[derive(Debug, PartialEq)]
pub enum ClampResult {
    /// 起止倒置，或整段早于保留起点：无可查范围
    Empty,
    Ok {
        from: u32,
        to: u32,
        /// 起点被抬升到保留起点
        narrowed: bool,
    },
}

pub fn clamp_range(from_ts: u32, to_ts: u32, earliest_ts: u32) -> ClampResult {
    if from_ts > to_ts || to_ts < earliest_ts {
        return ClampResult::Empty;
    }
    let from = from_ts.max(earliest_ts);
    ClampResult::Ok {
        from,
        to: to_ts,
        narrowed: from != from_ts,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // —— validate_select ——

    #[test]
    fn select_accepts_common_forms() {
        assert!(validate_select("SELECT * FROM t WHERE id=1").is_ok());
        assert!(validate_select("select id,name from t limit 10;").is_ok());
        assert!(validate_select("  -- 注释\n# another\n/* block */ SELECT 1").is_ok());
        assert!(validate_select("SELECT*FROM t").is_ok()); // 紧凑写法首关键字边界为 '*'
        // 清理效果：去注释与尾分号
        assert_eq!(validate_select("/*x*/ SELECT 1;").unwrap(), "SELECT 1");
    }

    #[test]
    fn select_rejects_non_select_and_multi_stmt() {
        assert!(validate_select("UPDATE t SET a=1").is_err());
        assert!(validate_select("DELETE FROM t").is_err());
        assert!(validate_select("WITH c AS (SELECT 1) SELECT * FROM c").is_err()); // WITH 可前缀写语句，保守拒绝
        assert!(validate_select("SELECT 1; DROP TABLE t").is_err());
        assert!(validate_select("SELECTX FROM t").is_err()); // 非关键字边界
        assert!(validate_select("").is_err());
        assert!(validate_select("/* 未闭合").is_err());
    }

    #[test]
    fn select_rejects_outfile() {
        assert!(validate_select("SELECT * FROM t INTO OUTFILE '/tmp/x'").is_err());
        assert!(validate_select("select 1 into\n  dumpfile 'x'").is_err());
    }

    // —— CanonValue ——

    #[test]
    fn canon_int_unifies_widths_and_signs() {
        assert_eq!(CanonValue::int(1), CanonValue::uint(1));
        assert_ne!(CanonValue::int(-1), CanonValue::uint(1));
    }

    #[test]
    fn canon_num_trims_trailing_zeros() {
        assert_eq!(CanonValue::num("10.50"), CanonValue::num("10.5"));
        assert_eq!(CanonValue::num("10.00"), CanonValue::int(10)); // 整值并入 Int
        assert_eq!(CanonValue::num("-0"), CanonValue::int(0));
        assert_eq!(CanonValue::num("+3"), CanonValue::int(3));
        assert_ne!(CanonValue::num("10.5"), CanonValue::num("10.51"));
    }

    #[test]
    fn canon_text_or_bytes_by_utf8() {
        assert_eq!(
            CanonValue::text_or_bytes("alice".as_bytes()),
            CanonValue::Text("alice".to_string())
        );
        assert_eq!(
            CanonValue::text_or_bytes(&[0xff, 0xfe]),
            CanonValue::Bytes(vec![0xff, 0xfe])
        );
    }

    #[test]
    fn canon_tuple_hashmap_lookup_across_forms() {
        // 批量追踪：锚点元组 → 下标；不同书写形（05 / 5、10.50 / 10.5）落到同一键
        let mut map = std::collections::HashMap::new();
        map.insert(vec![canon_from_input("05", "int"), canon_from_input("10.50", "decimal")], 0u32);
        let key = vec![CanonValue::int(5), CanonValue::num("10.5")];
        assert_eq!(map.get(&key).copied(), Some(0));
        assert!(map.get(&vec![CanonValue::int(6), CanonValue::num("10.5")]).is_none());
    }

    #[test]
    fn canon_time_trims_fraction_zeros() {
        assert_eq!(
            CanonValue::time("2026-07-09 10:00:00.000000"),
            CanonValue::time("2026-07-09 10:00:00")
        );
        assert_ne!(
            CanonValue::time("2026-07-09 10:00:00.5"),
            CanonValue::time("2026-07-09 10:00:00")
        );
        assert_eq!(CanonValue::Null, CanonValue::Null);
    }

    // —— canon_from_input ——

    #[test]
    fn input_canon_by_column_type() {
        assert_eq!(canon_from_input("1", "int"), CanonValue::int(1));
        assert_eq!(canon_from_input(" 42 ", "bigint"), CanonValue::int(42));
        assert_eq!(canon_from_input("10.5", "decimal"), CanonValue::num("10.50")); // 尾零对齐
        assert_eq!(
            canon_from_input("2026-07-09 00:00:00", "date"),
            CanonValue::time("2026-07-09")
        );
        assert_eq!(
            canon_from_input("alice", "varchar"),
            CanonValue::Text("alice".to_string())
        );
        // 非法整数输入退化为文本（不 panic、恒不匹配整数值）
        assert_eq!(
            canon_from_input("abc", "int"),
            CanonValue::Text("abc".to_string())
        );
    }

    // —— pick_anchor ——

    fn ic(index: &str, non_unique: bool, nullable: bool, col: &str) -> IndexColumn {
        IndexColumn {
            index_name: index.into(),
            non_unique,
            nullable,
            column_name: col.into(),
        }
    }

    #[test]
    fn anchor_prefers_primary() {
        let cols = vec![
            ic("uk_name", false, false, "name"),
            ic("PRIMARY", false, false, "id"),
            ic("PRIMARY", false, false, "sub_id"),
        ];
        let a = pick_anchor(&cols).unwrap();
        assert_eq!(a.kind, "primary");
        assert_eq!(a.columns, vec!["id", "sub_id"]); // 复合主键保序
    }

    #[test]
    fn anchor_falls_back_to_first_notnull_unique() {
        let cols = vec![
            ic("uk_nullable", false, true, "email"), // 可空唯一键不合格
            ic("idx_normal", true, false, "name"),   // 普通索引不合格
            ic("uk_code", false, false, "code"),
        ];
        let a = pick_anchor(&cols).unwrap();
        assert_eq!(a.kind, "unique");
        assert_eq!(a.name, "uk_code");
        assert_eq!(a.columns, vec!["code"]);
    }

    #[test]
    fn anchor_none_when_no_candidate() {
        assert_eq!(pick_anchor(&[]), None);
        let cols = vec![ic("idx_a", true, false, "a"), ic("uk_b", false, true, "b")];
        assert_eq!(pick_anchor(&cols), None);
    }

    // —— clamp_range ——

    #[test]
    fn clamp_passes_through_when_in_retention() {
        assert_eq!(
            clamp_range(100, 200, 50),
            ClampResult::Ok { from: 100, to: 200, narrowed: false }
        );
    }

    #[test]
    fn clamp_narrows_from_to_earliest() {
        assert_eq!(
            clamp_range(10, 200, 50),
            ClampResult::Ok { from: 50, to: 200, narrowed: true }
        );
    }

    #[test]
    fn clamp_empty_when_expired_or_inverted() {
        assert_eq!(clamp_range(10, 40, 50), ClampResult::Empty); // 整段过期
        assert_eq!(clamp_range(200, 100, 50), ClampResult::Empty); // 起止倒置
    }
}
