//! binlog 复制流扫描：逐文件起点探测、事件解码、锚点匹配、Channel 帧推送、终点停止。
//!
//! 关键行为（DR-002/DR-005，穿刺实测背书）：
//! - dump 起始服务器先发 fake Rotate（ts=0）再发目标文件 FDE（真实 ts）→ 探测取首个 ts≠0 事件；
//! - 复制流到实时末尾会阻塞等新事件 → 以扫描启动时捕获的「末文件+大小」为硬终点；
//! - 事件时间戳超过范围上限即停；范围起点之前的事件只计进度不解行。

use futures_util::StreamExt;
use mysql_async::binlog::events::{EventData, RowsEventData};
use mysql_async::binlog::row::BinlogRow;
use mysql_async::binlog::value::BinlogValue;
use mysql_async::{BinlogStreamRequest, Conn, Opts, Value};
use serde::Serialize;
use tauri::ipc::Channel;

use toolset_core::binlogscan::CanonValue;
use toolset_core::error::{AppError, AppResult};

use super::db::{db_err, fmt_datetime, fmt_time, value_cell, CellView};

/// dump 连接的 server_id：随机高位值，避免与真实副本/残留 dump 线程撞车（撞 id 会互踢）。
fn rand_server_id() -> u32 {
    let b = uuid::Uuid::new_v4();
    u32::from_le_bytes(b.as_bytes()[..4].try_into().unwrap()) | 0x8000_0000
}

/// 读取某 binlog 文件首个真实事件的时间戳（≈文件创建时间）。每文件仅拉取头部几十字节。
pub async fn probe_first_ts(opts: Opts, file: &str) -> AppResult<u32> {
    let conn = Conn::new(opts).await.map_err(db_err)?;
    let mut stream = conn
        .get_binlog_stream(
            BinlogStreamRequest::new(rand_server_id())
                .with_filename(file.as_bytes())
                .with_pos(4),
        )
        .await
        .map_err(db_err)?;
    let mut n = 0u8;
    while let Some(ev) = stream.next().await {
        let ev = ev.map_err(|e| AppError::Invalid(format!("读取 binlog 事件失败：{e}")))?;
        let ts = ev.header().timestamp();
        if ts != 0 {
            return Ok(ts);
        }
        n += 1;
        if n > 8 {
            break;
        }
    }
    Err(AppError::Invalid(format!("无法读取 {file} 的首事件时间戳")))
}

// ============================ 扫描计划与帧 ============================

/// 扫描计划（命令层组装：锚点/列元数据服务端权威判定，时间范围已夹取）。
pub struct ScanPlan {
    pub db: String,
    pub table: String,
    /// 当前表结构列名（ordinal 序 = binlog 行像列序）
    pub col_names: Vec<String>,
    /// 当前表结构列类型（information_schema DATA_TYPE，小写）
    pub col_types: Vec<String>,
    /// 锚点列在当前表结构中的下标
    pub anchor_idx: Vec<usize>,
    /// 锚点期望值（已按列类型规范化）
    pub anchor_canons: Vec<CanonValue>,
    pub from_ts: u32,
    pub to_ts: u32,
    /// 参与扫描的文件（起始文件..=末文件，含捕获时大小）
    pub files: Vec<(String, u64)>,
    pub end_file: String,
    pub end_pos: u64,
}

/// 一条命中的变更事件（RQ-009/011/012）。
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ChangeEvent {
    pub ts: u32,
    /// insert | update | delete
    pub kind: String,
    pub file: String,
    pub pos: u64,
    pub before: Option<Vec<CellView>>,
    pub after: Option<Vec<CellView>>,
    /// 事件列数与当前表结构不一致（结构漂移，列对位可能偏移，RQ-016）
    pub drift: bool,
}

/// 扫描中检测到的目标表 DDL（RQ-016 精确提示）。
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct DdlHit {
    pub ts: u32,
    pub query: String,
}

/// Channel 推送帧。
#[derive(Serialize, Clone)]
#[serde(tag = "type", rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum ScanFrame {
    Progress { file: String, bytes_done: u64, bytes_total: u64 },
    Event { event: ChangeEvent },
    Done { events: u32, stmt_skipped: u32, ddl_seen: Vec<DdlHit> },
    Error { message: String },
}

// ============================ 扫描主体 ============================

/// 扫描任务入口：错误统一转 Error 帧（任务在后台 spawn，无处返回 Result）。
pub async fn run_scan(opts: Opts, plan: ScanPlan, ch: Channel<ScanFrame>) {
    if let Err(e) = scan_inner(opts, &plan, &ch).await {
        let _ = ch.send(ScanFrame::Error { message: e.to_string() });
    }
}

