//! GitLab v4 REST 客户端：按连接构建 reqwest（含跳过 TLS），统一鉴权 / 分页 / 错误映射。
//! 纯网络调用、无状态；由 `gitlab::commands` 编排。鉴权头 `PRIVATE-TOKEN`。

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use toolset_core::error::{AppError, AppResult};

/// 当前用户（连接有效性校验）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CurrentUser {
    pub id: u64,
    pub username: String,
    #[serde(default)]
    pub name: String,
}

/// 群组（浏览 / 目标选择）。字段名对齐 GitLab 原生（snake_case），直接透传前端。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Group {
    pub id: u64,
    pub name: String,
    pub full_path: String,
}

/// 项目（仓库）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub id: u64,
    pub name: String,
    pub path: String,
    #[serde(default)]
    pub path_with_namespace: String,
    #[serde(default)]
    pub web_url: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub visibility: String,
    #[serde(default)]
    pub archived: bool,
}

/// 建项目请求体（同名项目：name=path=源同值，namespace=目标群组，继承可见性/描述）。
/// `initialize_with_readme=true` 时 GitLab 会建一个带 README 的初始提交，否则为完全空仓库。
#[derive(Debug, Serialize)]
pub struct CreateProjectReq {
    pub name: String,
    pub path: String,
    pub namespace_id: u64,
    pub visibility: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub initialize_with_readme: bool,
}

/// 建群组请求体。`parent_id` 为空＝顶层群组，否则为子群组。
#[derive(Debug, Serialize)]
pub struct CreateGroupReq {
    pub name: String,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visibility: Option<String>,
}

/// 单连接的 GitLab 客户端。
pub struct GitlabClient {
    http: reqwest::Client,
    /// 规范化后的 API 基址，如 `https://host/api/v4`。
    api_base: String,
    token: String,
}

