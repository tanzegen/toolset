//! Binlog 工具的 Tauri 命令：连接 CRUD/校验、库表浏览、行浏览/受限 SELECT、预检、扫描启停。
//! 密码加解密复用共享 `VaultState` 的密钥；未解锁时返回哨兵 `__VAULT_LOCKED__`，前端弹主密码框后重试。

use std::collections::HashMap;

use mysql_async::prelude::*;
use mysql_async::{Conn, Opts, OptsBuilder, Row};
use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tauri::State;
use uuid::Uuid;

use toolset_core::binlogscan::{canon_from_input, clamp_range, validate_select, CanonValue, ClampResult};
use toolset_core::error::{AppError, AppResult};
use toolset_core::mysqlconfig::MysqlConn;
use toolset_core::vault;

use super::db::{self, PreflightReport, RowsPage, TableInfo};
use super::scan::{self, ScanFrame, ScanPlan};
use super::{store, BinlogState};

/// 密码字段名：参与密文 AAD，加解密两侧必须一致。
const F_PASSWORD: &str = "password";
/// 批量追踪单次锚点组数上限（匹配为 O(1) 查表，上限只为约束下拉与内存规模）。
const MAX_ANCHOR_SETS: usize = 500;

// ============================ DTO ============================

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnView {
    id: String,
    name: String,
    host: String,
    port: u16,
    username: String,
    default_db: Option<String>,
    has_password: bool,
    compress: bool,
}

