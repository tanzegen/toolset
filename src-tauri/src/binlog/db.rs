//! MySQL 查询侧：建连（只读会话）、库/表/列/锚点元数据、行浏览分页、受限 SELECT、预检聚合。
//!
//! 浏览与检索走文本协议（值以服务器格式化文本到达），展示零转换；
//! 锚点比较的规范化在 `toolset_core::binlogscan`（按列类型），两侧走同一套规则。

use mysql_async::prelude::*;
use mysql_async::{Compression, Conn, Opts, OptsBuilder, Row, Value};
use serde::Serialize;

use toolset_core::binlogscan::{pick_anchor, Anchor, IndexColumn};
use toolset_core::error::{AppError, AppResult};

/// 单元格完整值上限（64KiB，超过截断并标记）。
const CELL_CAP: usize = 64 * 1024;
/// SELECT 检索强制行数上限（RQ-007）。
pub const MAX_QUERY_ROWS: usize = 500;
/// 行浏览单页上限。
pub const MAX_PAGE_SIZE: u32 = 500;

/// 统一错误映射：MySQL 错误 → 可读 AppError。
pub fn db_err(e: mysql_async::Error) -> AppError {
    AppError::Invalid(format!("MySQL：{e}"))
}

/// 标识符转义：反引号包裹，内部反引号翻倍。
pub fn quote_ident(s: &str) -> String {
    format!("`{}`", s.replace('`', "``"))
}

pub fn build_opts(host: &str, port: u16, user: &str, pass: Option<String>, compress: bool) -> Opts {
    OptsBuilder::default()
        .ip_or_hostname(host.to_string())
        .tcp_port(port)
        .user(Some(user.to_string()))
        .pass(pass)
        // 压缩传输：行像文本压缩比高，远程扫描省数倍流量（实测本地回环零损耗）
        .compression(if compress { Some(Compression::fast()) } else { None })
        .into()
}

/// 建立查询用连接：会话强制只读（自动提交下服务器拒绝任何表写入）。
/// 语句形式 `SET SESSION TRANSACTION READ ONLY` 兼容 5.7 全系（变量名 5.7.20 才引入）。
pub async fn connect_ro(opts: Opts) -> AppResult<Conn> {
    let mut conn = Conn::new(opts).await.map_err(db_err)?;
    conn.query_drop("SET SESSION TRANSACTION READ ONLY")
        .await
        .map_err(db_err)?;
    Ok(conn)
}

// ============================ 元数据 ============================

/// 列出数据库：information_schema / performance_schema / sys 为虚拟/统计库，
/// 不产生 binlog 行事件，过滤不展示（RQ-004）。
pub async fn list_databases(conn: &mut Conn) -> AppResult<Vec<String>> {
    let dbs: Vec<String> = conn.query("SHOW DATABASES").await.map_err(db_err)?;
    const SYSTEM_DBS: [&str; 3] = ["information_schema", "performance_schema", "sys"];
    Ok(dbs
        .into_iter()
        .filter(|d| !SYSTEM_DBS.iter().any(|s| d.eq_ignore_ascii_case(s)))
        .collect())
}

/// 表信息：名称 + 追踪锚点（无锚点 = 不可追踪，RQ-005/015）。
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct TableInfo {
    pub name: String,
    pub anchor: Option<Anchor>,
}