impl GitlabClient {
    pub fn new(api_base: String, token: String, skip_tls: bool) -> AppResult<Self> {
        let http = reqwest::Client::builder()
            .danger_accept_invalid_certs(skip_tls)
            .build()
            .map_err(|e| AppError::Invalid(format!("HTTP 客户端构建失败：{e}")))?;
        Ok(GitlabClient {
            http,
            api_base,
            token,
        })
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.api_base, path)
    }

    /// GET /user —— 校验 token 有效性。
    pub async fn current_user(&self) -> AppResult<CurrentUser> {
        let resp = self
            .http
            .get(self.url("/user"))
            .header("PRIVATE-TOKEN", &self.token)
            .send()
            .await
            .map_err(net_err)?;
        parse_json(resp).await
    }

    /// 群组列表（membership 视角）。`min_access_level` 用于目标群组筛选（Developer=30 起）。
    pub async fn list_groups(
        &self,
        search: Option<&str>,
        min_access_level: Option<u32>,
    ) -> AppResult<Vec<Group>> {
        let mut q: Vec<(&str, String)> = vec![
            ("membership", "true".into()),
            ("order_by", "path".into()),
            ("sort", "asc".into()),
        ];
        if let Some(s) = search {
            if !s.is_empty() {
                q.push(("search", s.to_string()));
            }
        }
        if let Some(m) = min_access_level {
            q.push(("min_access_level", m.to_string()));
        }
        self.get_paged("/groups", &q).await
    }

    /// 某群组的直属项目（不递归子群组）。
    pub async fn list_group_projects(
        &self,
        group_id: u64,
        include_archived: bool,
    ) -> AppResult<Vec<Project>> {
        let mut q: Vec<(&str, String)> = vec![
            ("include_subgroups", "false".into()),
            ("order_by", "path".into()),
            ("sort", "asc".into()),
        ];
        if !include_archived {
            q.push(("archived", "false".into()));
        }
        self.get_paged(&format!("/groups/{group_id}/projects"), &q)
            .await
    }

    /// 跨群组按名称/路径搜索项目（membership 视角）。
    pub async fn search_projects(
        &self,
        query: &str,
        include_archived: bool,
    ) -> AppResult<Vec<Project>> {
        let mut q: Vec<(&str, String)> = vec![
            ("membership", "true".into()),
            ("search", query.to_string()),
            ("order_by", "path".into()),
            ("sort", "asc".into()),
        ];
        if !include_archived {
            q.push(("archived", "false".into()));
        }
        self.get_paged("/projects", &q).await
    }

    /// 目标群组下已有项目的 path 集合（含归档，避免漏判同名）。
    pub async fn group_project_paths(&self, group_id: u64) -> AppResult<Vec<String>> {
        let projects = self.list_group_projects(group_id, true).await?;
        Ok(projects.into_iter().map(|p| p.path).collect())
    }

    /// POST /projects —— 创建同名空项目。
    pub async fn create_project(&self, req: &CreateProjectReq) -> AppResult<Project> {
        let body = serde_json::to_string(req).map_err(parse_err)?;
        let resp = self
            .http
            .post(self.url("/projects"))
            .header("PRIVATE-TOKEN", &self.token)
            .header("Content-Type", "application/json")
            .body(body)
            .send()
            .await
            .map_err(net_err)?;
        parse_json(resp).await
    }

    /// POST /groups —— 创建群组（顶层或子群组）。
    pub async fn create_group(&self, req: &CreateGroupReq) -> AppResult<Group> {
        let body = serde_json::to_string(req).map_err(parse_err)?;
        let resp = self
            .http
            .post(self.url("/groups"))
            .header("PRIVATE-TOKEN", &self.token)
            .header("Content-Type", "application/json")
            .body(body)
            .send()
            .await
            .map_err(net_err)?;
        parse_json(resp).await
    }

    /// 分页拉取：`per_page=100` + 跟随 `X-Next-Page` 头直到取尽。
    async fn get_paged<T: DeserializeOwned>(
        &self,
        path: &str,
        query: &[(&str, String)],
    ) -> AppResult<Vec<T>> {
        let mut out = Vec::new();
        let mut page = 1u32;
        loop {
            let resp = self
                .http
                .get(self.url(path))
                .header("PRIVATE-TOKEN", &self.token)
                .query(query)
                .query(&[("per_page", "100".to_string()), ("page", page.to_string())])
                .send()
                .await
                .map_err(net_err)?;
            let resp = ensure_ok(resp).await?;
            let next = resp
                .headers()
                .get("x-next-page")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string();
            let body = resp.text().await.map_err(net_err)?;
            let batch: Vec<T> = serde_json::from_str(&body).map_err(parse_err)?;
            out.extend(batch);
            match next.parse::<u32>() {
                Ok(n) if n > 0 => page = n,
                _ => break,
            }
        }
        Ok(out)
    }
}

fn net_err(e: reqwest::Error) -> AppError {
    AppError::Invalid(format!("网络请求失败：{e}"))
}

/// 非 2xx → 读取 GitLab 错误体（`message`/`error`）并转 AppError。
async fn ensure_ok(resp: reqwest::Response) -> AppResult<reqwest::Response> {
    if resp.status().is_success() {
        return Ok(resp);
    }
    let status = resp.status();
    let body = resp.text().await.unwrap_or_default();
    let msg = extract_message(&body).unwrap_or(body);
    Err(AppError::Invalid(format!("GitLab 返回 {status}：{msg}")))
}

async fn parse_json<T: DeserializeOwned>(resp: reqwest::Response) -> AppResult<T> {
    let resp = ensure_ok(resp).await?;
    let body = resp.text().await.map_err(net_err)?;
    serde_json::from_str::<T>(&body).map_err(parse_err)
}

fn parse_err(e: serde_json::Error) -> AppError {
    AppError::Invalid(format!("解析响应失败：{e}"))
}

fn extract_message(body: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    v.get("message")
        .or_else(|| v.get("error"))
        .map(|m| m.to_string())
}