impl From<&MysqlConn> for ConnView {
    fn from(c: &MysqlConn) -> Self {
        ConnView {
            id: c.id.clone(),
            name: c.name.clone(),
            host: c.host.clone(),
            port: c.port,
            username: c.username.clone(),
            default_db: c.default_db.clone(),
            has_password: c.password.is_some(),
            compress: c.compress,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MysqlConnList {
    connections: Vec<ConnView>,
    active_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnInput {
    id: Option<String>, // None = 新建
    name: String,
    host: String,
    port: u16,
    username: String,
    #[serde(default)]
    default_db: Option<String>,
    /// 压缩传输（远程库推荐）
    #[serde(default)]
    compress: bool,
}

/// 扫描启动响应：scan_id + 渲染所需的列/锚点元数据 + 实际扫描范围。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanStarted {
    scan_id: String,
    columns: Vec<String>,
    /// 列注释（与 columns 对齐，无则空串），供时间线「字段名 ⇄ 注释」切换
    comments: Vec<String>,
    anchor_cols: Vec<String>,
    from_ts: u32,
    to_ts: u32,
    /// 起点被抬升到 binlog 保留起点
    narrowed: bool,
}

// ============================ 辅助 ============================

/// 解出连接密码明文：无密码连接返回 None；有密文而 vault 未解锁 → 哨兵错误。
fn decrypt_password(conn: &MysqlConn, state: &BinlogState) -> AppResult<Option<String>> {
    match &conn.password {
        None => Ok(None),
        Some(blob) => {
            let key = state
                .vault
                .key()
                .ok_or_else(|| AppError::Invalid("__VAULT_LOCKED__".into()))?;
            Ok(Some(vault::decrypt_field(&key, &conn.id, F_PASSWORD, blob)?))
        }
    }
}

/// 当前激活连接 → mysql Opts（密码即时解密，不缓存明文）。
fn active_opts(state: &BinlogState) -> AppResult<Opts> {
    let conn = {
        let store = state.store.lock().unwrap();
        store
            .active()
            .cloned()
            .ok_or_else(|| AppError::Invalid("未选择连接".into()))?
    };
    let pass = decrypt_password(&conn, state)?;
    Ok(db::build_opts(&conn.host, conn.port, &conn.username, pass, conn.compress))
}

/// 在 Opts 上附加默认库（供用户 SQL 中的裸表名解析）。
fn opts_with_db(opts: Opts, db: &str) -> Opts {
    OptsBuilder::from_opts(opts).db_name(Some(db.to_string())).into()
}

// ============================ 连接 CRUD ============================

#[tauri::command]
pub fn binlog_conn_list(state: State<BinlogState>) -> MysqlConnList {
    let store = state.store.lock().unwrap();
    MysqlConnList {
        connections: store.connections.iter().map(ConnView::from).collect(),
        active_id: store.active_id.clone(),
    }
}

/// 保存连接（含编辑）。password：None=保持原密码；空串=改为无密码；非空=更换。
/// 保存前实连 `SELECT 1` 校验，失败拒绝入库（RQ-001）。
#[tauri::command]
pub async fn binlog_conn_save(
    state: State<'_, BinlogState>,
    conn: ConnInput,
    password: Option<String>,
) -> AppResult<ConnView> {
    let id = conn.id.clone().unwrap_or_else(|| Uuid::new_v4().to_string());

    // 注意：所有 await 都在加锁前完成，避免跨 await 持锁。
    let (pass_plain, pass_blob) = match password {
        Some(p) if !p.is_empty() => {
            let key = state
                .vault
                .key()
                .ok_or_else(|| AppError::Invalid("__VAULT_LOCKED__".into()))?;
            let blob = vault::encrypt_field(&key, &id, F_PASSWORD, &p)?;
            (Some(p), Some(blob))
        }
        Some(_) => (None, None), // 空串 = 无密码账号
        None => {
            // 保持原密码
            let blob = {
                let store = state.store.lock().unwrap();
                store.find(&id).and_then(|c| c.password.clone())
            };
            match &blob {
                Some(b) => {
                    let key = state
                        .vault
                        .key()
                        .ok_or_else(|| AppError::Invalid("__VAULT_LOCKED__".into()))?;
                    (Some(vault::decrypt_field(&key, &id, F_PASSWORD, b)?), blob)
                }
                None => (None, None),
            }
        }
    };

    // 实连校验（连通性 + 登录）
    let opts = db::build_opts(&conn.host, conn.port, &conn.username, pass_plain, conn.compress);
    let mut probe = Conn::new(opts)
        .await
        .map_err(|e| AppError::Invalid(format!("连接校验失败：{e}")))?;
    probe.query_drop("SELECT 1").await.map_err(db::db_err)?;
    drop(probe);

    let c = MysqlConn {
        id,
        name: conn.name,
        host: conn.host,
        port: conn.port,
        username: conn.username,
        password: pass_blob,
        default_db: conn.default_db.filter(|d| !d.is_empty()),
        compress: conn.compress,
    };
    let view = ConnView::from(&c);
    let mut store = state.store.lock().unwrap();
    store.upsert(c);
    store::save(&state.path, &store);
    Ok(view)
}

#[tauri::command]
pub fn binlog_conn_delete(state: State<BinlogState>, id: String) -> AppResult<Option<String>> {
    let mut store = state.store.lock().unwrap();
    store.remove(&id);
    store::save(&state.path, &store);
    Ok(store.active_id.clone())
}

#[tauri::command]
pub fn binlog_conn_set_active(state: State<BinlogState>, id: String) -> AppResult<()> {
    let mut store = state.store.lock().unwrap();
    if !store.set_active(&id) {
        return Err(AppError::Invalid("连接不存在".into()));
    }
    store::save(&state.path, &store);
    Ok(())
}

// ============================ 浏览 / 检索 / 预检 ============================

#[tauri::command]
pub async fn binlog_list_databases(state: State<'_, BinlogState>) -> AppResult<Vec<String>> {
    let opts = active_opts(&state)?;
    let mut conn = db::connect_ro(opts).await?;
    db::list_databases(&mut conn).await
}

#[tauri::command]
pub async fn binlog_list_tables(
    state: State<'_, BinlogState>,
    db: String,
) -> AppResult<Vec<TableInfo>> {
    let opts = active_opts(&state)?;
    let mut conn = db::connect_ro(opts).await?;
    db::list_tables(&mut conn, &db).await
}

#[tauri::command]
pub async fn binlog_browse_rows(
    state: State<'_, BinlogState>,
    db: String,
    table: String,
    page: u32,
    page_size: u32,
) -> AppResult<RowsPage> {
    let opts = active_opts(&state)?;
    let mut conn = db::connect_ro(opts).await?;
    let anchor = db::table_anchor(&mut conn, &db, &table).await?;
    db::browse_rows(&mut conn, &db, &table, anchor.as_ref(), page, page_size).await
}

/// 受限 SELECT 检索（RQ-007）：语句校验 → 只读会话执行 → 行数上限截断。
#[tauri::command]
pub async fn binlog_query(
    state: State<'_, BinlogState>,
    db: String,
    sql: String,
) -> AppResult<RowsPage> {
    let cleaned = validate_select(&sql)?;
    let opts = opts_with_db(active_opts(&state)?, &db);
    let mut conn = db::connect_ro(opts).await?;
    db::run_user_query(&mut conn, &cleaned).await
    // 截断早停后结果集未排干，连接随作用域丢弃，不复用
}

#[tauri::command]
pub async fn binlog_preflight(state: State<'_, BinlogState>) -> AppResult<PreflightReport> {
    let opts = active_opts(&state)?;
    let mut conn = Conn::new(opts.clone()).await.map_err(db::db_err)?;
    db::preflight(&mut conn, opts).await
}

// ============================ 扫描启停 ============================

#[tauri::command]
pub async fn binlog_scan_start(
    state: State<'_, BinlogState>,
    db: String,
    table: String,
    anchor_sets: Vec<Vec<String>>,
    from_ts: u32,
    to_ts: u32,
    channel: Channel<ScanFrame>,
) -> AppResult<ScanStarted> {
    let opts = active_opts(&state)?;
    let mut conn = Conn::new(opts.clone()).await.map_err(db::db_err)?;

    // 锚点与列元数据：服务端权威判定
    let anchor = db::table_anchor(&mut conn, &db, &table)
        .await?
        .ok_or_else(|| AppError::Invalid("该表没有主键或非空唯一键，不支持追踪".into()))?;
    if anchor_sets.is_empty() {
        return Err(AppError::Invalid("至少提供一组锚点值".into()));
    }
    if anchor_sets.len() > MAX_ANCHOR_SETS {
        return Err(AppError::Invalid(format!(
            "批量追踪最多 {MAX_ANCHOR_SETS} 组锚点值，请分批"
        )));
    }
    for (n, set) in anchor_sets.iter().enumerate() {
        if set.len() != anchor.columns.len() {
            return Err(AppError::Invalid(format!(
                "第 {} 组锚点值数量不符：需要 {} 个（{}）",
                n + 1,
                anchor.columns.len(),
                anchor.columns.join(", ")
            )));
        }
    }
    let cols = db::table_columns(&mut conn, &db, &table).await?;
    let col_names: Vec<String> = cols.iter().map(|c| c.name.clone()).collect();
    let col_types: Vec<String> = cols.iter().map(|c| c.data_type.clone()).collect();
    let col_comments: Vec<String> = cols.iter().map(|c| c.comment.clone()).collect();
    let mut anchor_idx = Vec::with_capacity(anchor.columns.len());
    for c in &anchor.columns {
        let i = col_names
            .iter()
            .position(|n| n == c)
            .ok_or_else(|| AppError::Invalid(format!("锚点列 {c} 不在表结构中")))?;
        anchor_idx.push(i);
    }
    // 规范化元组 → 请求下标；不同书写形（05/5、10.50/10.5）等价，重复直接拒绝，
    // 否则后一组的时间线会静默为空
    let mut anchors: HashMap<Vec<CanonValue>, u32> = HashMap::with_capacity(anchor_sets.len());
    for (n, set) in anchor_sets.iter().enumerate() {
        let key: Vec<CanonValue> = anchor_idx
            .iter()
            .zip(set)
            .map(|(&i, v)| canon_from_input(v, &col_types[i]))
            .collect();
        if anchors.insert(key, n as u32).is_some() {
            return Err(AppError::Invalid(format!(
                "第 {} 组锚点值与更早的一组等价（重复），请去重后重试",
                n + 1
            )));
        }
    }

    // binlog 文件清单 + 保留起点 + 范围夹取（RQ-008）
    let logs: Vec<Row> = conn.query("SHOW BINARY LOGS").await.map_err(db::db_err)?;
    let files_all: Vec<(String, u64)> = logs
        .into_iter()
        .filter_map(|r| Some((r.get::<String, _>(0)?, r.get::<u64, _>(1)?)))
        .collect();
    if files_all.is_empty() {
        return Err(AppError::Invalid("服务器上没有 binlog 文件".into()));
    }
    drop(conn);

    let earliest = scan::probe_first_ts(opts.clone(), &files_all[0].0).await?;
    let (from, to, narrowed) = match clamp_range(from_ts, to_ts, earliest) {
        ClampResult::Empty => {
            return Err(AppError::Invalid(
                "所选时间范围内没有可查的 binlog（整段早于保留起点，或起止时间倒置）".into(),
            ))
        }
        ClampResult::Ok { from, to, narrowed } => (from, to, narrowed),
    };

    // 起始文件：首事件时间 ≤ 范围起点的最后一个文件（逐文件探测，每文件仅数十字节）
    let mut start_idx = 0usize;
    for (i, (f, _)) in files_all.iter().enumerate().skip(1) {
        match scan::probe_first_ts(opts.clone(), f).await {
            Ok(ts) if ts <= from => start_idx = i,
            _ => break,
        }
    }
    let files = files_all[start_idx..].to_vec();
    let (end_file, end_pos) = files_all.last().cloned().unwrap();

    let plan = ScanPlan {
        db,
        table,
        col_names: col_names.clone(),
        col_types,
        anchor_idx,
        anchors,
        from_ts: from,
        to_ts: to,
        files,
        end_file,
        end_pos,
    };

    // 同一时刻仅一个活动扫描：新扫先中止旧扫
    for entry in state.scans.iter() {
        entry.value().abort();
    }
    state.scans.clear();

    let scan_id = Uuid::new_v4().to_string();
    let scans = state.scans.clone();
    let sid = scan_id.clone();
    let handle = tauri::async_runtime::spawn(async move {
        scan::run_scan(opts, plan, channel).await;
        scans.remove(&sid);
    });
    state.scans.insert(scan_id.clone(), handle);

    Ok(ScanStarted {
        scan_id,
        columns: col_names,
        comments: col_comments,
        anchor_cols: anchor.columns,
        from_ts: from,
        to_ts: to,
        narrowed,
    })
}

/// 取消扫描：中止后台任务；前端保留已渲染结果（RQ-010）。
#[tauri::command]
pub fn binlog_scan_cancel(state: State<BinlogState>, scan_id: String) {
    if let Some((_, handle)) = state.scans.remove(&scan_id) {
        handle.abort();
    }
}
