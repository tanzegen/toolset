//! GitLab 仓库工具的有状态接入层：连接存储 + GitLab v4 REST 客户端 + Tauri 命令。
//!
//! 纯模型/纯函数在 `toolset_core::gitlabconfig`；本层负责 `gitlab.json` 文件 I/O、网络，
//! 以及与共享 `VaultState` 协作（token 加解密复用同一把主密码）。

pub mod client;
pub mod commands;
pub mod store;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use toolset_core::gitlabconfig::GitlabStore;

use crate::vault::VaultState;

/// GitLab 工具全局状态（注入为 Tauri State）。
pub struct GitlabState {
    /// gitlab.json 路径（应用配置目录下）。
    pub path: PathBuf,
    /// 内存中的连接配置；变更后落盘。
    pub store: Mutex<GitlabStore>,
    /// 共享主密码保险箱（与 SSH 共用）——token 加解密用其密钥。
    pub vault: Arc<VaultState>,
}

impl GitlabState {
    pub fn new(path: PathBuf, vault: Arc<VaultState>) -> Self {
        let store = store::load(&path);
        GitlabState {
            path,
            store: Mutex::new(store),
            vault,
        }
    }
}
