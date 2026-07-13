//! binlog 复制流扫描：逐文件起点探测、事件解码、锚点匹配、Channel 帧推送、终点停止。
//!
//! 关键行为（DR-002/DR-005，穿刺实测背书）：
//! - dump 起始服务器先发 fake Rotate（ts=0）再发目标文件 FDE（真实 ts）→ 探测取首个 ts≠0 事件；
//! - 复制流到实时末尾会阻塞等新事件 → 以扫描启动时捕获的「末文件+大小」为硬终点；
//! - 事件时间戳超过范围上限即停；范围起点之前的事件只计进度不解行。
//!
//! 性能（基准实测）：瓶颈在目标表行像的完整解码（串行约 25 MB/s），读流+事件解析可达
//! 230 MB/s → 读流侧只判归属，行事件攒有界批切段送阻塞线程池并行解码，按段序发帧。

use std::collections::HashMap;
use std::sync::Arc;

use futures_util::StreamExt;
use mysql_async::binlog::events::{Event, EventData, RowsEventData, TableMapEvent};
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
    /// 批量锚点：规范化元组 → 请求中的下标（事件按此归组，RQ-018）
    pub anchors: HashMap<Vec<CanonValue>, u32>,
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
    /// 命中的锚点下标（批量追踪时前端按此分组展示）
    pub anchor: u32,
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

// ============================ 并行解码流水线 ============================

/// 单批事件数与字节上限（约束扫描期的瞬时内存占用）。
const BATCH_MAX_EVENTS: usize = 1024;
const BATCH_MAX_BYTES: usize = 16 * 1024 * 1024;

/// 一个待解码的目标表行事件（读流侧只判归属，行解码在阻塞线程池做）。
struct DecodeJob {
    ev: Event,
    tme: Arc<TableMapEvent<'static>>,
    ts: u32,
    file: String,
    pos: u64,
}

type ChunkHandles = Vec<tauri::async_runtime::JoinHandle<Vec<ChangeEvent>>>;

/// 把一批任务按顺序切成 ≤workers 个连续段并行解码；返回句柄按段序排列。
fn spawn_decode(mut jobs: Vec<DecodeJob>, plan: &Arc<ScanPlan>, workers: usize) -> ChunkHandles {
    let chunk = jobs.len().div_ceil(workers).max(1);
    let mut handles = Vec::new();
    while !jobs.is_empty() {
        let rest = jobs.split_off(chunk.min(jobs.len()));
        let part = std::mem::replace(&mut jobs, rest);
        let plan = plan.clone();
        handles.push(tauri::async_runtime::spawn_blocking(move || {
            part.iter().flat_map(|j| decode_job(j, &plan)).collect()
        }));
    }
    handles
}

/// 逐段回收解码结果并按序发帧（段序即事件序，时间线顺序与串行实现一致）。
async fn drain(handles: ChunkHandles, ch: &Channel<ScanFrame>, emitted: &mut u32) {
    for h in handles {
        if let Ok(events) = h.await {
            for event in events {
                *emitted += 1;
                let _ = ch.send(ScanFrame::Event { event });
            }
        }
    }
}

/// 批轮转：先排空在飞批（保证帧序），再把当前批送入线程池。
async fn rotate_batch(
    inflight: &mut ChunkHandles,
    batch: &mut Vec<DecodeJob>,
    plan: &Arc<ScanPlan>,
    workers: usize,
    ch: &Channel<ScanFrame>,
    emitted: &mut u32,
) {
    drain(std::mem::take(inflight), ch, emitted).await;
    if !batch.is_empty() {
        *inflight = spawn_decode(std::mem::take(batch), plan, workers);
    }
}

/// 工作线程：解码一个行事件的全部行并做锚点匹配（扫描 CPU 的大头）。
fn decode_job(job: &DecodeJob, plan: &ScanPlan) -> Vec<ChangeEvent> {
    let mut out = Vec::new();
    let Ok(Some(EventData::RowsEvent(re))) = job.ev.read_data() else {
        return out;
    };
    let kind = match &re {
        RowsEventData::WriteRowsEvent(_) => "insert",
        RowsEventData::UpdateRowsEvent(_) => "update",
        RowsEventData::DeleteRowsEvent(_) => "delete",
        _ => return out, // v1 老事件与 PARTIAL_JSON 部分更新等：不处理
    };
    let tme = job.tme.as_ref();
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
        // before 或 after 任一命中即属于对应锚点的时间线
        // （覆盖「主键值被改走/改来」两个方向）；两侧命中不同锚点时
        // （被追踪的两个 id 之间改值）事件在两条时间线各记一笔
        let bi = row_anchor_hit(before.as_ref(), &before_idx, plan);
        let ai = row_anchor_hit(after.as_ref(), &after_idx, plan);
        let hits: &[u32] = match (bi, ai) {
            (Some(b), Some(a)) if b != a => &[b, a],
            (Some(b), _) => &[b],
            (None, Some(a)) => &[a],
            (None, None) => &[],
        };
        if hits.is_empty() {
            continue;
        }
        let b_cells = before.as_ref().map(|r| row_cells_binlog(r, &before_idx, ncols));
        let a_cells = after.as_ref().map(|r| row_cells_binlog(r, &after_idx, ncols));
        for &anchor in hits {
            out.push(ChangeEvent {
                ts: job.ts,
                kind: kind.to_string(),
                file: job.file.clone(),
                pos: job.pos,
                anchor,
                before: b_cells.clone(),
                after: a_cells.clone(),
                drift,
            });
        }
    }
    out
}