/// 列出某库全部基表并标注锚点（视图无 binlog 行事件，排除）。
pub async fn list_tables(conn: &mut Conn, db: &str) -> AppResult<Vec<TableInfo>> {
    let names: Vec<String> = conn
        .exec(
            "SELECT TABLE_NAME FROM information_schema.TABLES \
             WHERE TABLE_SCHEMA = ? AND TABLE_TYPE = 'BASE TABLE' ORDER BY TABLE_NAME",
            (db,),
        )
        .await
        .map_err(db_err)?;
    // 一次拉全库索引元数据（含列可空性），按表分组挑锚点
    let idx_rows: Vec<(String, String, i64, String, String)> = conn
        .exec(
            "SELECT s.TABLE_NAME, s.INDEX_NAME, s.NON_UNIQUE, s.COLUMN_NAME, c.IS_NULLABLE \
             FROM information_schema.STATISTICS s \
             JOIN information_schema.COLUMNS c \
               ON c.TABLE_SCHEMA = s.TABLE_SCHEMA AND c.TABLE_NAME = s.TABLE_NAME \
              AND c.COLUMN_NAME = s.COLUMN_NAME \
             WHERE s.TABLE_SCHEMA = ? \
             ORDER BY s.TABLE_NAME, s.INDEX_NAME, s.SEQ_IN_INDEX",
            (db,),
        )
        .await
        .map_err(db_err)?;
    Ok(names
        .into_iter()
        .map(|name| {
            let cols: Vec<IndexColumn> = idx_rows
                .iter()
                .filter(|(t, ..)| *t == name)
                .map(|(_, index_name, non_unique, column_name, is_nullable)| IndexColumn {
                    index_name: index_name.clone(),
                    non_unique: *non_unique != 0,
                    nullable: is_nullable.eq_ignore_ascii_case("YES"),
                    column_name: column_name.clone(),
                })
                .collect();
            let anchor = pick_anchor(&cols);
            TableInfo { name, anchor }
        })
        .collect())
}

/// 单表锚点（扫描/浏览前服务端权威判定，不信任前端回传）。
pub async fn table_anchor(conn: &mut Conn, db: &str, table: &str) -> AppResult<Option<Anchor>> {
    let idx_rows: Vec<(String, i64, String, String)> = conn
        .exec(
            "SELECT s.INDEX_NAME, s.NON_UNIQUE, s.COLUMN_NAME, c.IS_NULLABLE \
             FROM information_schema.STATISTICS s \
             JOIN information_schema.COLUMNS c \
               ON c.TABLE_SCHEMA = s.TABLE_SCHEMA AND c.TABLE_NAME = s.TABLE_NAME \
              AND c.COLUMN_NAME = s.COLUMN_NAME \
             WHERE s.TABLE_SCHEMA = ? AND s.TABLE_NAME = ? \
             ORDER BY s.INDEX_NAME, s.SEQ_IN_INDEX",
            (db, table),
        )
        .await
        .map_err(db_err)?;
    let cols: Vec<IndexColumn> = idx_rows
        .into_iter()
        .map(|(index_name, non_unique, column_name, is_nullable)| IndexColumn {
            index_name,
            non_unique: non_unique != 0,
            nullable: is_nullable.eq_ignore_ascii_case("YES"),
            column_name,
        })
        .collect();
    Ok(pick_anchor(&cols))
}

/// 列元数据（按 ordinal 序，列序即 binlog 行像的列序）。
pub struct ColumnMeta {
    pub name: String,
    /// information_schema DATA_TYPE（小写，如 int / decimal / varchar / datetime）
    pub data_type: String,
    /// 列注释（无则空串）
    pub comment: String,
}

pub async fn table_columns(conn: &mut Conn, db: &str, table: &str) -> AppResult<Vec<ColumnMeta>> {
    let rows: Vec<(String, String, String)> = conn
        .exec(
            "SELECT COLUMN_NAME, DATA_TYPE, COLUMN_COMMENT FROM information_schema.COLUMNS \
             WHERE TABLE_SCHEMA = ? AND TABLE_NAME = ? ORDER BY ORDINAL_POSITION",
            (db, table),
        )
        .await
        .map_err(db_err)?;
    if rows.is_empty() {
        return Err(AppError::Invalid(format!("表 {db}.{table} 不存在")));
    }
    Ok(rows
        .into_iter()
        .map(|(name, data_type, comment)| ColumnMeta { name, data_type, comment })
        .collect())
}

// ============================ 行浏览 / 受限 SELECT ============================

