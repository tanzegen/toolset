//! Binlog 变更追踪工具的有状态接入层：连接存储 + MySQL 查询/预检 + binlog 复制流扫描 + Tauri 命令。
//!
//! 纯模型/纯函数在 `toolset_core::mysqlconfig` 与 `toolset_core::binlogscan`；本层负责
//! `binlog.json` 文件 I/O、MySQL 网络（mysql_async）、扫描任务生命周期，
//! 以及与共享 `VaultState` 协作（密码加解密复用同一把主密码）。

pub mod commands;
pub mod db;
pub mod scan;
pub mod store;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use dashmap::DashMap;
use toolset_core::mysqlconfig::MysqlStore;

use crate::vault::VaultState;

/// Binlog 工具全局状态（注入为 Tauri State）。
pub struct BinlogState {
    /// binlog.json 路径（应用配置目录下）。
    pub path: PathBuf,
    /// 内存中的连接配置；变更后落盘。
    pub store: Mutex<MysqlStore>,
    /// 共享主密码保险箱（与 SSH / GitLab 共用）——密码加解密用其密钥。
    pub vault: Arc<VaultState>,
    /// 活动扫描任务：scan_id → JoinHandle。同一时刻仅保留一个活动扫描；
    /// Arc 供扫描任务自身在结束时清理登记。
    pub scans: Arc<DashMap<String, tauri::async_runtime::JoinHandle<()>>>,
}

impl BinlogState {
    pub fn new(path: PathBuf, vault: Arc<VaultState>) -> Self {
        let store = store::load(&path);
        BinlogState {
            path,
            store: Mutex::new(store),
            vault,
            scans: Arc::new(DashMap::new()),
        }
    }
}