async fn scan_inner(opts: Opts, plan: &ScanPlan, ch: &Channel<ScanFrame>) -> AppResult<()> {
    let bytes_total: u64 = plan.files.iter().map(|(_, s)| *s).sum();
    let start = plan
        .files
        .first()
        .ok_or_else(|| AppError::Invalid("扫描文件列表为空".to_string()))?
        .0
        .clone();

    let conn = Conn::new(opts).await.map_err(db_err)?;
    let mut stream = conn
        .get_binlog_stream(
            BinlogStreamRequest::new(rand_server_id())
                .with_filename(start.as_bytes())
                .with_pos(4),
        )
        .await
        .map_err(db_err)?;

    let mut cur_idx: usize = 0;
    let mut cur_file = start;
    let mut events_emitted = 0u32;
    let mut stmt_skipped = 0u32;
    let mut ddl_seen: Vec<DdlHit> = Vec::new();
    let mut last_progress = 0u64;
    let table_up = plan.table.to_uppercase();

    let _ = ch.send(ScanFrame::Progress {
        file: cur_file.clone(),
        bytes_done: 0,
        bytes_total,
    });

    while let Some(ev) = stream.next().await {
        let ev = ev.map_err(|e| AppError::Invalid(format!("binlog 流中断：{e}")))?;
        let ts = ev.header().timestamp();
        let log_pos = u64::from(ev.header().log_pos());

        // 时间超上限即停（fake 事件 ts=0 不参与判断）
        if ts != 0 && ts > plan.to_ts {
            break;
        }

        match ev.read_data() {
            Ok(Some(EventData::RotateEvent(r))) => {
                let name = r.name().to_string();
                if let Some(i) = plan.files.iter().position(|(f, _)| *f == name) {
                    cur_idx = i;
                    cur_file = name;
                } else if ts != 0 {
                    // 真实轮转到了捕获窗口之外的新文件：已越过终点
                    break;
                }
            }
            Ok(Some(EventData::QueryEvent(q))) => {
                if ts >= plan.from_ts {
                    let txt = q.query();
                    let up = txt.to_uppercase();
                    let is_ddl = (up.contains("ALTER TABLE")
                        || up.contains("DROP TABLE")
                        || up.contains("RENAME TABLE")
                        || up.contains("TRUNCATE TABLE"))
                        && up.contains(&table_up);
                    if is_ddl {
                        ddl_seen.push(DdlHit {
                            ts,
                            query: txt.chars().take(300).collect(),
                        });
                    } else if ["INSERT", "UPDATE", "DELETE", "REPLACE"]
                        .iter()
                        .any(|k| up.trim_start().starts_with(k))
                    {
                        // 语句型 DML（STATEMENT/MIXED 产物）：本工具不解析，仅计数提示
                        stmt_skipped += 1;
                    }
                }
            }
            Ok(Some(EventData::RowsEvent(re))) => {
                if ts >= plan.from_ts {
                    if let Some(tme) = stream.get_tme(re.table_id()) {
                        if tme.database_name() == plan.db && tme.table_name() == plan.table {
                            let kind = match &re {
                                RowsEventData::WriteRowsEvent(_) => "insert",
                                RowsEventData::UpdateRowsEvent(_) => "update",
                                RowsEventData::DeleteRowsEvent(_) => "delete",
                                _ => "", // v1 老事件与 PARTIAL_JSON 部分更新等：不处理
                            };
                            if !kind.is_empty() {
                                // 行像是「紧凑存储」：只有 bitmap 置位的列才占一个下标
                                // （MINIMAL 行像仅含主键/变更列）。必须用 bitmap 把紧凑下标
                                // 映射回真实列下标，否则列会整体错位。
                                let ncols = tme.columns_count() as usize;
                                let before_idx: Vec<usize> = match re.columns_before_image() {
                                    Some(bits) => (0..ncols)
                                        .filter(|&i| bits.get(i).as_deref().copied().unwrap_or(false))
                                        .collect(),
                                    None => (0..ncols).collect(),
                                };
                                let after_idx: Vec<usize> = match re.columns_after_image() {
                                    Some(bits) => (0..ncols)
                                        .filter(|&i| bits.get(i).as_deref().copied().unwrap_or(false))
                                        .collect(),
                                    None => (0..ncols).collect(),
                                };
                                // 结构漂移 = 事件时刻的表列数 ≠ 当前表结构列数（RQ-016）
                                let drift = ncols != plan.col_names.len();
                                for r in re.rows(tme) {
                                    let Ok((before, after)) = r else { continue };
                                    // before 或 after 任一匹配即属于该锚点的时间线
                                    // （覆盖「主键值被改走/改来」两个方向）
                                    if row_matches(before.as_ref(), &before_idx, plan)
                                        || row_matches(after.as_ref(), &after_idx, plan)
                                    {
                                        let event = ChangeEvent {
                                            ts,
                                            kind: kind.to_string(),
                                            file: cur_file.clone(),
                                            pos: log_pos,
                                            before: before
                                                .as_ref()
                                                .map(|r| row_cells_binlog(r, &before_idx, ncols)),
                                            after: after
                                                .as_ref()
                                                .map(|r| row_cells_binlog(r, &after_idx, ncols)),
                                            drift,
                                        };
                                        events_emitted += 1;
                                        let _ = ch.send(ScanFrame::Event { event });
                                    }
                                }
                            }
                        }
                    }
                }
            }
            // 其他事件类型与解码失败的事件：跳过（不影响时间线完整性判定）
            _ => {}
        }

        if log_pos > 0 {
            let done: u64 = plan.files[..cur_idx].iter().map(|(_, s)| *s).sum::<u64>() + log_pos;
            if done.saturating_sub(last_progress) >= 1024 * 1024 {
                last_progress = done;
                let _ = ch.send(ScanFrame::Progress {
                    file: cur_file.clone(),
                    bytes_done: done.min(bytes_total),
                    bytes_total,
                });
            }
            // 硬终点：到达捕获时的末尾坐标
            if cur_file == plan.end_file && log_pos >= plan.end_pos {
                break;
            }
        }
    }

    let _ = ch.send(ScanFrame::Done {
        events: events_emitted,
        stmt_skipped,
        ddl_seen,
    });
    Ok(())
}