/// 单元格展示值：v = 文本（完整值 ≤64KiB），t = 是否被截断。
#[derive(Serialize, Clone)]
pub struct CellView {
    pub v: String,
    pub t: bool,
}

/// 行数据页。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RowsPage {
    pub columns: Vec<String>,
    /// 列注释（与 columns 对齐；SQL 检索结果无可靠来源，为空串）
    pub comments: Vec<String>,
    pub rows: Vec<Vec<CellView>>,
    pub has_more: bool,
    /// 受限 SELECT 达到行数上限被截断
    pub capped: bool,
}

/// 行浏览：锚点序分页（无锚点表按自然序）。
pub async fn browse_rows(
    conn: &mut Conn,
    db: &str,
    table: &str,
    anchor: Option<&Anchor>,
    page: u32,
    page_size: u32,
) -> AppResult<RowsPage> {
    let size = page_size.clamp(1, MAX_PAGE_SIZE) as usize;
    let order = anchor
        .map(|a| {
            format!(
                " ORDER BY {}",
                a.columns.iter().map(|c| quote_ident(c)).collect::<Vec<_>>().join(", ")
            )
        })
        .unwrap_or_default();
    let sql = format!(
        "SELECT * FROM {}.{}{} LIMIT {} OFFSET {}",
        quote_ident(db),
        quote_ident(table),
        order,
        size + 1,
        page as usize * size
    );
    let (columns, mut rows, _) = run_raw_select(conn, &sql, size + 1).await?;
    let has_more = rows.len() > size;
    if has_more {
        rows.truncate(size);
    }
    // 列注释：按列名对齐（SELECT * 的列序即 ordinal 序，按名匹配更稳）
    let meta = table_columns(conn, db, table).await?;
    let comments = columns
        .iter()
        .map(|name| {
            meta.iter()
                .find(|m| &m.name == name)
                .map(|m| m.comment.clone())
                .unwrap_or_default()
        })
        .collect();
    Ok(RowsPage { columns, comments, rows, has_more, capped: false })
}

/// 受限 SELECT：语句校验在命令层（core::validate_select），此处执行并强制行数上限。
/// 达到上限即停读（capped=true）；调用方随后丢弃连接，无需排干结果集。
pub async fn run_user_query(conn: &mut Conn, sql: &str) -> AppResult<RowsPage> {
    let (columns, rows, capped) = run_raw_select(conn, sql, MAX_QUERY_ROWS).await?;
    let comments = vec![String::new(); columns.len()];
    Ok(RowsPage { columns, comments, rows, has_more: false, capped })
}

async fn run_raw_select(
    conn: &mut Conn,
    sql: &str,
    cap: usize,
) -> AppResult<(Vec<String>, Vec<Vec<CellView>>, bool)> {
    let mut result = conn.query_iter(sql).await.map_err(db_err)?;
    let columns: Vec<String> = result
        .columns()
        .map(|cs| cs.iter().map(|c| c.name_str().to_string()).collect())
        .unwrap_or_default();
    let mut rows: Vec<Vec<CellView>> = Vec::new();
    let mut capped = false;
    while let Some(row) = result.next().await.map_err(db_err)? {
        if rows.len() >= cap {
            capped = true;
            break;
        }
        rows.push(row_cells(row));
    }
    Ok((columns, rows, capped))
}

fn row_cells(row: Row) -> Vec<CellView> {
    row.unwrap().iter().map(value_cell).collect()
}

/// mysql Value → 展示单元格（文本协议下多为 Bytes；binlog 侧亦复用本函数展示类型化值）。
pub fn value_cell(v: &Value) -> CellView {
    match v {
        Value::NULL => CellView { v: "NULL".to_string(), t: false },
        Value::Bytes(b) => bytes_cell(b),
        Value::Int(i) => CellView { v: i.to_string(), t: false },
        Value::UInt(u) => CellView { v: u.to_string(), t: false },
        Value::Float(f) => CellView { v: f.to_string(), t: false },
        Value::Double(d) => CellView { v: d.to_string(), t: false },
        Value::Date(y, mo, d, h, mi, s, us) => CellView {
            v: fmt_datetime(*y, *mo, *d, *h, *mi, *s, *us),
            t: false,
        },
        Value::Time(neg, days, h, m, s, us) => CellView {
            v: fmt_time(*neg, *days, *h, *m, *s, *us),
            t: false,
        },
    }
}

