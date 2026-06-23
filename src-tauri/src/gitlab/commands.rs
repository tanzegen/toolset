//! GitLab 工具的 Tauri 命令：连接 CRUD/校验、群组/项目浏览与搜索、预检、批量建同名空仓。
//! token 加解密复用共享 `VaultState` 的密钥；未解锁时返回哨兵 `__VAULT_LOCKED__`，前端弹主密码框后重试。

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tauri::State;
use uuid::Uuid;

use toolset_core::error::{AppError, AppResult};
use toolset_core::gitlabconfig::{
    normalize_api_base, split_by_existing, GitlabConn, PreflightSplit,
};
use toolset_core::vault;

use super::client::{CreateGroupReq, CreateProjectReq, CurrentUser, GitlabClient, Group, Project};
use super::{store, GitlabState};

/// token 字段名：参与密文 AAD，加解密两侧必须一致。
const F_TOKEN: &str = "token";

// ============================ DTO ============================

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnView {
    id: String,
    name: String,
    base_url: String,
    skip_tls: bool,
    username: Option<String>,
    has_token: bool,
}

impl From<&GitlabConn> for ConnView {
    fn from(c: &GitlabConn) -> Self {
        ConnView {
            id: c.id.clone(),
            name: c.name.clone(),
            base_url: c.base_url.clone(),
            skip_tls: c.skip_tls,
            username: c.username.clone(),
            has_token: c.token.is_some(),
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitlabConnList {
    connections: Vec<ConnView>,
    active_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnInput {
    id: Option<String>, // None = 新建
    name: String,
    base_url: String,
    #[serde(default)]
    skip_tls: bool,
}

/// 批量建仓的源项目（前端从已选项目带过来的必要字段）。
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SourceProject {
    name: String,
    path: String,
    #[serde(default)]
    visibility: String,
    #[serde(default)]
    description: Option<String>,
}

/// 批量建仓单项结果。
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct ResultItem {
    path: String,
    status: String, // success | skip | fail
    reason: String,
    url: Option<String>,
}

/// 批量建仓进度帧（每处理一项推一次）。
#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct BulkProgress {
    index: usize,
    total: usize,
    item: ResultItem,
}

// ============================ 连接 CRUD ============================

#[tauri::command]
pub fn gitlab_conn_list(state: State<GitlabState>) -> GitlabConnList {
    let store = state.store.lock().unwrap();
    GitlabConnList {
        connections: store.connections.iter().map(ConnView::from).collect(),
        active_id: store.active_id.clone(),
    }
}

#[tauri::command]
pub async fn gitlab_conn_save(
    state: State<'_, GitlabState>,
    conn: ConnInput,
    token: Option<String>,
) -> AppResult<ConnView> {
    let id = conn.id.clone().unwrap_or_else(|| Uuid::new_v4().to_string());
    let api_base = normalize_api_base(&conn.base_url);

    // 解析 token 密文与缓存用户名。新 token 先校验有效性（无效则拒绝保存）。
    // 注意：所有 await 都在加锁前完成，避免跨 await 持锁。
    let (token_blob, username) = match token {
        Some(t) if !t.is_empty() => {
            let client = GitlabClient::new(api_base, t.clone(), conn.skip_tls)?;
            let user = client.current_user().await?;
            let key = state
                .vault
                .key()
                .ok_or_else(|| AppError::Invalid("__VAULT_LOCKED__".into()))?;
            let blob = vault::encrypt_field(&key, &id, F_TOKEN, &t)?;
            (Some(blob), Some(user.username))
        }
        Some(_) => (None, None), // 空串 = 清除 token
        None => {
            // 保持原 token 与原缓存用户名
            let store = state.store.lock().unwrap();
            match store.find(&id) {
                Some(c) => (c.token.clone(), c.username.clone()),
                None => (None, None),
            }
        }
    };

    let c = GitlabConn {
        id,
        name: conn.name,
        base_url: conn.base_url,
        skip_tls: conn.skip_tls,
        username,
        token: token_blob,
    };
    let view = ConnView::from(&c);
    let mut store = state.store.lock().unwrap();
    store.upsert(c);
    store::save(&state.path, &store);
    Ok(view)
}

#[tauri::command]
pub fn gitlab_conn_delete(state: State<GitlabState>, id: String) -> AppResult<()> {
    let mut store = state.store.lock().unwrap();
    store.remove(&id);
    store::save(&state.path, &store);
    Ok(())
}

#[tauri::command]
pub fn gitlab_conn_set_active(state: State<GitlabState>, id: String) -> AppResult<()> {
    let mut store = state.store.lock().unwrap();
    if !store.set_active(&id) {
        return Err(AppError::Invalid("连接不存在".into()));
    }
    store::save(&state.path, &store);
    Ok(())
}

#[tauri::command]
pub async fn gitlab_test_connection(state: State<'_, GitlabState>, id: String) -> AppResult<CurrentUser> {
    let conn = {
        let store = state.store.lock().unwrap();
        store
            .find(&id)
            .cloned()
            .ok_or_else(|| AppError::Invalid("连接不存在".into()))?
    };
    let token = decrypt_token(&conn, &state)?;
    let client = GitlabClient::new(normalize_api_base(&conn.base_url), token, conn.skip_tls)?;
    client.current_user().await
}

// ============================ 浏览 / 搜索 ============================

#[tauri::command]
pub async fn gitlab_list_groups(
    state: State<'_, GitlabState>,
    search: Option<String>,
) -> AppResult<Vec<Group>> {
    let client = active_client(&state)?;
    client.list_groups(search.as_deref(), None).await
}

#[tauri::command]
pub async fn gitlab_list_target_groups(
    state: State<'_, GitlabState>,
    search: Option<String>,
) -> AppResult<Vec<Group>> {
    // Developer(30) 及以上才可能有建项目权限——作为可选目标的近似筛选。
    let client = active_client(&state)?;
    client.list_groups(search.as_deref(), Some(30)).await
}

#[tauri::command]
pub async fn gitlab_create_group(
    state: State<'_, GitlabState>,
    name: String,
    path: String,
    parent_id: Option<u64>,
    visibility: Option<String>,
) -> AppResult<Group> {
    let client = active_client(&state)?;
    client
        .create_group(&CreateGroupReq {
            name,
            path,
            parent_id,
            visibility,
        })
        .await
}

#[tauri::command]
pub async fn gitlab_list_projects(
    state: State<'_, GitlabState>,
    group_id: u64,
    include_archived: bool,
) -> AppResult<Vec<Project>> {
    let client = active_client(&state)?;
    client.list_group_projects(group_id, include_archived).await
}

#[tauri::command]
pub async fn gitlab_search_projects(
    state: State<'_, GitlabState>,
    query: String,
    include_archived: bool,
) -> AppResult<Vec<Project>> {
    let client = active_client(&state)?;
    client.search_projects(&query, include_archived).await
}

// ============================ 预检 / 批量建仓 ============================

#[tauri::command]
pub async fn gitlab_preflight(
    state: State<'_, GitlabState>,
    source_paths: Vec<String>,
    target_group_id: u64,
) -> AppResult<PreflightSplit> {
    let client = active_client(&state)?;
    let existing: HashSet<String> = client
        .group_project_paths(target_group_id)
        .await?
        .into_iter()
        .collect();
    Ok(split_by_existing(&source_paths, &existing))
}

#[tauri::command]
pub async fn gitlab_bulk_create(
    state: State<'_, GitlabState>,
    sources: Vec<SourceProject>,
    target_group_id: u64,
    initialize_with_readme: bool,
    channel: Channel<BulkProgress>,
) -> AppResult<Vec<ResultItem>> {
    let client = active_client(&state)?;
    // 目标已有 path 集合（含归档）→ 同名跳过判定。
    let existing: HashSet<String> = client
        .group_project_paths(target_group_id)
        .await?
        .into_iter()
        .collect();

    let total = sources.len();
    let mut results = Vec::with_capacity(total);
    for (i, src) in sources.iter().enumerate() {
        // 顺序执行 + 单项失败隔离：任一项异常只标记该项，继续其余。
        let item = if existing.contains(&src.path) {
            ResultItem {
                path: src.path.clone(),
                status: "skip".into(),
                reason: "目标群组已存在同名项目".into(),
                url: None,
            }
        } else {
            let req = CreateProjectReq {
                name: src.name.clone(),
                path: src.path.clone(),
                namespace_id: target_group_id,
                visibility: src.visibility.clone(),
                description: src.description.clone(),
                initialize_with_readme,
            };
            match client.create_project(&req).await {
                Ok(p) => ResultItem {
                    path: src.path.clone(),
                    status: "success".into(),
                    reason: String::new(),
                    url: Some(p.web_url),
                },
                Err(e) => ResultItem {
                    path: src.path.clone(),
                    status: "fail".into(),
                    reason: format!("{e}"),
                    url: None,
                },
            }
        };
        let _ = channel.send(BulkProgress {
            index: i + 1,
            total,
            item: item.clone(),
        });
        results.push(item);
    }
    Ok(results)
}

// ============================ 辅助 ============================

/// 用当前激活连接构建 GitLab 客户端（解密 token；不跨 await 持锁）。
fn active_client(state: &GitlabState) -> AppResult<GitlabClient> {
    let conn = {
        let store = state.store.lock().unwrap();
        store
            .active()
            .cloned()
            .ok_or_else(|| AppError::Invalid("未选择 GitLab 连接".into()))?
    };
    let token = decrypt_token(&conn, state)?;
    GitlabClient::new(normalize_api_base(&conn.base_url), token, conn.skip_tls)
}

/// 解密某连接的 token；未设置 token 或 vault 未解锁时报错。
fn decrypt_token(conn: &GitlabConn, state: &GitlabState) -> AppResult<String> {
    let blob = conn
        .token
        .as_ref()
        .ok_or_else(|| AppError::Invalid("该连接未设置 token".into()))?;
    let key = state
        .vault
        .key()
        .ok_or_else(|| AppError::Invalid("__VAULT_LOCKED__".into()))?;
    vault::decrypt_field(&key, &conn.id, F_TOKEN, blob)
}
