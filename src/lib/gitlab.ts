// GitLab 仓库工具的命令封装（与后端 gitlab::commands 一一对应）。
// Tauri 默认把 JS camelCase 参数转为 Rust snake_case，故这里用 camelCase。
// 注：Group/Project/CurrentUser 字段沿用 GitLab 原生命名（snake_case 透传），其余 DTO 为 camelCase。

import { invoke, Channel } from "@tauri-apps/api/core";

export interface GitlabConnView {
  id: string;
  name: string;
  baseUrl: string;
  skipTls: boolean;
  username: string | null;
  hasToken: boolean;
}

export interface GitlabConnList {
  connections: GitlabConnView[];
  activeId: string | null;
}

export interface GitlabConnInput {
  id?: string; // 省略 = 新建
  name: string;
  baseUrl: string;
  skipTls: boolean;
}

export interface GitlabUser {
  id: number;
  username: string;
  name: string;
}

export interface GitlabGroup {
  id: number;
  name: string;
  full_path: string;
}

export interface GitlabProject {
  id: number;
  name: string;
  path: string;
  path_with_namespace: string;
  web_url: string;
  description: string | null;
  visibility: string;
  archived: boolean;
}

/** 群组树节点：由扁平 membership 列表按 full_path 构建。id 为 null 表示「中间父节点」（用户非其直接成员，仅占位，不可直接列项目）。 */
export interface GroupNode {
  path: string; // 累积 full_path，如 "a/b"
  name: string; // 末段显示名
  id: number | null;
  children: GroupNode[];
}

/** 由扁平群组列表构建层级树，按需补出缺失的中间父节点。 */
export function buildGroupTree(groups: GitlabGroup[]): GroupNode[] {
  const roots: GroupNode[] = [];
  const byPath = new Map<string, GroupNode>();
  function ensure(path: string): GroupNode {
    const existing = byPath.get(path);
    if (existing) return existing;
    const idx = path.lastIndexOf("/");
    const node: GroupNode = { path, name: path.slice(idx + 1), id: null, children: [] };
    byPath.set(path, node);
    if (idx >= 0) ensure(path.slice(0, idx)).children.push(node);
    else roots.push(node);
    return node;
  }
  for (const g of groups) {
    const node = ensure(g.full_path);
    node.id = g.id;
    if (g.name) node.name = g.name;
  }
  const sortRec = (nodes: GroupNode[]) => {
    nodes.sort((a, b) => a.path.localeCompare(b.path));
    nodes.forEach((n) => sortRec(n.children));
  };
  sortRec(roots);
  return roots;
}

export interface PreflightSplit {
  willCreate: string[];
  willSkip: string[];
}

export interface SourceProject {
  name: string;
  path: string;
  visibility: string;
  description: string | null;
}

export interface ResultItem {
  path: string;
  status: "success" | "skip" | "fail";
  reason: string;
  url: string | null;
}

export interface BulkProgress {
  index: number;
  total: number;
  item: ResultItem;
}

export const gitlab = {
  connList: () => invoke<GitlabConnList>("gitlab_conn_list"),
  // token：undefined=保持原样，""=清除，非空=校验有效性后加密设置
  connSave: (conn: GitlabConnInput, token?: string) =>
    invoke<GitlabConnView>("gitlab_conn_save", { conn, token }),
  connDelete: (id: string) => invoke<void>("gitlab_conn_delete", { id }),
  connSetActive: (id: string) => invoke<void>("gitlab_conn_set_active", { id }),
  testConnection: (id: string) => invoke<GitlabUser>("gitlab_test_connection", { id }),

  listGroups: (search?: string) => invoke<GitlabGroup[]>("gitlab_list_groups", { search }),
  listTargetGroups: (search?: string) =>
    invoke<GitlabGroup[]>("gitlab_list_target_groups", { search }),
  createGroup: (name: string, path: string, parentId?: number, visibility?: string) =>
    invoke<GitlabGroup>("gitlab_create_group", { name, path, parentId, visibility }),
  listProjects: (groupId: number, includeArchived: boolean) =>
    invoke<GitlabProject[]>("gitlab_list_projects", { groupId, includeArchived }),
  searchProjects: (query: string, includeArchived: boolean) =>
    invoke<GitlabProject[]>("gitlab_search_projects", { query, includeArchived }),

  preflight: (sourcePaths: string[], targetGroupId: number) =>
    invoke<PreflightSplit>("gitlab_preflight", { sourcePaths, targetGroupId }),
  bulkCreate: (
    sources: SourceProject[],
    targetGroupId: number,
    initializeWithReadme: boolean,
    channel: Channel<BulkProgress>,
  ) =>
    invoke<ResultItem[]>("gitlab_bulk_create", {
      sources,
      targetGroupId,
      initializeWithReadme,
      channel,
    }),
};
