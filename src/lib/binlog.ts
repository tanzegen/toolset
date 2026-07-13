// Binlog 变更追踪工具的命令封装（与后端 binlog::commands 一一对应）。
// Tauri 默认把 JS camelCase 参数转为 Rust snake_case，故这里用 camelCase。

import { invoke, Channel } from "@tauri-apps/api/core";

export interface BinlogConnView {
  id: string;
  name: string;
  host: string;
  port: number;
  username: string;
  defaultDb: string | null;
  hasPassword: boolean;
  compress: boolean;
}

export interface BinlogConnList {
  connections: BinlogConnView[];
  activeId: string | null;
}

export interface BinlogConnInput {
  id?: string; // 省略 = 新建
  name: string;
  host: string;
  port: number;
  username: string;
  defaultDb?: string | null;
  /** 压缩传输（远程库推荐，可加速变更扫描） */
  compress?: boolean;
}

/** 追踪锚点：主键，或退化的非空唯一键。 */
export interface TableAnchor {
  kind: "primary" | "unique";
  name: string;
  columns: string[];
}

export interface TableInfo {
  name: string;
  anchor: TableAnchor | null;
}

/** 单元格：v=文本（完整值 ≤64KiB），t=超限截断。 */
export interface CellView {
  v: string;
  t: boolean;
}

export interface RowsPage {
  columns: string[];
  /** 列注释（与 columns 对齐；SQL 检索结果为空串） */
  comments: string[];
  rows: CellView[][];
  hasMore: boolean;
  capped: boolean;
}

export interface PreflightItem {
  key: string;
  status: "pass" | "warn" | "fail";
  title: string;
  detail: string;
}

export interface PreflightReport {
  items: PreflightItem[];
  earliestTs: number | null;
  ok: boolean;
}

export interface BinlogChangeEvent {
  ts: number;
  kind: "insert" | "update" | "delete";
  file: string;
  pos: number;
  /** 命中的锚点下标（对应发起扫描时的 anchorSets 顺序，批量追踪按此分组） */
  anchor: number;
  before: CellView[] | null;
  after: CellView[] | null;
  drift: boolean;
}

export interface DdlHit {
  ts: number;
  query: string;
}

export type ScanFrame =
  | { type: "progress"; file: string; bytesDone: number; bytesTotal: number }
  | { type: "event"; event: BinlogChangeEvent }
  | { type: "done"; events: number; stmtSkipped: number; ddlSeen: DdlHit[] }
  | { type: "error"; message: string };

export interface ScanStarted {
  scanId: string;
  columns: string[];
  /** 列注释（与 columns 对齐，无则空串） */
  comments: string[];
  anchorCols: string[];
  fromTs: number;
  toTs: number;
  narrowed: boolean;
}

export const binlog = {
  connList: () => invoke<BinlogConnList>("binlog_conn_list"),
  // password：undefined=保持原样，""=无密码账号，非空=校验连通后加密设置
  connSave: (conn: BinlogConnInput, password?: string) =>
    invoke<BinlogConnView>("binlog_conn_save", { conn, password }),
  connDelete: (id: string) => invoke<string | null>("binlog_conn_delete", { id }),
  connSetActive: (id: string) => invoke<void>("binlog_conn_set_active", { id }),

  listDatabases: () => invoke<string[]>("binlog_list_databases"),
  listTables: (db: string) => invoke<TableInfo[]>("binlog_list_tables", { db }),
  browseRows: (db: string, table: string, page: number, pageSize: number) =>
    invoke<RowsPage>("binlog_browse_rows", { db, table, page, pageSize }),
  query: (db: string, sql: string) => invoke<RowsPage>("binlog_query", { db, sql }),
  preflight: () => invoke<PreflightReport>("binlog_preflight"),

  scanStart: (
    db: string,
    table: string,
    anchorSets: string[][],
    fromTs: number,
    toTs: number,
    channel: Channel<ScanFrame>,
  ) => invoke<ScanStarted>("binlog_scan_start", { db, table, anchorSets, fromTs, toTs, channel }),
  scanCancel: (scanId: string) => invoke<void>("binlog_scan_cancel", { scanId }),
};