fn bytes_cell(b: &[u8]) -> CellView {
    match std::str::from_utf8(b) {
        Ok(s) => {
            if s.len() <= CELL_CAP {
                CellView { v: s.to_string(), t: false }
            } else {
                let cut: String = s.chars().take(CELL_CAP / 4).collect();
                CellView { v: cut, t: true }
            }
        }
        Err(_) => {
            // 非 UTF-8 二进制：十六进制展示
            let cap = (CELL_CAP / 2 - 2).min(b.len());
            let hex: String = b[..cap].iter().map(|x| format!("{x:02x}")).collect();
            CellView { v: format!("0x{hex}"), t: cap < b.len() }
        }
    }
}

pub fn fmt_datetime(y: u16, mo: u8, d: u8, h: u8, mi: u8, s: u8, us: u32) -> String {
    if us > 0 {
        format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}.{us:06}")
    } else {
        format!("{y:04}-{mo:02}-{d:02} {h:02}:{mi:02}:{s:02}")
    }
}

pub fn fmt_time(neg: bool, days: u32, h: u8, m: u8, s: u8, us: u32) -> String {
    let sign = if neg { "-" } else { "" };
    let hh = days * 24 + u32::from(h);
    if us > 0 {
        format!("{sign}{hh:02}:{m:02}:{s:02}.{us:06}")
    } else {
        format!("{sign}{hh:02}:{m:02}:{s:02}")
    }
}

