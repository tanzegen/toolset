//! Tauri 接入层：把 toolset-core 的纯函数包成 #[tauri::command] 并注册。
//! 多数工具是无状态纯函数透传；SSH 终端、HTTP/WS 客户端是有状态工具，独立在 `ssh`/`net` 模块。

mod binlog;
mod gitlab;
mod net;
mod ssh;
mod update;
mod vault;

use toolset_core::cron::CronResult;
use toolset_core::crypto::RsaKeypair;
use toolset_core::error::AppResult;
use toolset_core::hashing::HashResult;
use toolset_core::json::JsonValidateResult;
use toolset_core::localip::LocalIpResult;
use toolset_core::naming::CaseResult;
use toolset_core::numeric::{BaseResult, FloatResult};
use toolset_core::password::PasswordResult;
use toolset_core::regextool::RegexResult;
use toolset_core::subnet::SubnetResult;
use toolset_core::textdiff::DiffResult;
use toolset_core::timestamp::TimestampResult;
use toolset_core::{
    crypto, cron, encoding, hashing, json, jsonstruct, localip, naming, numeric, password,
    regextool, subnet, textdiff, timestamp, xml, xmljson, xmlstruct, zhconvert,
};

#[tauri::command]
fn timestamp_convert(input: String, unit: String, tz: String) -> AppResult<TimestampResult> {
    timestamp::timestamp_convert(input, unit, tz)
}

#[tauri::command]
fn timestamp_from_datetime(datetime: String, tz: String) -> AppResult<TimestampResult> {
    timestamp::timestamp_from_datetime(datetime, tz)
}

#[tauri::command]
fn now_millis() -> String {
    timestamp::now_millis()
}

#[tauri::command]
fn list_timezones() -> Vec<String> {
    timestamp::list_timezones()
}

#[tauri::command]
fn hex_to_float(hex: String, width: String) -> AppResult<FloatResult> {
    numeric::hex_to_float(hex, width)
}

#[tauri::command]
fn float_to_hex(value: String, width: String) -> AppResult<FloatResult> {
    numeric::float_to_hex(value, width)
}

#[tauri::command]
fn base_convert(input: String, from_base: u32, bit_width: u32) -> AppResult<BaseResult> {
    numeric::base_convert(input, from_base, bit_width)
}

#[tauri::command]
fn base64_encode(input: String, url_safe: bool) -> String {
    encoding::base64_encode(input, url_safe)
}

#[tauri::command]
fn base64_decode(input: String, url_safe: bool) -> AppResult<String> {
    encoding::base64_decode(input, url_safe)
}

#[tauri::command]
fn url_encode(input: String) -> String {
    encoding::url_encode(input)
}

#[tauri::command]
fn url_decode(input: String) -> AppResult<String> {
    encoding::url_decode(input)
}

#[tauri::command]
fn json_format(input: String, indent: u8) -> AppResult<String> {
    json::json_format(input, indent)
}

#[tauri::command]
fn json_minify(input: String) -> AppResult<String> {
    json::json_minify(input)
}

#[tauri::command]
fn json_validate(input: String) -> JsonValidateResult {
    json::json_validate(input)
}

#[tauri::command]
fn json_pick(input: String, paths: Vec<String>) -> AppResult<String> {
    json::json_pick(input, paths)
}

#[tauri::command]
fn xml_format(input: String, indent: u8) -> AppResult<String> {
    xml::xml_format(input, indent)
}

#[tauri::command]
fn xml_minify(input: String) -> AppResult<String> {
    xml::xml_minify(input)
}

#[tauri::command]
fn xml_pick(input: String, paths: Vec<String>) -> AppResult<String> {
    xml::xml_pick(input, paths)
}

#[tauri::command]
fn xml_to_struct(xml: String, lang: String, root_name: String) -> AppResult<String> {
    xmlstruct::xml_to_struct(xml, lang, root_name)
}

