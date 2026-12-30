//! SMTP 发件测试：lettre(rustls)。按「连接 → STARTTLS → 登录 → 发信」逐步执行并记录结果，
//! 任一步失败即停止，用户据此定位是哪一项配置有误。
//! 协议通讯日志取自 lettre 的 tracing 事件，经 `toolset_core::smtplog` 脱敏后返回。

use std::fmt::Debug;
use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use lettre::message::header::ContentType;
use lettre::message::Mailbox;
use lettre::transport::smtp::authentication::{Credentials, Mechanism};
use lettre::transport::smtp::client::{AsyncSmtpConnection, TlsParameters};
use lettre::transport::smtp::extension::ClientId;
use lettre::transport::smtp::response::Response;
use lettre::transport::smtp::Error as SmtpError;
use lettre::Message;
use serde::{Deserialize, Serialize};
use tokio::time::timeout;
use tracing::field::{Field, Visit};
use tracing::instrument::WithSubscriber;
use tracing::span::{Attributes, Id, Record};
use tracing::{Event, Metadata, Subscriber};
use uuid::Uuid;

use toolset_core::error::{AppError, AppResult};
use toolset_core::smtplog::{LogLine, Transcript};

/// 单步限时。lettre 的超时只覆盖 TCP 建连；加密方式选错时双方会互相等待对方先开口，须自行限时。
const STEP_TIMEOUT: Duration = Duration::from_secs(15);
/// 单个解析地址的建连限时，避免一个不通的地址（常见于 IPv6）耗尽整步时间。
const ADDRESS_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Security {
    /// 建连即 TLS（通常为 465 端口）
    Ssl,
    /// 明文建连后升级为 TLS（通常为 587 端口）
    Starttls,
    None,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SmtpTestReq {
    host: String,
    port: u16,
    security: Security,
    username: String, // 空 = 服务器无需登录
    password: String,
    from: String,       // 空 = 同 username
    to: Option<String>, // None = 只验证连接与登录，不发信
    skip_tls_verify: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SmtpStep {
    step: &'static str, // connect|starttls|auth|send
    ok: bool,
    detail: String,
    time_ms: u64,
}

#[derive(Serialize)]
pub struct SmtpReport {
    steps: Vec<SmtpStep>,
    log: Vec<LogLine>,
}

#[tauri::command]
pub async fn smtp_test(req: SmtpTestReq) -> AppResult<SmtpReport> {
    let host = req.host.trim();
    if host.is_empty() {
        return Err(AppError::Invalid("请填写 SMTP 服务器地址".into()));
    }
    let tls = TlsParameters::builder(host.to_string())
        .dangerous_accept_invalid_certs(req.skip_tls_verify)
        .build()
        .map_err(|e| AppError::Invalid(format!("TLS 初始化失败：{e}")))?;
    let message = match &req.to {
        Some(to) => Some(build_test_message(&req, to)?),
        None => None,
    };

    let mut steps = Vec::new();
    let transcript = Arc::new(Mutex::new(Transcript::default()));
    let collector = TranscriptCollector {
        started: Instant::now(),
        transcript: transcript.clone(),
    };
    run_steps(&req, host, tls, message, &mut steps)
        .with_subscriber(collector)
        .await;

    let log = std::mem::take(&mut transcript.lock().unwrap().lines);
    Ok(SmtpReport { steps, log })
}

/// 依次执行各步并写入 `steps`；某步失败时返回 None 提前结束。
async fn run_steps(
    req: &SmtpTestReq,
    host: &str,
    tls: TlsParameters,
    message: Option<Message>,
    steps: &mut Vec<SmtpStep>,
) -> Option<()> {
    let hello_name = ClientId::default();
    let implicit_tls = (req.security == Security::Ssl).then(|| tls.clone());

    let connecting = AsyncSmtpConnection::connect_tokio1(
        (host, req.port),
        Some(ADDRESS_TIMEOUT),
        &hello_name,
        implicit_tls,
        None,
    );
    let mut conn = run_step(steps, "connect", connecting, |conn| {
        format!("服务器标识：{}", conn.server_info().name())
    })
    .await?;

    if req.security == Security::Starttls {
        let upgrading = conn.starttls(tls, &hello_name);
        run_step(steps, "starttls", upgrading, |_| "已升级为加密连接".into()).await?;
    }

    if !req.username.is_empty() {
        let credentials = Credentials::new(req.username.clone(), req.password.clone());
        let logging_in = conn.auth(&[Mechanism::Plain, Mechanism::Login], &credentials);
        run_step(steps, "auth", logging_in, reply_text).await?;
    }

    if let Some(message) = message {
        let content = message.formatted();
        let sending = conn.send(message.envelope(), &content);
        run_step(steps, "send", sending, reply_text).await?;
    }

    // 结论已经得出，礼貌性退出的成败不影响结果。
    let _ = timeout(STEP_TIMEOUT, conn.quit()).await;
    Some(())
}

/// 限时执行一步并记录耗时与结果；成功返回该步产物，失败或超时返回 None。
async fn run_step<T>(
    steps: &mut Vec<SmtpStep>,
    step: &'static str,
    action: impl Future<Output = Result<T, SmtpError>>,
    describe: impl Fn(&T) -> String,
) -> Option<T> {
    let started = Instant::now();
    let outcome = match timeout(STEP_TIMEOUT, action).await {
        Ok(result) => result.map_err(|e| e.to_string()),
        Err(_) => Err(format!("{} 秒内未完成，已超时", STEP_TIMEOUT.as_secs())),
    };
    let time_ms = started.elapsed().as_millis() as u64;

    let (ok, detail) = match &outcome {
        Ok(value) => (true, describe(value)),
        Err(reason) => (false, reason.clone()),
    };
    steps.push(SmtpStep { step, ok, detail, time_ms });
    outcome.ok()
}

/// 仅在一次测试期间生效的 tracing 订阅者：把 lettre 的收发事件写入 `transcript`。
struct TranscriptCollector {
    started: Instant,
    transcript: Arc<Mutex<Transcript>>,
}

impl Subscriber for TranscriptCollector {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        metadata.is_event() && metadata.target().starts_with("lettre::transport::smtp")
    }

    fn event(&self, event: &Event<'_>) {
        let mut message = EventMessage::default();
        event.record(&mut message);
        let at_ms = self.started.elapsed().as_millis() as u64;
        self.transcript.lock().unwrap().record(&message.0, at_ms);
    }

    // 只关心事件，span 相关接口按 trait 要求给出空实现。
    fn new_span(&self, _: &Attributes<'_>) -> Id {
        Id::from_u64(1)
    }
    fn record(&self, _: &Id, _: &Record<'_>) {}
    fn record_follows_from(&self, _: &Id, _: &Id) {}
    fn enter(&self, _: &Id) {}
    fn exit(&self, _: &Id) {}
}

/// 取出 tracing 事件的正文（`message` 字段）。
#[derive(Default)]
struct EventMessage(String);

impl Visit for EventMessage {
    fn record_debug(&mut self, field: &Field, value: &dyn Debug) {
        if field.name() == "message" {
            self.0 = format!("{value:?}");
        }
    }
}

fn reply_text(reply: &Response) -> String {
    let lines: Vec<&str> = reply.message().collect();
    format!("{} {}", reply.code(), lines.join(" "))
}

fn build_test_message(req: &SmtpTestReq, to: &str) -> AppResult<Message> {
    let from = if req.from.trim().is_empty() {
        &req.username
    } else {
        &req.from
    };
    let from = parse_mailbox(from, "发件人")?;
    let to = parse_mailbox(to, "收件人")?;
    // 部分收件方（如 Gmail）会拒收缺少 Message-ID 的邮件，lettre 默认不生成。
    let message_id = format!("<{}@{}>", Uuid::new_v4(), from.email.domain());

    Message::builder()
        .message_id(Some(message_id))
        .from(from)
        .to(to)
        .subject("SMTP 发件测试")
        .header(ContentType::TEXT_PLAIN)
        .body("这是一封 SMTP 测试邮件，收到即说明发件配置可用。".to_string())
        .map_err(|e| AppError::Invalid(format!("测试邮件生成失败：{e}")))
}

fn parse_mailbox(input: &str, field: &str) -> AppResult<Mailbox> {
    input
        .trim()
        .parse()
        .map_err(|e| AppError::Invalid(format!("{field}地址格式不正确：{e}")))
}
