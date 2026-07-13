//! MySQL 连接配置模型（binlog 工具）：明文元数据与密码（密文）物理分离，纯数据结构 + 无 I/O，可单测。
//!
//! - 明文字段（主机 / 端口 / 用户名 / 显示名 / 默认库）任何时候可读、可管理；
//! - `password` 为 `SecretBlob`（密文），用共享 vault 密钥加解密（加解密在上层编排）；
//! - 结构与 `gitlabconfig` 同构，落盘为 binlog.json。

use serde::{Deserialize, Serialize};

use crate::vault::SecretBlob;

fn default_version() -> u32 {
    1
}

/// 一份 MySQL 连接。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MysqlConn {
    pub id: String,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    /// 登录密码密文；缺省即未设置（允许空密码账号）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<SecretBlob>,
    /// 可选默认数据库：连接后自动定位到该库。
    #[serde(default, rename = "defaultDb", skip_serializing_if = "Option::is_none")]
    pub default_db: Option<String>,
    /// 压缩传输（CLIENT_COMPRESS）：远程/弱网链路下可成倍加速 binlog 扫描；本地回环无收益。
    #[serde(default)]
    pub compress: bool,
}

/// 持久化根结构（落盘为 binlog.json）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MysqlStore {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub connections: Vec<MysqlConn>,
    /// 当前激活连接 id；None 或指向不存在的 id 均视为未激活。
    #[serde(default, rename = "activeId", skip_serializing_if = "Option::is_none")]
    pub active_id: Option<String>,
}

impl Default for MysqlStore {
    fn default() -> Self {
        MysqlStore {
            version: 1,
            connections: Vec::new(),
            active_id: None,
        }
    }
}

impl MysqlStore {
    pub fn find(&self, id: &str) -> Option<&MysqlConn> {
        self.connections.iter().find(|c| c.id == id)
    }

    /// 新增或就地更新（按 id）。首个连接自动激活；其余不改变激活态。
    pub fn upsert(&mut self, conn: MysqlConn) {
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

    /// 删除连接。删除的若是当前激活连接，则激活态置空（需用户重新选择）。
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
    pub fn active(&self) -> Option<&MysqlConn> {
        let id = self.active_id.as_deref()?;
        self.find(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conn(id: &str) -> MysqlConn {
        MysqlConn {
            id: id.into(),
            name: format!("conn-{id}"),
            host: "127.0.0.1".into(),
            port: 3306,
            username: "root".into(),
            password: None,
            default_db: None,
            compress: false,
        }
    }

    #[test]
    fn upsert_adds_and_first_auto_activates() {
        let mut store = MysqlStore::default();
        store.upsert(conn("a"));
        assert_eq!(store.connections.len(), 1);
        assert_eq!(store.active_id.as_deref(), Some("a"));
        // 第二个不改变激活态
        store.upsert(conn("b"));
        assert_eq!(store.active_id.as_deref(), Some("a"));
    }

    #[test]
    fn upsert_same_id_updates_in_place() {
        let mut store = MysqlStore::default();
        store.upsert(conn("a"));
        let mut updated = conn("a");
        updated.name = "renamed".into();
        store.upsert(updated);
        assert_eq!(store.connections.len(), 1);
        assert_eq!(store.find("a").unwrap().name, "renamed");
    }

    #[test]
    fn remove_active_clears_active_remove_other_keeps() {
        let mut store = MysqlStore::default();
        store.upsert(conn("a")); // active = a
        store.upsert(conn("b"));
        assert!(store.remove("b"));
        assert_eq!(store.active_id.as_deref(), Some("a"));
        assert!(store.remove("a"));
        assert_eq!(store.active_id, None);
        assert!(!store.remove("zzz"));
    }

    #[test]
    fn set_active_only_when_exists() {
        let mut store = MysqlStore::default();
        store.upsert(conn("a"));
        store.upsert(conn("b"));
        assert!(store.set_active("b"));
        assert_eq!(store.active().unwrap().id, "b");
        assert!(!store.set_active("zzz"));
        assert_eq!(store.active().unwrap().id, "b"); // 不变
    }

    #[test]
    fn serde_roundtrips_and_omits_empty_password() {
        let mut store = MysqlStore::default();
        store.upsert(MysqlConn {
            default_db: Some("app".into()),
            ..conn("a")
        });
        let json = serde_json::to_string(&store).unwrap();
        assert!(json.contains("\"activeId\":\"a\""));
        assert!(json.contains("\"defaultDb\":\"app\""));
        assert!(!json.contains("\"password\"")); // None 密码不序列化
        let back: MysqlStore = serde_json::from_str(&json).unwrap();
        assert_eq!(back.connections.len(), 1);
        assert_eq!(back.active_id.as_deref(), Some("a"));
        assert_eq!(back.find("a").unwrap().default_db.as_deref(), Some("app"));
    }

    #[test]
    fn compress_defaults_false_for_legacy_json() {
        // 存量 binlog.json 无 compress 字段：反序列化默认关闭
        let json = r#"{"version":1,"connections":[{"id":"a","name":"n","host":"h","port":3306,"username":"u"}],"activeId":"a"}"#;
        let store: MysqlStore = serde_json::from_str(json).unwrap();
        assert!(!store.find("a").unwrap().compress);
    }
}