#[tauri::command]
fn xml_to_json(input: String, indent: u8) -> AppResult<String> {
    xmljson::xml_to_json(input, indent)
}

#[tauri::command]
fn json_to_xml(input: String, indent: u8) -> AppResult<String> {
    xmljson::json_to_xml(input, indent)
}

#[tauri::command]
fn hash_text(input: String) -> HashResult {
    hashing::hash_text(input)
}

#[tauri::command]
fn uuid_v4(count: u32) -> Vec<String> {
    hashing::uuid_v4(count)
}

#[tauri::command]
fn cron_explain(expr: String, tz: String, count: u32) -> AppResult<CronResult> {
    cron::cron_explain(expr, tz, count)
}

#[tauri::command]
fn regex_test(
    pattern: String,
    flags: String,
    text: String,
    replacement: Option<String>,
) -> AppResult<RegexResult> {
    regextool::regex_test(pattern, flags, text, replacement)
}

#[tauri::command]
fn subnet_calc(input: String) -> AppResult<SubnetResult> {
    subnet::subnet_calc(input)
}

#[tauri::command]
fn json_to_struct(json: String, lang: String, root_name: String) -> AppResult<String> {
    jsonstruct::json_to_struct(json, lang, root_name)
}

#[tauri::command]
fn convert_case(input: String) -> AppResult<CaseResult> {
    naming::convert_case(input)
}

#[tauri::command]
fn text_diff(left: String, right: String) -> AppResult<DiffResult> {
    textdiff::text_diff(left, right)
}

#[tauri::command]
fn local_ips() -> AppResult<LocalIpResult> {
    localip::local_ips()
}

#[allow(clippy::too_many_arguments)]
#[tauri::command]
fn generate_password(
    digits: bool,
    lower: bool,
    upper: bool,
    symbols: bool,
    length: u32,
    count: u32,
    must_include: String,
    exclude: String,
    exclude_confusable: bool,
) -> AppResult<PasswordResult> {
    password::generate_password(
        digits,
        lower,
        upper,
        symbols,
        length as usize,
        count as usize,
        must_include,
        exclude,
        exclude_confusable,
    )
}

#[tauri::command]
fn crypto_process(
    algo: String,
    direction: String,
    key_mode: String,
    key: String,
    input: String,
) -> AppResult<String> {
    crypto::crypto_process(algo, direction, key_mode, key, input)
}

#[tauri::command]
fn rsa_generate(bits: u32) -> AppResult<RsaKeypair> {
    crypto::rsa_generate(bits)
}