// ============================ 锚点匹配与行像展示 ============================

/// `real_idx`：行像紧凑下标 → 真实列下标 的映射（由列 bitmap 算出）。
/// 锚点列必须出现在本行像中且值等于期望才算匹配（MINIMAL 的 after 像常缺主键，
/// 此时靠 before 像匹配，语义不受影响）。
fn row_matches(row: Option<&BinlogRow>, real_idx: &[usize], plan: &ScanPlan) -> bool {
    let Some(row) = row else { return false };
    plan.anchor_idx
        .iter()
        .zip(&plan.anchor_canons)
        .all(|(&ai, expect)| {
            real_idx.iter().position(|&r| r == ai).map_or(false, |compact| {
                row.as_ref(compact).map_or(false, |bv| {
                    canon_from_binlog(bv, plan.col_types.get(ai).map(String::as_str).unwrap_or(""))
                        == *expect
                })
            })
        })
}

/// binlog 值 → 规范化比较形（与 core::canon_from_input 同规则，两侧等值即同一行）。
fn canon_from_binlog(bv: &BinlogValue, dt: &str) -> CanonValue {
    match bv {
        BinlogValue::Value(v) => canon_from_mysql_value(v, dt),
        // JSON 等复杂值不可为锚点：恒不匹配
        _ => CanonValue::Bytes(Vec::new()),
    }
}

fn canon_from_mysql_value(v: &Value, dt: &str) -> CanonValue {
    match v {
        Value::NULL => CanonValue::Null,
        Value::Int(i) => CanonValue::int(*i),
        Value::UInt(u) => CanonValue::uint(*u),
        Value::Float(f) => CanonValue::num(&f.to_string()),
        Value::Double(d) => CanonValue::num(&d.to_string()),
        Value::Bytes(b) => match std::str::from_utf8(b) {
            Ok(s) => match dt {
                "decimal" | "float" | "double" => CanonValue::num(s),
                "date" | "datetime" | "timestamp" | "time" => CanonValue::time(s),
                _ => CanonValue::Text(s.to_string()),
            },
            Err(_) => CanonValue::Bytes(b.to_vec()),
        },
        Value::Date(y, mo, d, h, mi, s, us) => {
            if dt == "date" {
                CanonValue::time(&format!("{y:04}-{mo:02}-{d:02}"))
            } else {
                CanonValue::time(&fmt_datetime(*y, *mo, *d, *h, *mi, *s, *us))
            }
        }
        Value::Time(neg, days, h, m, s, us) => {
            CanonValue::time(&fmt_time(*neg, *days, *h, *m, *s, *us))
        }
    }
}

/// 行像未记录列的占位文本（与前端 MISSING 常量保持一致）。
const MISSING: &str = "(未记录)";

/// binlog 行像 → 全宽展示单元格：按 `real_idx` 把紧凑值放回真实列位，
/// 行像未含的列（MINIMAL）补「(未记录)」占位（RQ-014），保证与列名严格对位。
fn row_cells_binlog(row: &BinlogRow, real_idx: &[usize], ncols: usize) -> Vec<CellView> {
    let mut cells = vec![CellView { v: MISSING.to_string(), t: false }; ncols];
    for (compact, &ri) in real_idx.iter().enumerate() {
        if ri >= ncols {
            continue;
        }
        cells[ri] = match row.as_ref(compact) {
            None => CellView { v: MISSING.to_string(), t: false },
            Some(BinlogValue::Value(v)) => value_cell(v),
            // JSON（Jsonb/JsonDiff）等：调试形态展示，后续按需美化
            Some(other) => CellView { v: format!("{other:?}"), t: false },
        };
    }
    cells
}
