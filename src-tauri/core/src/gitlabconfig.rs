//! GitLab 连接配置模型：明文元数据与 token（密文）物理分离，纯数据结构 + 无 I/O 逻辑，可单测。
//!
//! - 明文字段（实例地址 / 显示名 / 是否跳过 TLS / 缓存用户名）任何时候可读、可管理；
//! - `token` 为 `SecretBlob`（密文），用共享 vault 密钥加解密（加解密在上层编排）；
//! - 另含两个纯函数：实例地址 → API v4 基址规范化、批量建仓的同名预检划分。

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::vault::SecretBlob;

fn default_version() -> u32 {
    1
}

/// 一份 GitLab 连接。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitlabConn {
    pub id: String,
    pub name: String,
    /// 用户录入的实例地址（如 `https://gitlab.example.com`）；调用时经 `normalize_api_base` 拼出 API 基址。
    #[serde(rename = "baseUrl")]
    pub base_url: String,
    /// 是否跳过 TLS 证书校验（自签名 / 内网 CA 的自托管实例自担风险）。
    #[serde(default, rename = "skipTls")]
    pub skip_tls: bool,
    /// 校验通过后缓存的当前用户名（明文，仅展示用）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    /// Personal Access Token 密文；缺省即未设置。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<SecretBlob>,
}

/// 持久化根结构（落盘为 gitlab.json）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitlabStore {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub connections: Vec<GitlabConn>,
    /// 当前激活连接 id；None 或指向不存在的 id 均视为未激活。
    #[serde(default, rename = "activeId", skip_serializing_if = "Option::is_none")]
    pub active_id: Option<String>,
}

impl Default for GitlabStore {
    fn default() -> Self {
        GitlabStore {
            version: 1,
            connections: Vec::new(),
            active_id: None,
        }
    }
}

impl GitlabStore {
    pub fn find(&self, id: &str) -> Option<&GitlabConn> {
        self.connections.iter().find(|c| c.id == id)
    }

    /// 新增或就地更新（按 id）。首个连接自动激活；其余不改变激活态。
    pub fn upsert(&mut self, conn: GitlabConn) {
        match self.connections.iter_mut().find(|c| c.id == conn.id) {
            Some(slot) => *slot = conn,
            None => {
                if self.active_id.is_none() {
                    self.active_id = Some(conn.id.clone());
                }
                self.connections.push(conn);
            }
        }
    }

    /// 删除连接。删除的若是当前激活连接，则激活态置空（RQ-013：需用户重新选择）。
    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.connections.len();
        self.connections.retain(|c| c.id != id);
        let removed = before != self.connections.len();
        if removed && self.active_id.as_deref() == Some(id) {
            self.active_id = None;
        }
        removed
    }

    /// 切换激活连接：仅当目标存在时生效，返回是否成功。
    pub fn set_active(&mut self, id: &str) -> bool {
        if self.find(id).is_some() {
            self.active_id = Some(id.to_string());
            true
        } else {
            false
        }
    }

    /// 当前激活连接（activeId 指向存在的连接时返回）。
    pub fn active(&self) -> Option<&GitlabConn> {
        let id = self.active_id.as_deref()?;
        self.find(id)
    }
}

/// 实例地址 → GitLab API v4 基址。
/// - 无 scheme 补 `https://`；
/// - 去末尾斜杠；
/// - 末尾补 `/api/v4`（已含则不重复）。
/// 支持子路径部署（如 `https://host/gitlab` → `https://host/gitlab/api/v4`）。
pub fn normalize_api_base(input: &str) -> String {
    let s = input.trim();
    let with_scheme = if s.starts_with("http://") || s.starts_with("https://") {
        s.to_string()
    } else {
        format!("https://{s}")
    };
    let trimmed = with_scheme.trim_end_matches('/');
    if trimmed.ends_with("/api/v4") {
        trimmed.to_string()
    } else {
        format!("{trimmed}/api/v4")
    }
}

/// 批量建仓预检划分结果：将创建 / 将因同名跳过。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PreflightSplit {
    #[serde(rename = "willCreate")]
    pub will_create: Vec<String>,
    #[serde(rename = "willSkip")]
    pub will_skip: Vec<String>,
}