#[tauri::command]
fn zh_convert(text: String, target: String) -> AppResult<String> {
    zhconvert::zh_convert(text, target)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // 降低 WebView2 内存占用：单渲染进程、关闭独立 GPU 进程、裁剪 Edge 专有特性。
    // WebView2 运行时会读取该环境变量，需在创建 webview 前设置。
    std::env::set_var(
        "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
        "--disable-gpu --renderer-process-limit=1 --disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection",
    );

    tauri::Builder::default()
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            use std::sync::Arc;
            use tauri::Manager;
            // 连接配置落在应用配置目录（不进仓库）。
            let dir = app.path().app_config_dir().map_err(|e| e.to_string())?;
            let conn_path = dir.join("connections.json");
            // 共享主密码保险箱：SSH 与 GitLab 等工具共用同一把主密码、同一解锁会话。
            let vault = Arc::new(vault::VaultState::new(dir.join("vault.json")));
            // 首启迁移：vault.json 尚无主密码元信息时，从旧 connections.json 的 vault 字段逐字采纳。
            // KDF 参数原样保留 → 派生密钥不变 → 既有 SSH 密文无需重加密即可继续解密。
            vault.migrate_from_legacy(ssh::store::load(&conn_path).vault);
            app.manage(ssh::SshState::new(conn_path, vault.clone()));
            app.manage(gitlab::GitlabState::new(dir.join("gitlab.json"), vault.clone()));
            app.manage(binlog::BinlogState::new(dir.join("binlog.json"), vault.clone()));
            app.manage(net::NetState::default());
            app.manage(vault);
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            timestamp_convert,
            timestamp_from_datetime,
            now_millis,
            list_timezones,
            hex_to_float,
            float_to_hex,
            base_convert,
            base64_encode,
            base64_decode,
            url_encode,
            url_decode,
            json_format,
            json_minify,
            json_validate,
            json_pick,
            xml_format,
            xml_minify,
            xml_pick,
            xml_to_struct,
            xml_to_json,
            json_to_xml,
            hash_text,
            uuid_v4,
            cron_explain,
            regex_test,
            subnet_calc,
            json_to_struct,
            convert_case,
            text_diff,
            local_ips,
            generate_password,
            crypto_process,
            rsa_generate,
            zh_convert,
            // —— SSH 终端工具 ——
            ssh::commands::ssh_vault_status,
            ssh::commands::ssh_vault_set_master,
            ssh::commands::ssh_vault_unlock,
            ssh::commands::ssh_vault_lock,
            ssh::commands::ssh_vault_reset,
            ssh::commands::ssh_conn_list,
            ssh::commands::ssh_conn_save,
            ssh::commands::ssh_conn_delete,
            ssh::commands::ssh_conn_clone,
            ssh::commands::ssh_conn_reorder,
            ssh::commands::ssh_conn_export_selected,
            ssh::commands::ssh_conn_import,
            ssh::commands::ssh_connect,
            ssh::commands::ssh_write,
            ssh::commands::ssh_resize,
            ssh::commands::ssh_close,
            // —— 本地终端（复用会话读写/关闭命令）——
            ssh::local::local_open,
            // —— HTTP / WebSocket 客户端 ——
            net::http::http_send,
            net::http::curl_parse,
            net::ws::ws_connect,
            net::ws::ws_send,
            net::ws::ws_ping,
            net::ws::ws_close,
            // —— SMTP 发件测试 ——
            net::smtp::smtp_test,
            // —— GitLab 仓库工具 ——
            gitlab::commands::gitlab_conn_list,
            gitlab::commands::gitlab_conn_save,
            gitlab::commands::gitlab_conn_delete,
            gitlab::commands::gitlab_conn_set_active,
            gitlab::commands::gitlab_test_connection,
            gitlab::commands::gitlab_list_groups,
            gitlab::commands::gitlab_list_target_groups,
            gitlab::commands::gitlab_create_group,
            gitlab::commands::gitlab_list_projects,
            gitlab::commands::gitlab_search_projects,
            gitlab::commands::gitlab_preflight,
            gitlab::commands::gitlab_bulk_create,
            // —— Binlog 变更追踪工具 ——
            binlog::commands::binlog_conn_list,
            binlog::commands::binlog_conn_save,
            binlog::commands::binlog_conn_delete,
            binlog::commands::binlog_conn_set_active,
            binlog::commands::binlog_list_databases,
            binlog::commands::binlog_list_tables,
            binlog::commands::binlog_browse_rows,
            binlog::commands::binlog_query,
            binlog::commands::binlog_preflight,
            binlog::commands::binlog_scan_start,
            binlog::commands::binlog_scan_cancel,
            // —— 自动更新检查 ——
            update::update_check,
            update::update_open,
            // —— SFTP 文件传输 ——
            ssh::sftp::sftp_open,
            ssh::sftp::sftp_home,
            ssh::sftp::sftp_list,
            ssh::sftp::sftp_mkdir,
            ssh::sftp::sftp_remove,
            ssh::sftp::sftp_rmdir,
            ssh::sftp::sftp_rename,
            ssh::sftp::sftp_download,
            ssh::sftp::sftp_upload,
            ssh::sftp::sftp_upload_bytes,
            ssh::sftp::sftp_close,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