// ============================ 扫描主体 ============================

/// 扫描任务入口：错误统一转 Error 帧（任务在后台 spawn，无处返回 Result）。
pub async fn run_scan(opts: Opts, plan: ScanPlan, ch: Channel<ScanFrame>) {
    let plan = Arc::new(plan);
    if let Err(e) = scan_inner(opts, &plan, &ch).await {
        let _ = ch.send(ScanFrame::Error { message: e.to_string() });
    }
}

async fn scan_inner(opts: Opts, plan: &Arc<ScanPlan>, ch: &Channel<ScanFrame>) -> AppResult<()> {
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
    // 并行解码：读流侧只攒批，不解行
    let workers = std::thread::available_parallelism()
        .map_or(4, |n| n.get().saturating_sub(2).max(2));
    let mut tmes: HashMap<u64, Arc<TableMapEvent<'static>>> = HashMap::new();
    let mut batch: Vec<DecodeJob> = Vec::new();
    let mut batch_bytes = 0usize;
    let mut inflight: ChunkHandles = Vec::new();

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

        // 本事件若属于目标表，记下其 TME（ev 在 match 里被借用，出作用域后再入批）
        let mut job_tme: Option<Arc<TableMapEvent<'static>>> = None;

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
            Ok(Some(EventData::TableMapEvent(t))) => {
                // 维护目标表 TME 缓存（解码线程要长期持有，Arc 一份多用）：
                // 同 table_id 的新 TME 覆盖旧值，非目标表移除即可
                if t.database_name() == plan.db && t.table_name() == plan.table {
                    tmes.insert(t.table_id(), Arc::new(t.into_owned()));
                } else {
                    tmes.remove(&t.table_id());
                }
            }
            Ok(Some(EventData::RowsEvent(re))) => {
                if ts >= plan.from_ts {
                    if let Some(tme) = stream.get_tme(re.table_id()) {
                        if tme.database_name() == plan.db && tme.table_name() == plan.table {
                            job_tme = Some(
                                tmes.entry(re.table_id())
                                    .or_insert_with(|| Arc::new(tme.clone()))
                                    .clone(),
                            );
                        }
                    }
                }
            }
            // 其他事件类型与解码失败的事件：跳过（不影响时间线完整性判定）
            _ => {}
        }

        if let Some(tme) = job_tme {
            batch_bytes += ev.data().len();
            batch.push(DecodeJob { ev, tme, ts, file: cur_file.clone(), pos: log_pos });
            if batch.len() >= BATCH_MAX_EVENTS || batch_bytes >= BATCH_MAX_BYTES {
                batch_bytes = 0;
                rotate_batch(&mut inflight, &mut batch, plan, workers, ch, &mut events_emitted).await;
            }
        }

        if log_pos > 0 {
            let done: u64 = plan.files[..cur_idx].iter().map(|(_, s)| *s).sum::<u64>() + log_pos;
            if done.saturating_sub(last_progress) >= 1024 * 1024 {
                last_progress = done;
                // 进度节拍顺带轮转小批：命中稀疏时事件也能近实时到达前端
                if !batch.is_empty() || !inflight.is_empty() {
                    batch_bytes = 0;
                    rotate_batch(&mut inflight, &mut batch, plan, workers, ch, &mut events_emitted)
                        .await;
                }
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

    // 收尾：排空在飞批与残批（顺序不变）
    rotate_batch(&mut inflight, &mut batch, plan, workers, ch, &mut events_emitted).await;
    drain(std::mem::take(&mut inflight), ch, &mut events_emitted).await;

    let _ = ch.send(ScanFrame::Done {
        events: events_emitted,
        stmt_skipped,
        ddl_seen,
    });
    Ok(())
}

// ============================ 锚点匹配与行像展示 ============================

/// `real_idx`：行像紧凑下标 → 真实列下标 的映射（由列 bitmap 算出）。
/// 锚点列必须全部出现在本行像中才能构成元组（MINIMAL 的 after 像常缺主键，
/// 此时靠 before 像命中，语义不受影响）；返回命中的批量锚点下标。
fn row_anchor_hit(row: Option<&BinlogRow>, real_idx: &[usize], plan: &ScanPlan) -> Option<u32> {
    let row = row?;
    let mut key = Vec::with_capacity(plan.anchor_idx.len());
    for &ai in &plan.anchor_idx {
        let compact = real_idx.iter().position(|&r| r == ai)?;
        let bv = row.as_ref(compact)?;
        key.push(canon_from_binlog(
            bv,
            plan.col_types.get(ai).map(String::as_str).unwrap_or(""),
        ));
    }
    plan.anchors.get(&key).copied()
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
