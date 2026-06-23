//! 共享凭据保险箱（vault）状态：主密码生命周期 + 解锁后缓存密钥。
//!
//! 这是 SSH 与 GitLab 等工具「共用同一把主密码、同一解锁会话」的单一来源
//! （spec CQ-001「不割裂」）。纯加密逻辑在 `toolset_core::vault`；本层负责内存态、
//! `vault.json` 持久化与首启迁移。以 `Arc<VaultState>` 注入各工具状态共享同一实例。
//!
//! 注：`VaultMeta` 当前仍定义在 `toolset_core::sshconfig`（历史位置），此处直接复用，
//! 不做跨 crate 搬迁以收窄本次改动面；后续可作为独立清理移入 `toolset_core::vault`。

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

use toolset_core::error::{AppError, AppResult};
use toolset_core::sshconfig::VaultMeta;
use toolset_core::vault::{self, KdfParams};

/// `vault.json` 持久化结构：仅承载主密码元信息，与各工具的连接配置物理分离。
#[derive(Default, Serialize, Deserialize)]
struct VaultFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    meta: Option<VaultMeta>,
}

/// 共享保险箱状态（注入为 Tauri State，并以 `Arc` 与各工具状态共享同一实例）。
pub struct VaultState {
    path: PathBuf,
    /// 主密码元信息（KDF + 校验块）；None = 尚未设置主密码。
    meta: Mutex<Option<VaultMeta>>,
    /// 解锁后缓存的 32B 密钥；None = 锁定。
    key: Mutex<Option<[u8; 32]>>,
}

impl VaultState {
    pub fn new(path: PathBuf) -> Self {
        let meta = load(&path);
        VaultState {
            path,
            meta: Mutex::new(meta),
            key: Mutex::new(None),
        }
    }

    /// 首启迁移：当 `vault.json` 尚无主密码元信息时，从旧 connections.json 的 vault 字段
    /// 逐字采纳。KDF 参数原样保留 → 派生密钥不变 → 既有密文无需重加密。
    /// 幂等：已有 meta（含本次已迁移）则跳过。
    pub fn migrate_from_legacy(&self, legacy: Option<VaultMeta>) {
        let mut slot = self.meta.lock().unwrap();
        if slot.is_none() {
            if let Some(meta) = legacy {
                *slot = Some(meta);
                save(&self.path, slot.as_ref());
            }
        }
    }

    pub fn has_master(&self) -> bool {
        self.meta.lock().unwrap().is_some()
    }

    pub fn unlocked(&self) -> bool {
        self.key.lock().unwrap().is_some()
    }

    /// 主密码元信息副本（供导出等需随行携带当前 vault 元信息的场景）。
    pub fn meta(&self) -> Option<VaultMeta> {
        self.meta.lock().unwrap().clone()
    }

    /// 取缓存密钥副本（`[u8; 32]` 实现 Copy）；None = 未解锁。
    pub fn key(&self) -> Option<[u8; 32]> {
        *self.key.lock().unwrap()
    }

    /// 设置/清空缓存密钥；清空时擦除旧密钥。
    fn set_key(&self, key: Option<[u8; 32]>) {
        let mut slot = self.key.lock().unwrap();
        if let Some(old) = slot.as_mut() {
            old.zeroize();
        }
        *slot = key;
    }

    /// 首次设置主密码（已设置则拒绝，改用 reset）。
    pub fn set_master(&self, password: &str) -> AppResult<()> {
        if password.is_empty() {
            return Err(AppError::Invalid("主密码不能为空".into()));
        }
        let mut meta = self.meta.lock().unwrap();
        if meta.is_some() {
            return Err(AppError::Invalid("主密码已设置（如需更换请用重置）".into()));
        }
        let kdf = KdfParams::generate();
        let key = vault::derive_key(password, &kdf)?;
        let verifier = vault::make_verifier(&key)?;
        *meta = Some(VaultMeta { kdf, verifier });
        save(&self.path, meta.as_ref());
        drop(meta);
        self.set_key(Some(key));
        Ok(())
    }

    /// 用主密码解锁；正确返回 true 并缓存密钥，错误返回 false。
    pub fn unlock(&self, password: &str) -> AppResult<bool> {
        let meta = self.meta.lock().unwrap().clone();
        let Some(meta) = meta else {
            return Err(AppError::Invalid("尚未设置主密码".into()));
        };
        let key = vault::derive_key(password, &meta.kdf)?;
        if vault::check_verifier(&key, &meta.verifier) {
            self.set_key(Some(key));
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// 锁定（清空缓存密钥）。
    pub fn lock(&self) {
        self.set_key(None);
    }

    /// 重设主密码（生成新 KDF/校验块/密钥）。调用方负责先清空各工具的旧密文。
    pub fn reset(&self, new_password: &str) -> AppResult<()> {
        if new_password.is_empty() {
            return Err(AppError::Invalid("主密码不能为空".into()));
        }
        let kdf = KdfParams::generate();
        let key = vault::derive_key(new_password, &kdf)?;
        let verifier = vault::make_verifier(&key)?;
        {
            let mut meta = self.meta.lock().unwrap();
            *meta = Some(VaultMeta { kdf, verifier });
            save(&self.path, meta.as_ref());
        }
        self.set_key(Some(key));
        Ok(())
    }
}

/// 读取 `vault.json` 中的主密码元信息；文件不存在/损坏返回 None。
fn load(path: &Path) -> Option<VaultMeta> {
    match std::fs::read_to_string(path) {
        Ok(s) => serde_json::from_str::<VaultFile>(&s).ok().and_then(|f| f.meta),
        Err(_) => None,
    }
}

/// 落盘（pretty JSON）。自动创建父目录。
fn save(path: &Path, meta: Option<&VaultMeta>) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let file = VaultFile {
        meta: meta.cloned(),
    };
    if let Ok(json) = serde_json::to_string_pretty(&file) {
        let _ = std::fs::write(path, json);
    }
}