/// 同名预检：源项目 path 列表 + 目标群组下已存在的 path 集合 → 划分将创建/将跳过。
/// 同名按 path 判定（CQ-003 A：新建项目 path 取源同值）。保持源顺序。
pub fn split_by_existing(source_paths: &[String], existing: &HashSet<String>) -> PreflightSplit {
    let mut will_create = Vec::new();
    let mut will_skip = Vec::new();
    for p in source_paths {
        if existing.contains(p) {
            will_skip.push(p.clone());
        } else {
            will_create.push(p.clone());
        }
    }
    PreflightSplit {
        will_create,
        will_skip,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn(id: &str) -> GitlabConn {
        GitlabConn {
            id: id.into(),
            name: format!("conn-{id}"),
            base_url: "https://gitlab.example.com".into(),
            skip_tls: false,
            username: None,
            token: None,
        }
    }

    // —— normalize_api_base ——

    #[test]
    fn normalize_adds_scheme_and_api_suffix() {
        assert_eq!(normalize_api_base("gitlab.com"), "https://gitlab.com/api/v4");
    }

    #[test]
    fn normalize_strips_trailing_slash() {
        assert_eq!(
            normalize_api_base("https://gitlab.example.com/"),
            "https://gitlab.example.com/api/v4"
        );
    }

    #[test]
    fn normalize_keeps_http_scheme_and_port() {
        assert_eq!(
            normalize_api_base("http://10.0.0.1:8080"),
            "http://10.0.0.1:8080/api/v4"
        );
    }

    #[test]
    fn normalize_is_idempotent_when_already_api() {
        assert_eq!(
            normalize_api_base("https://x.com/api/v4"),
            "https://x.com/api/v4"
        );
        assert_eq!(
            normalize_api_base("https://x.com/api/v4/"),
            "https://x.com/api/v4"
        );
    }

    #[test]
    fn normalize_supports_subpath_and_trims_whitespace() {
        assert_eq!(
            normalize_api_base("  https://host/gitlab  "),
            "https://host/gitlab/api/v4"
        );
    }

    // —— split_by_existing ——

    #[test]
    fn split_partitions_by_existing_paths() {
        let src = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        let existing: HashSet<String> = ["b".to_string()].into_iter().collect();
        let got = split_by_existing(&src, &existing);
        assert_eq!(got.will_create, vec!["a", "c"]);
        assert_eq!(got.will_skip, vec!["b"]);
    }

    #[test]
    fn split_all_existing_or_all_new() {
        let src = vec!["a".to_string(), "b".to_string()];
        let all: HashSet<String> = ["a".to_string(), "b".to_string()].into_iter().collect();
        let none: HashSet<String> = HashSet::new();
        assert_eq!(split_by_existing(&src, &all).will_create.len(), 0);
        assert_eq!(split_by_existing(&src, &none).will_skip.len(), 0);
    }

    // —— GitlabStore ——

    #[test]
    fn upsert_adds_and_first_auto_activates() {
        let mut store = GitlabStore::default();
        store.upsert(conn("a"));
        assert_eq!(store.connections.len(), 1);
        assert_eq!(store.active_id.as_deref(), Some("a"));
        // 第二个不改变激活态
        store.upsert(conn("b"));
        assert_eq!(store.active_id.as_deref(), Some("a"));
    }

    #[test]
    fn upsert_same_id_updates_in_place() {
        let mut store = GitlabStore::default();
        store.upsert(conn("a"));
        let mut updated = conn("a");
        updated.name = "renamed".into();
        store.upsert(updated);
        assert_eq!(store.connections.len(), 1);
        assert_eq!(store.find("a").unwrap().name, "renamed");
    }

    #[test]
    fn remove_active_clears_active_remove_other_keeps() {
        let mut store = GitlabStore::default();
        store.upsert(conn("a")); // active = a
        store.upsert(conn("b"));
        // 删非激活：激活不变
        assert!(store.remove("b"));
        assert_eq!(store.active_id.as_deref(), Some("a"));
        // 删激活：置空
        assert!(store.remove("a"));
        assert_eq!(store.active_id, None);
        // 删不存在
        assert!(!store.remove("zzz"));
    }

    #[test]
    fn set_active_only_when_exists() {
        let mut store = GitlabStore::default();
        store.upsert(conn("a"));
        store.upsert(conn("b"));
        assert!(store.set_active("b"));
        assert_eq!(store.active().unwrap().id, "b");
        assert!(!store.set_active("zzz"));
        assert_eq!(store.active().unwrap().id, "b"); // 不变
    }

    #[test]
    fn serde_roundtrips_and_omits_empty_token() {
        let mut store = GitlabStore::default();
        store.upsert(conn("a"));
        let json = serde_json::to_string(&store).unwrap();
        assert!(json.contains("\"baseUrl\":\"https://gitlab.example.com\""));
        assert!(json.contains("\"activeId\":\"a\""));
        assert!(!json.contains("\"token\"")); // None token 不序列化
        let back: GitlabStore = serde_json::from_str(&json).unwrap();
        assert_eq!(back.connections.len(), 1);
        assert_eq!(back.active_id.as_deref(), Some("a"));
    }
}