// ============================ 预检 ============================

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct PreflightItem {
    pub key: String,
    /// pass | warn | fail
    pub status: String,
    pub title: String,
    pub detail: String,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct PreflightReport {
    pub items: Vec<PreflightItem>,
    /// binlog 保留起点（最早文件首事件时间戳，epoch 秒）；binlog 不可用时缺省
    pub earliest_ts: Option<u32>,
    /// 无 fail 项即可追踪
    pub ok: bool,
}

fn item(key: &str, status: &str, title: &str, detail: String) -> PreflightItem {
    PreflightItem {
        key: key.to_string(),
        status: status.to_string(),
        title: title.to_string(),
        detail,
    }
}

/// 预检聚合（RQ-013/014）：binlog 开关、格式、行像、复制权限（GRANTS 关键字 + SHOW BINARY LOGS 实测）、保留期。
/// `opts` 用于探测最早文件首事件时间戳（需另开复制流连接）。
pub async fn preflight(conn: &mut Conn, opts: Opts) -> AppResult<PreflightReport> {
    let mut items = Vec::new();

    // 1. log_bin
    let log_bin: i64 = conn
        .query_first("SELECT @@log_bin")
        .await
        .map_err(db_err)?
        .unwrap_or(0);
    if log_bin == 1 {
        items.push(item("logBin", "pass", "binlog 已开启", String::new()));
    } else {
        items.push(item(
            "logBin",
            "fail",
            "binlog 未开启",
            "服务器未开启二进制日志。需在 my.ini/my.cnf 的 [mysqld] 段配置 log-bin=mysql-bin 与 server-id=1 并重启。".to_string(),
        ));
    }

    // 2. binlog_format
    let format: String = conn
        .query_first("SELECT @@binlog_format")
        .await
        .map_err(db_err)?
        .unwrap_or_default();
    if format.eq_ignore_ascii_case("ROW") {
        items.push(item("format", "pass", "binlog_format = ROW", String::new()));
    } else {
        items.push(item(
            "format",
            "fail",
            &format!("binlog_format = {format}"),
            "行级追踪要求 ROW 格式（STATEMENT/MIXED 只记 SQL 文本，无法还原行历史）。执行 SET GLOBAL binlog_format=ROW（仅对新会话生效）或写入配置并重启。".to_string(),
        ));
    }

    // 3. binlog_row_image
    let row_image: String = conn
        .query_first("SELECT @@binlog_row_image")
        .await
        .map_err(db_err)?
        .unwrap_or_else(|| "FULL".to_string());
    if row_image.eq_ignore_ascii_case("FULL") {
        items.push(item("rowImage", "pass", "binlog_row_image = FULL", String::new()));
    } else {
        items.push(item(
            "rowImage",
            "warn",
            &format!("binlog_row_image = {row_image}"),
            "UPDATE 事件仅记录部分列，快照模式的完整行状态会有字段缺口（RQ-014）。".to_string(),
        ));
    }

    // 4. 复制权限：GRANTS 关键字判定 REPLICATION SLAVE；SHOW BINARY LOGS 实测 REPLICATION CLIENT
    let grants: Vec<String> = conn
        .query("SHOW GRANTS FOR CURRENT_USER()")
        .await
        .unwrap_or_default();
    let all_grants = grants.join("\n").to_uppercase();
    let has_all = all_grants.contains("ALL PRIVILEGES ON *.*");
    let repl_slave = has_all || all_grants.contains("REPLICATION SLAVE");
    let grant_hint = "需要授权：GRANT REPLICATION SLAVE, REPLICATION CLIENT ON *.* TO '用户'@'主机';";

    let mut earliest_ts: Option<u32> = None;
    let mut binary_logs_ok = false;
    if log_bin == 1 {
        match conn.query::<Row, _>("SHOW BINARY LOGS").await {
            Ok(rows) if !rows.is_empty() => {
                binary_logs_ok = true;
                if let Some(first) = rows[0].get::<String, _>(0) {
                    earliest_ts = super::scan::probe_first_ts(opts.clone(), &first).await.ok();
                }
            }
            Ok(_) => binary_logs_ok = true, // 空列表：权限有、日志刚清空
            Err(_) => {}
        }
    }
    match (repl_slave, binary_logs_ok || has_all || all_grants.contains("REPLICATION CLIENT")) {
        (true, true) => items.push(item(
            "privileges",
            "pass",
            "复制权限具备",
            "REPLICATION SLAVE + REPLICATION CLIENT 校验通过。".to_string(),
        )),
        (false, _) => items.push(item(
            "privileges",
            "fail",
            "缺少 REPLICATION SLAVE 权限",
            format!("无法以复制客户端读取 binlog 流。{grant_hint}"),
        )),
        (true, false) => items.push(item(
            "privileges",
            "fail",
            "缺少 REPLICATION CLIENT 权限",
            format!("SHOW BINARY LOGS 被拒绝。{grant_hint}"),
        )),
    }

    // 5. 保留期（8.x binlog_expire_logs_seconds / 5.7 expire_logs_days）
    let expire_secs: Option<i64> = conn
        .query_first("SELECT @@binlog_expire_logs_seconds")
        .await
        .ok()
        .flatten();
    let expire_days: Option<i64> = conn
        .query_first("SELECT @@expire_logs_days")
        .await
        .ok()
        .flatten();
    let retention = match (expire_secs, expire_days) {
        (Some(s), _) if s > 0 => format!("配置保留 {} 天", s / 86400),
        (_, Some(d)) if d > 0 => format!("配置保留 {d} 天"),
        _ => "未配置自动清理（保留至手动清除）".to_string(),
    };
    items.push(item(
        "retention",
        "pass",
        "binlog 保留期",
        format!("{retention}；实际可查起点以最早保留文件为准。"),
    ));

    let ok = !items.iter().any(|i| i.status == "fail");
    Ok(PreflightReport { items, earliest_ts, ok })
}
