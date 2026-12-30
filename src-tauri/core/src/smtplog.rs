//! SMTP 协议通讯日志：把 lettre 的收发事件整理为逐行记录，并隐去登录凭据。无 I/O，可单测。

use serde::Serialize;

const SENT_PREFIX: &str = "Wrote: ";
const RECEIVED_PREFIX: &str = "<< ";
/// lettre 在日志事件中用它代替真实换行。
const LINE_BREAK: &str = "<CRLF>";
const REDACTED: &str = "***";

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Client,
    Server,
}

#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogLine {
    pub direction: Direction,
    pub text: String,
    pub at_ms: u64, // 距测试开始的毫秒数
}

#[derive(Default)]
pub struct Transcript {
    pub lines: Vec<LogLine>,
    /// 服务器刚以 334 索取凭据，客户端的下一次发送即为账号或密码。
    credential_requested: bool,
}

impl Transcript {
    /// 记录一条 lettre 日志事件。只收录能识别的收发内容：格式未知的事件可能含未脱敏的凭据，直接丢弃。
    pub fn record(&mut self, event: &str, at_ms: u64) {
        if let Some(sent) = event.strip_prefix(SENT_PREFIX) {
            self.record_sent(sent, at_ms);
        } else if let Some(received) = event.strip_prefix(RECEIVED_PREFIX) {
            self.credential_requested = received.starts_with("334");
            self.push(Direction::Server, received, at_ms);
        }
    }

    fn record_sent(&mut self, sent: &str, at_ms: u64) {
        if self.credential_requested {
            self.credential_requested = false;
            self.push(Direction::Client, REDACTED, at_ms);
        } else if sent.starts_with("AUTH ") {
            self.push(Direction::Client, &redact_auth_command(sent), at_ms);
        } else {
            self.push(Direction::Client, sent, at_ms);
        }
    }

    fn push(&mut self, direction: Direction, content: &str, at_ms: u64) {
        let content = content.strip_suffix(LINE_BREAK).unwrap_or(content);
        for text in content.split(LINE_BREAK) {
            self.lines.push(LogLine {
                direction,
                text: text.to_string(),
                at_ms,
            });
        }
    }
}

/// `AUTH <机制> [凭据]`：保留机制名，凭据替换为占位符。
fn redact_auth_command(command: &str) -> String {
    let command = command.strip_suffix(LINE_BREAK).unwrap_or(command);
    let mut parts = command.splitn(3, ' ');
    let verb = parts.next().unwrap_or_default();
    let mechanism = parts.next().unwrap_or_default();
    match parts.next() {
        Some(_credential) => format!("{verb} {mechanism} {REDACTED}"),
        None => format!("{verb} {mechanism}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn transcript(events: &[&str]) -> Vec<(Direction, String)> {
        let mut transcript = Transcript::default();
        for event in events {
            transcript.record(event, 0);
        }
        transcript.lines.into_iter().map(|line| (line.direction, line.text)).collect()
    }

    fn client(text: &str) -> (Direction, String) {
        (Direction::Client, text.to_string())
    }

    fn server(text: &str) -> (Direction, String) {
        (Direction::Server, text.to_string())
    }

    #[test]
    fn auth_plain_hides_credential() {
        assert_eq!(
            transcript(&["Wrote: AUTH PLAIN AG1lAHNlY3JldA==<CRLF>", "<< 235 ok<CRLF>"]),
            [client("AUTH PLAIN ***"), server("235 ok")]
        );
    }

    #[test]
    fn auth_login_hides_username_and_password() {
        assert_eq!(
            transcript(&[
                "Wrote: AUTH LOGIN<CRLF>",
                "<< 334 VXNlcm5hbWU6<CRLF>",
                "Wrote: bWU=<CRLF>",
                "<< 334 UGFzc3dvcmQ6<CRLF>",
                "Wrote: c2VjcmV0<CRLF>",
                "<< 535 authentication failed<CRLF>",
                "Wrote: QUIT<CRLF>",
            ]),
            [
                client("AUTH LOGIN"),
                server("334 VXNlcm5hbWU6"),
                client("***"),
                server("334 UGFzc3dvcmQ6"),
                client("***"),
                server("535 authentication failed"),
                client("QUIT"),
            ]
        );
    }

    #[test]
    fn message_content_is_split_into_lines() {
        assert_eq!(
            transcript(&["Wrote: Subject: hi<CRLF><CRLF>body<CRLF>"]),
            [client("Subject: hi"), client(""), client("body")]
        );
    }

    #[test]
    fn unrecognized_events_are_dropped() {
        assert_eq!(transcript(&["connection encrypted", "sent AUTH PLAIN c2VjcmV0"]), []);
    }
}
