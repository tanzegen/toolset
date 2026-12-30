// HTTP / WebSocket 客户端与 SMTP 发件测试的命令封装（与后端 net::http / net::ws / net::smtp 对应）。
import { invoke, Channel } from "@tauri-apps/api/core";

export interface KV {
  key: string;
  value: string;
}

export interface HttpReq {
  method: string;
  url: string;
  params: KV[];
  headers: KV[];
  bodyType: "none" | "json" | "raw" | "form";
  body: string;
  form: KV[];
  vars: KV[];
  followRedirects: boolean;
  timeoutMs: number;
  skipTlsVerify: boolean;
}

export interface HttpResp {
  status: number;
  statusText: string;
  headers: KV[];
  body: string;
  size: number;
  timeMs: number;
  finalUrl: string;
}

export interface CurlParsed {
  method: string;
  url: string;
  headers: KV[];
  body: string;
  user: string | null;
}

export type WsFrame =
  | { kind: "message"; text: boolean; data: string }
  | { kind: "status"; state: string; msg: string };

export type SmtpSecurity = "ssl" | "starttls" | "none";

export interface SmtpTestReq {
  host: string;
  port: number;
  security: SmtpSecurity;
  username: string;
  password: string;
  from: string;
  to: string | null; // null = 只验证连接与登录，不发信
  skipTlsVerify: boolean;
}

export interface SmtpStep {
  step: "connect" | "starttls" | "auth" | "send";
  ok: boolean;
  detail: string;
  timeMs: number;
}

/** 协议通讯日志的一行；登录凭据已由后端替换为 ***。 */
export interface SmtpLogLine {
  direction: "client" | "server";
  text: string;
  atMs: number; // 距测试开始的毫秒数
}

export interface SmtpReport {
  steps: SmtpStep[]; // 某步失败时止于该步
  log: SmtpLogLine[];
}

export const net = {
  httpSend: (req: HttpReq) => invoke<HttpResp>("http_send", { req }),
  curlParse: (text: string) => invoke<CurlParsed>("curl_parse", { text }),

  wsConnect: (url: string, headers: KV[], channel: Channel<WsFrame>) =>
    invoke<string>("ws_connect", { url, headers, channel }),
  wsSend: (sessionId: string, text: boolean, data: string) =>
    invoke<void>("ws_send", { sessionId, text, data }),
  wsPing: (sessionId: string) => invoke<void>("ws_ping", { sessionId }),
  wsClose: (sessionId: string) => invoke<void>("ws_close", { sessionId }),

  smtpTest: (req: SmtpTestReq) => invoke<SmtpReport>("smtp_test", { req }),
};
