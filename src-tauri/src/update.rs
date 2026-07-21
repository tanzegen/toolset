//! 自动更新检查：查询 GitHub Releases 最新版本，比当前新则由前端弹出提示。
//! 只做「检查 + 跳转下载页」，不做应用内下载安装（无签名/增量基建负担）。
//! 当前版本取 tauri.conf.json 的 version（CI 发布时用 git tag 覆盖该字段，
//! 是版本号唯一事实源；Cargo.toml 的版本常年不维护，禁止用 CARGO_PKG_VERSION）。

use serde::Serialize;
use toolset_core::error::{AppError, AppResult};

const RELEASES_API: &str = "https://api.github.com/repos/tanzegen/toolset/releases/latest";
const RELEASES_PAGE: &str = "https://github.com/tanzegen/toolset/releases";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateInfo {
    pub current: String,
    pub latest: String,
    /// 新版本发布页（供「前往下载」跳转）
    pub url: String,
    /// release 说明（可能为空）
    pub notes: String,
}

/// 有新版本返回 Some，已是最新（或仓库尚无 release）返回 None。
#[tauri::command]
pub async fn update_check(app: tauri::AppHandle) -> AppResult<Option<UpdateInfo>> {
    let current = app.package_info().version.to_string();
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(8))
        .build()
        .map_err(|e| AppError::Invalid(format!("HTTP 客户端构建失败：{e}")))?;
    let resp = client
        .get(RELEASES_API)
        // GitHub API 要求 User-Agent，缺失直接 403
        .header("User-Agent", "toolset-update-check")
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .map_err(|e| AppError::Invalid(format!("检查更新失败：{e}")))?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !resp.status().is_success() {
        return Err(AppError::Invalid(format!("检查更新失败：HTTP {}", resp.status())));
    }
    let text = resp
        .text()
        .await
        .map_err(|e| AppError::Invalid(format!("检查更新失败：读取响应错误 {e}")))?;
    let body: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| AppError::Invalid(format!("检查更新失败：响应解析错误 {e}")))?;

    let tag = body["tag_name"].as_str().unwrap_or_default();
    if !toolset_core::version::is_newer(tag, &current) {
        return Ok(None);
    }
    Ok(Some(UpdateInfo {
        current,
        latest: tag.trim_start_matches(['v', 'V']).to_string(),
        url: body["html_url"].as_str().unwrap_or(RELEASES_PAGE).to_string(),
        notes: body["body"].as_str().unwrap_or_default().to_string(),
    }))
}

/// 用系统默认浏览器打开发布页。仅允许本仓库 GitHub 页面，防止被喂任意 URL。
#[tauri::command]
pub fn update_open(url: String) -> AppResult<()> {
    if !url.starts_with("https://github.com/tanzegen/toolset") {
        return Err(AppError::Invalid("仅允许打开本项目的 GitHub 页面".into()));
    }
    let spawned = {
        #[cfg(target_os = "windows")]
        {
            // rundll32 方式无 cmd 引号转义问题
            std::process::Command::new("rundll32")
                .args(["url.dll,FileProtocolHandler", &url])
                .spawn()
        }
        #[cfg(target_os = "macos")]
        {
            std::process::Command::new("open").arg(&url).spawn()
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            std::process::Command::new("xdg-open").arg(&url).spawn()
        }
    };
    spawned
        .map(|_| ())
        .map_err(|e| AppError::Invalid(format!("打开浏览器失败：{e}")))
}
