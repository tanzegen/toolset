<script lang="ts">
  import { onMount } from "svelte";
  import { Channel } from "@tauri-apps/api/core";
  import { cls } from "../ui";
  import Icon from "../components/Icon.svelte";
  import VaultModal from "../components/vault/VaultModal.svelte";
  import ConnForm from "../components/gitlab/ConnForm.svelte";
  import GroupForm from "../components/gitlab/GroupForm.svelte";
  import GroupTreeNode from "../components/gitlab/GroupTreeNode.svelte";
  import ContextMenu from "../components/ssh/ContextMenu.svelte";
  import { vault, type VaultStatus } from "../vault";
  import {
    gitlab,
    buildGroupTree,
    type GitlabConnView,
    type GitlabConnInput,
    type GitlabGroup,
    type GitlabProject,
    type GroupNode,
    type PreflightSplit,
    type SourceProject,
    type ResultItem,
    type BulkProgress,
  } from "../gitlab";

  // —— 连接 + vault ——
  let conns = $state<GitlabConnView[]>([]);
  let activeId = $state<string | null>(null);
  let vaultStatus = $state<VaultStatus>({ hasMaster: false, unlocked: false });
  const active = $derived(conns.find((c) => c.id === activeId) ?? null);

  // —— 浏览态 ——
  let mode = $state<"browse" | "search">("browse");
  let groups = $state<GitlabGroup[]>([]);
  let groupsLoaded = $state(false);
  let currentGroup = $state<GitlabGroup | null>(null);
  let projects = $state<GitlabProject[]>([]);
  let includeArchived = $state(false);
  let groupQuery = $state("");
  let projectQuery = $state("");
  let selected = $state<Set<number>>(new Set());
  let loading = $state(false);
  let error = $state("");
  const selectedProjects = $derived(projects.filter((p) => selected.has(p.id)));
  const filteredGroups = $derived(
    groupQuery.trim()
      ? groups.filter((g) => g.full_path.toLowerCase().includes(groupQuery.trim().toLowerCase()))
      : groups,
  );
  // 树状展示：由扁平 membership 列表按 full_path 构建层级；过滤时整树自动展开。
  const groupTree = $derived(buildGroupTree(filteredGroups));
  const expandAllGroups = $derived(groupQuery.trim().length > 0);
  let expandedGroups = $state<Set<string>>(new Set());
  function toggleGroupExpand(path: string) {
    const s = new Set(expandedGroups);
    if (s.has(path)) s.delete(path);
    else s.add(path);
    expandedGroups = s;
  }
  function selectGroupNode(n: GroupNode) {
    const g = groups.find((x) => x.id === n.id);
    if (g) selectGroup(g);
  }

  // —— 弹窗 ——
  let showConnForm = $state(false);
  let editingConn = $state<GitlabConnView | null>(null);
  let showConnMgr = $state(false);
  let vaultMode = $state<null | "set" | "unlock" | "reset">(null);
  let pending: (() => void) | null = null;
  let toast = $state("");

  // —— 目标 + 预检 + 结果 ——
  let showTarget = $state(false);
  let showGroupForm = $state(false);
  let groupFormParent = $state<number | null>(null);
  let groupFormParents = $state<GitlabGroup[]>([]);
  let groupFormContext = $state<"target" | "browse">("target");
  let menu = $state<{ x: number; y: number; items: { label: string; icon?: string; onclick: () => void }[] } | null>(null);
  let targetGroups = $state<GitlabGroup[]>([]);
  let targetQuery = $state("");
  let targetGroup = $state<GitlabGroup | null>(null);
  let expandedTargets = $state<Set<string>>(new Set());
  // 复制整个群组到目标位置
  let copySource = $state<GitlabGroup | null>(null);
  let copyParentSelected = $state(false);
  let copyParentId = $state<number | null>(null);
  let preflight = $state<PreflightSplit | null>(null);
  let initReadme = $state(false);
  // 预检/确认对两条流程通用：projects=批量复制选中项目，groupCopy=复制整个群组。
  let flowMode = $state<"projects" | "groupCopy">("projects");
  let pendingSources = $state<SourceProject[]>([]);
  let pendingNewGroup = $state<{ name: string; path: string; parentId: number | null } | null>(null);
  let creating = $state(false);
  let results = $state<ResultItem[] | null>(null);
  let progress = $state<{ index: number; total: number } | null>(null);

  function flash(m: string) {
    toast = m;
    setTimeout(() => (toast = ""), 2600);
  }

  async function refreshConns() {
    const r = await gitlab.connList();
    conns = r.connections;
    activeId = r.activeId;
  }
  async function refreshVault() {
    vaultStatus = await vault.status();
  }

  onMount(async () => {
    await Promise.all([refreshConns(), refreshVault()]);
  });

  // 需要解锁才能继续的动作：已解锁直接执行，否则弹主密码框并在成功后续跑。
  function ensureUnlocked(action: () => void) {
    if (vaultStatus.unlocked) {
      action();
      return;
    }
    pending = action;
    if (vaultMode) return;
    vaultMode = vaultStatus.hasMaster ? "unlock" : "set";
  }
  function onVaultSuccess() {
    refreshVault();
    const p = pending;
    pending = null;
    p?.();
  }
  function vaultHeaderAction() {
    if (!vaultStatus.hasMaster) vaultMode = "set";
    else if (!vaultStatus.unlocked) vaultMode = "unlock";
    else vault.lock().then(refreshVault);
  }

  // —— 连接管理 ——
  function newConn() {
    editingConn = null;
    showConnForm = true;
  }
  function editConn(c: GitlabConnView) {
    editingConn = c;
    showConnForm = true;
  }
  async function saveConn(input: GitlabConnInput, token?: string) {
    try {
      await gitlab.connSave(input, token);
      await refreshConns();
      showConnForm = false;
      flash("已保存连接");
    } catch (e) {
      const msg = String(e);
      if (msg.includes("__VAULT_LOCKED__")) {
        showConnForm = false;
        ensureUnlocked(() => saveConn(input, token));
      } else {
        flash(msg);
      }
    }
  }
  async function delConn(c: GitlabConnView) {
    if (!confirm(`删除连接「${c.name}」？`)) return;
    await gitlab.connDelete(c.id);
    await refreshConns();
    if (activeId === null) resetBrowse();
  }
  async function switchActive(id: string) {
    await gitlab.connSetActive(id);
    await refreshConns();
    resetBrowse();
    showConnMgr = false;
  }
  function resetBrowse() {
    mode = "browse";
    groups = [];
    groupsLoaded = false;
    currentGroup = null;
    projects = [];
    selected = new Set();
    error = "";
  }

  // —— 浏览 / 搜索 ——
  function loadGroups() {
    ensureUnlocked(async () => {
      mode = "browse";
      error = "";
      loading = true;
      try {
        groups = await gitlab.listGroups(undefined);
        groupsLoaded = true;
      } catch (e) {
        error = String(e);
      } finally {
        loading = false;
      }
    });
  }
  function selectGroup(g: GitlabGroup) {
    currentGroup = g;
    selected = new Set();
    loadProjects();
  }
  async function loadProjects() {
    if (!currentGroup) return;
    error = "";
    loading = true;
    try {
      projects = await gitlab.listProjects(currentGroup.id, includeArchived);
    } catch (e) {
      error = String(e);
    } finally {
      loading = false;
    }
  }
  function doSearch() {
    const q = projectQuery.trim();
    if (!q) return;
    ensureUnlocked(async () => {
      mode = "search";
      currentGroup = null;
      selected = new Set();
      error = "";
      loading = true;
      try {
        projects = await gitlab.searchProjects(q, includeArchived);
      } catch (e) {
        error = String(e);
      } finally {
        loading = false;
      }
    });
  }
  // 归档开关变化：重载当前视图
  function onArchivedToggle() {
    if (mode === "search") doSearch();
    else if (currentGroup) loadProjects();
  }
  function toggleSelect(id: number) {
    const s = new Set(selected);
    if (s.has(id)) s.delete(id);
    else s.add(id);
    selected = s;
  }
  function selectAll() {
    selected = new Set(projects.map((p) => p.id));
  }
  function clearSel() {
    selected = new Set();
  }
  function retry() {
    if (mode === "search") doSearch();
    else if (currentGroup) loadProjects();
    else loadGroups();
  }

  // —— 目标 + 预检 + 创建 ——
  function openTargetPicker() {
    if (selected.size === 0) {
      flash("请先勾选要复制的仓库");
      return;
    }
    ensureUnlocked(async () => {
      targetGroup = null;
      targetQuery = "";
      try {
        targetGroups = await gitlab.listTargetGroups(undefined);
        showTarget = true;
      } catch (e) {
        flash(String(e));
      }
    });
  }
  const filteredTargets = $derived(
    targetQuery.trim()
      ? targetGroups.filter((g) =>
          g.full_path.toLowerCase().includes(targetQuery.trim().toLowerCase()),
        )
      : targetGroups,
  );
  const targetTree = $derived(buildGroupTree(filteredTargets));
  const expandAllTargets = $derived(targetQuery.trim().length > 0);
  function toggleTargetExpand(path: string) {
    const s = new Set(expandedTargets);
    if (s.has(path)) s.delete(path);
    else s.add(path);
    expandedTargets = s;
  }
  function selectTargetNode(n: GroupNode) {
    const g = targetGroups.find((x) => x.id === n.id);
    if (g) targetGroup = g;
  }
  // 打开新建群组表单：target 上下文用 Developer+ 目标群组做父级候选，browse 用浏览群组。
  function openGroupForm(context: "target" | "browse", parentId: number | null) {
    groupFormContext = context;
    groupFormParent = parentId;
    groupFormParents = context === "target" ? targetGroups : groups;
    showGroupForm = true;
  }
  function openNewGroup() {
    openGroupForm("target", null);
  }
  // 群组树右键菜单（虚拟父节点无 id，跳过）。浏览树额外提供「复制群组到…」。
  function groupContextMenu(context: "target" | "browse", n: GroupNode, e: MouseEvent) {
    if (n.id == null) return;
    const gid = n.id;
    const items: { label: string; icon?: string; onclick: () => void }[] = [];
    if (context === "browse") {
      items.push({ label: "复制群组到…", icon: "copy", onclick: () => startGroupCopy(n) });
    }
    items.push({ label: "在此新建子群组", icon: "plus", onclick: () => openGroupForm(context, gid) });
    menu = { x: e.clientX, y: e.clientY, items };
  }
  const onTargetContext = (n: GroupNode, e: MouseEvent) => groupContextMenu("target", n, e);
  const onBrowseContext = (n: GroupNode, e: MouseEvent) => groupContextMenu("browse", n, e);
  function ancestorPaths(fullPath: string): string[] {
    const segs = fullPath.split("/");
    const out: string[] = [];
    let acc = "";
    for (let i = 0; i < segs.length - 1; i++) {
      acc = acc ? `${acc}/${segs[i]}` : segs[i];
      out.push(acc);
    }
    return out;
  }
  async function doCreateGroup(
    name: string,
    path: string,
    parentId: number | null,
    visibility: string,
  ) {
    try {
      const g = await gitlab.createGroup(name, path, parentId ?? undefined, visibility);
      const anc = ancestorPaths(g.full_path);
      if (groupFormContext === "target") {
        targetGroups = [...targetGroups, g];
        targetGroup = g;
        expandedTargets = new Set([...expandedTargets, ...anc]);
      } else {
        // 落回左侧浏览树：加入群组列表、展开祖先，便于继续操作。
        groups = [...groups, g];
        groupsLoaded = true;
        expandedGroups = new Set([...expandedGroups, ...anc]);
      }
      showGroupForm = false;
      flash("已创建群组");
    } catch (e) {
      flash(String(e));
    }
  }
  // —— 复制整个群组 ——
  function startGroupCopy(n: GroupNode) {
    if (n.id == null) return;
    const g = groups.find((x) => x.id === n.id);
    if (!g) return;
    ensureUnlocked(async () => {
      copyParentSelected = false;
      copyParentId = null;
      targetQuery = "";
      copySource = g;
      try {
        targetGroups = await gitlab.listTargetGroups(undefined);
      } catch (e) {
        flash(String(e));
      }
    });
  }
  function selectCopyTopLevel() {
    copyParentSelected = true;
    copyParentId = null;
  }
  function selectCopyParentNode(n: GroupNode) {
    if (n.id == null) return;
    copyParentSelected = true;
    copyParentId = n.id;
  }
  // 复制群组：取源直属项目 → 进预检（建群组延后到确认时，取消则不留空群组）。
  async function runGroupCopyPreflight() {
    if (!copySource || !copyParentSelected) return;
    const source = copySource;
    const parentId = copyParentId;
    let srcProjects;
    try {
      srcProjects = await gitlab.listProjects(source.id, false);
    } catch (e) {
      flash(String(e));
      return;
    }
    const srcPath = source.full_path.split("/").pop() ?? source.name;
    pendingSources = srcProjects.map((p) => ({
      name: p.name,
      path: p.path,
      visibility: p.visibility,
      description: p.description,
    }));
    pendingNewGroup = { name: source.name, path: srcPath, parentId };
    flowMode = "groupCopy";
    preflight = { willCreate: srcProjects.map((p) => p.path), willSkip: [] };
    copySource = null;
  }

  async function runPreflight() {
    if (!targetGroup) return;
    try {
      const pf = await gitlab.preflight(
        selectedProjects.map((p) => p.path),
        targetGroup.id,
      );
      pendingSources = selectedProjects.map((p) => ({
        name: p.name,
        path: p.path,
        visibility: p.visibility,
        description: p.description,
      }));
      pendingNewGroup = null;
      flowMode = "projects";
      preflight = pf;
      showTarget = false;
    } catch (e) {
      flash(String(e));
    }
  }
  async function confirmCreate() {
    const sources = pendingSources;
    preflight = null;
    creating = true;
    results = null;
    progress = null;
    // 解析目标群组 id：复制群组流程在确认时才建群组（取消则不会有空群组）。
    let targetId: number;
    if (flowMode === "groupCopy" && pendingNewGroup) {
      try {
        const ng = await gitlab.createGroup(
          pendingNewGroup.name,
          pendingNewGroup.path,
          pendingNewGroup.parentId ?? undefined,
          undefined,
        );
        targetId = ng.id;
        groups = [...groups, ng];
        groupsLoaded = true;
        expandedGroups = new Set([...expandedGroups, ...ancestorPaths(ng.full_path)]);
      } catch (e) {
        creating = false;
        flash("建群组失败：" + String(e));
        return;
      }
    } else if (targetGroup) {
      targetId = targetGroup.id;
    } else {
      creating = false;
      return;
    }
    if (sources.length === 0) {
      creating = false;
      flash("已创建空群组（源群组无直属项目）");
      return;
    }
    progress = { index: 0, total: sources.length };
    results = [];
    const acc: ResultItem[] = [];
    const ch = new Channel<BulkProgress>();
    ch.onmessage = (msg) => {
      progress = { index: msg.index, total: msg.total };
      acc.push(msg.item);
      results = [...acc];
    };
    try {
      results = await gitlab.bulkCreate(sources, targetId, initReadme, ch);
    } catch (e) {
      flash(String(e));
    } finally {
      creating = false;
    }
  }
  function closeResults() {
    results = null;
    progress = null;
    clearSel();
  }

  const resultStat = $derived.by(() => {
    const r = results ?? [];
    return {
      ok: r.filter((x) => x.status === "success").length,
      skip: r.filter((x) => x.status === "skip").length,
      fail: r.filter((x) => x.status === "fail").length,
    };
  });
  const preflightTargetLabel = $derived(
    flowMode === "groupCopy" && pendingNewGroup
      ? `新群组「${pendingNewGroup.path}」`
      : (targetGroup?.full_path ?? ""),
  );
</script>

<div class="flex h-full flex-col">
  <!-- 头部：连接 + vault -->
  <div class="flex flex-wrap items-center gap-2 border-b border-slate-200 px-4 py-2.5 dark:border-slate-800">
    <Icon name="folder" size={18} class="text-indigo-500" />
    <span class="text-sm font-semibold text-slate-700 dark:text-slate-200">GitLab 仓库</span>

    <div class="mx-1 h-4 w-px bg-slate-200 dark:bg-slate-700"></div>

    {#if conns.length > 0}
      <span class="text-xs text-slate-400">连接</span>
      <select
        class="rounded-md border border-slate-200 bg-white px-2 py-1 text-xs text-slate-700 outline-none dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200"
        value={activeId ?? ""}
        onchange={(e) => switchActive((e.target as HTMLSelectElement).value)}
      >
        {#each conns as c (c.id)}
          <option value={c.id}>{c.name}{c.username ? ` (${c.username})` : ""}</option>
        {/each}
      </select>
    {/if}
    <button class="{cls.btn} px-2 py-1 text-xs" onclick={() => (showConnMgr = true)}>管理连接</button>

    <div class="ml-auto flex items-center gap-2">
      <button
        class="flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] transition {vaultStatus.unlocked
          ? 'bg-emerald-50 text-emerald-600 dark:bg-emerald-950/40 dark:text-emerald-300'
          : 'bg-amber-50 text-amber-600 dark:bg-amber-950/40 dark:text-amber-300'}"
        onclick={vaultHeaderAction}
        title={!vaultStatus.hasMaster ? "设置主密码" : vaultStatus.unlocked ? "点击锁定" : "点击解锁"}
      >
        <Icon name={!vaultStatus.hasMaster ? "key" : vaultStatus.unlocked ? "unlock" : "lock"} size={12} />
        {!vaultStatus.hasMaster ? "未设置主密码" : vaultStatus.unlocked ? "已解锁" : "已锁定"}
      </button>
    </div>
  </div>

  {#if conns.length === 0}
    <!-- 空状态 -->
    <div class="flex flex-1 flex-col items-center justify-center gap-3 text-center">
      <Icon name="folder" size={40} class="text-slate-300 dark:text-slate-600" />
      <p class="text-sm text-slate-500">还没有 GitLab 连接</p>
      <button class={cls.btnPrimary} onclick={newConn}>＋ 新建连接</button>
    </div>
  {:else}
    <!-- 主体：左群组 + 右项目 -->
    <div class="flex min-h-0 flex-1">
      <!-- 左：群组 -->
      <aside class="flex w-64 shrink-0 flex-col border-r border-slate-200 dark:border-slate-800">
        <div class="flex items-center justify-between px-3 py-2">
          <span class="text-xs font-semibold uppercase tracking-wide text-slate-400">群组</span>
          <button class="{cls.btn} px-1.5 py-0.5 text-[11px]" onclick={loadGroups} title="加载/刷新群组">
            <Icon name="refresh" size={12} />
          </button>
        </div>
        {#if groupsLoaded}
          <div class="px-3 pb-1">
            <input bind:value={groupQuery} placeholder="过滤群组…" class="{cls.field} py-1 text-xs" />
          </div>
        {/if}
        <div class="min-h-0 flex-1 overflow-y-auto px-2 pb-2">
          {#if !groupsLoaded}
            <p class="px-2 py-6 text-center text-xs text-slate-400">点右上 ⟳ 加载群组</p>
          {:else if groupTree.length === 0}
            <p class="px-2 py-6 text-center text-xs text-slate-400">无群组</p>
          {:else}
            {#each groupTree as node (node.path)}
              <GroupTreeNode
                {node}
                selectedId={currentGroup?.id ?? null}
                expanded={expandedGroups}
                expandAll={expandAllGroups}
                onselect={selectGroupNode}
                ontoggle={toggleGroupExpand}
                oncontext={onBrowseContext}
              />
            {/each}
          {/if}
        </div>
      </aside>

      <!-- 右：项目 -->
      <section class="flex min-w-0 flex-1 flex-col">
        <!-- 搜索 + 归档 + 全选 -->
        <div class="flex items-center gap-2 border-b border-slate-200 px-3 py-2 dark:border-slate-800">
          <div class="relative flex-1">
            <span class="pointer-events-none absolute left-2 top-1.5 text-slate-400"><Icon name="search" size={13} /></span>
            <input
              bind:value={projectQuery}
              onkeydown={(e) => e.key === "Enter" && doSearch()}
              placeholder="跨群组搜索项目（回车）…"
              class="w-full rounded-md border border-slate-200 bg-white py-1 pl-7 pr-2 text-xs outline-none transition focus:border-indigo-500 focus:ring-2 focus:ring-indigo-500/30 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-100"
            />
          </div>
          <label class="flex shrink-0 cursor-pointer items-center gap-1 text-xs text-slate-500 dark:text-slate-400">
            <input type="checkbox" class="accent-indigo-600" bind:checked={includeArchived} onchange={onArchivedToggle} />
            含归档
          </label>
        </div>

        <!-- 项目列表 -->
        <div class="min-h-0 flex-1 overflow-y-auto p-2">
          {#if loading}
            <p class="px-3 py-8 text-center text-sm text-slate-400">加载中…</p>
          {:else if error}
            <div class="px-3 py-8 text-center">
              <p class="text-sm text-red-500">{error}</p>
              <button class="{cls.btn} mt-2 px-3 py-1 text-xs" onclick={retry}>重试</button>
            </div>
          {:else if projects.length === 0}
            <p class="px-3 py-8 text-center text-sm text-slate-400">
              {mode === "search" ? "无搜索结果" : currentGroup ? "该群组下无项目" : "从左侧选择群组，或上方搜索项目"}
            </p>
          {:else}
            <div class="mb-1.5 flex items-center gap-2 px-1 text-xs text-slate-400">
              <span>
                {mode === "search" ? "搜索结果" : currentGroup?.full_path}
                · {projects.length} 个
              </span>
              <button class="ml-auto hover:text-indigo-500" onclick={selectAll}>全选</button>
              <button class="hover:text-indigo-500" onclick={clearSel}>取消全选</button>
            </div>
            {#each projects as p (p.id)}
              <label
                class="flex cursor-pointer items-center gap-2 rounded-lg px-2 py-1.5 hover:bg-slate-50 dark:hover:bg-slate-800/50"
              >
                <input
                  type="checkbox"
                  class="accent-indigo-600"
                  checked={selected.has(p.id)}
                  onchange={() => toggleSelect(p.id)}
                />
                <div class="min-w-0 flex-1">
                  <div class="flex items-center gap-1.5">
                    <span class="truncate text-sm text-slate-700 dark:text-slate-200">{p.path}</span>
                    {#if p.archived}<span class="rounded bg-slate-100 px-1 text-[10px] text-slate-400 dark:bg-slate-800">归档</span>{/if}
                    <span class="rounded bg-slate-100 px-1 text-[10px] text-slate-400 dark:bg-slate-800">{p.visibility}</span>
                  </div>
                  {#if mode === "search"}
                    <div class="truncate font-mono text-[11px] text-slate-400">{p.path_with_namespace}</div>
                  {:else if p.description}
                    <div class="truncate text-[11px] text-slate-400">{p.description}</div>
                  {/if}
                </div>
              </label>
            {/each}
          {/if}
        </div>

        <!-- 动作条 -->
        <div class="flex items-center gap-2 border-t border-slate-200 px-3 py-2 dark:border-slate-800">
          <span class="text-xs text-slate-500">已选 <strong class="text-slate-700 dark:text-slate-200">{selected.size}</strong> 个</span>
          <button class="{cls.btnPrimary} ml-auto px-3 py-1.5 text-xs" disabled={selected.size === 0} onclick={openTargetPicker}>
            复制到目标群组…
          </button>
        </div>
      </section>
    </div>
  {/if}
</div>

<!-- 连接表单 -->
{#if showConnForm}
  <ConnForm conn={editingConn} onsave={saveConn} oncancel={() => (showConnForm = false)} />
{/if}

<!-- 连接管理 -->
{#if showConnMgr}
  <div class="fixed inset-0 z-40 flex items-center justify-center bg-black/40 p-4" role="presentation" onclick={() => (showConnMgr = false)}>
    <!-- svelte-ignore a11y_click_events_have_key_events a11y_no_static_element_interactions -->
    <div class="flex max-h-[85vh] w-full max-w-lg flex-col rounded-xl border border-slate-200 bg-white p-5 shadow-xl dark:border-slate-700 dark:bg-slate-900" onclick={(e) => e.stopPropagation()}>
      <div class="mb-3 flex items-center justify-between">
        <h2 class="text-base font-semibold text-slate-800 dark:text-slate-100">GitLab 连接</h2>
        <button class={cls.btnPrimary} onclick={newConn}>＋ 新建</button>
      </div>
      <div class="min-h-0 flex-1 space-y-1 overflow-y-auto">
        {#each conns as c (c.id)}
          <div class="flex items-center gap-2 rounded-lg border border-slate-200 px-3 py-2 dark:border-slate-700">
            <div class="min-w-0 flex-1">
              <div class="flex items-center gap-1.5">
                <span class="truncate text-sm text-slate-700 dark:text-slate-200">{c.name}</span>
                {#if c.id === activeId}<span class="rounded bg-indigo-50 px-1 text-[10px] text-indigo-600 dark:bg-indigo-950/40 dark:text-indigo-300">当前</span>{/if}
                {#if c.hasToken}<Icon name="lock" size={11} class="text-slate-400" />{/if}
              </div>
              <div class="truncate font-mono text-[11px] text-slate-400">{c.baseUrl}{c.username ? ` · ${c.username}` : ""}</div>
            </div>
            {#if c.id !== activeId}
              <button class="{cls.btn} px-2 py-1 text-xs" onclick={() => switchActive(c.id)}>设为当前</button>
            {/if}
            <button class="rounded p-1 text-slate-400 hover:text-indigo-500" title="编辑" onclick={() => editConn(c)}><Icon name="pencil" size={14} /></button>
            <button class="rounded p-1 text-slate-400 hover:text-red-500" title="删除" onclick={() => delConn(c)}><Icon name="trash" size={14} /></button>
          </div>
        {/each}
      </div>
      <div class="mt-4 flex justify-end">
        <button class={cls.btn} onclick={() => (showConnMgr = false)}>完成</button>
      </div>
    </div>
  </div>
{/if}

<!-- 主密码 -->
{#if vaultMode}
  <VaultModal mode={vaultMode} onclose={() => { vaultMode = null; pending = null; }} onsuccess={onVaultSuccess} />
{/if}

<!-- 目标群组选择 -->
{#if showTarget}
  <div class="fixed inset-0 z-40 flex items-center justify-center bg-black/40 p-4" role="presentation" onclick={() => (showTarget = false)}>
    <!-- svelte-ignore a11y_click_events_have_key_events a11y_no_static_element_interactions -->
    <div class="flex max-h-[85vh] w-full max-w-lg flex-col rounded-xl border border-slate-200 bg-white p-5 shadow-xl dark:border-slate-700 dark:bg-slate-900" onclick={(e) => { e.stopPropagation(); menu = null; }}>
      <h2 class="mb-1 text-base font-semibold text-slate-800 dark:text-slate-100">选择目标群组</h2>
      <p class="mb-2 text-xs text-slate-400">仅列出你有建项目权限（Developer 及以上）的群组。{selectedProjects.length} 个源仓库将以同名空项目复制到此。</p>
      <div class="mb-2 flex items-center gap-2">
        <input bind:value={targetQuery} placeholder="过滤群组…" class="{cls.field} flex-1 py-1 text-xs" />
        <button class="{cls.btn} shrink-0 px-2 py-1 text-xs" onclick={openNewGroup}>＋ 新建群组</button>
      </div>
      {#if targetGroup}
        <p class="mb-2 truncate text-xs text-slate-500">已选目标：<span class="font-mono text-indigo-600 dark:text-indigo-300">{targetGroup.full_path}</span></p>
      {/if}
      <div class="min-h-0 flex-1 overflow-y-auto rounded-lg border border-slate-200 p-1 dark:border-slate-700">
        {#if targetTree.length === 0}
          <p class="px-2 py-6 text-center text-xs text-slate-400">无可选目标群组——可点「＋ 新建群组」</p>
        {:else}
          {#each targetTree as node (node.path)}
            <GroupTreeNode
              {node}
              selectedId={targetGroup?.id ?? null}
              expanded={expandedTargets}
              expandAll={expandAllTargets}
              onselect={selectTargetNode}
              ontoggle={toggleTargetExpand}
              oncontext={onTargetContext}
            />
          {/each}
        {/if}
      </div>
      <div class="mt-4 flex justify-end gap-2">
        <button class={cls.btn} onclick={() => (showTarget = false)}>取消</button>
        <button class={cls.btnPrimary} disabled={!targetGroup} onclick={runPreflight}>下一步：预检</button>
      </div>
    </div>
  </div>
{/if}

<!-- 复制群组到… -->
{#if copySource}
  <div class="fixed inset-0 z-40 flex items-center justify-center bg-black/40 p-4" role="presentation" onclick={() => (copySource = null)}>
    <!-- svelte-ignore a11y_click_events_have_key_events a11y_no_static_element_interactions -->
    <div class="flex max-h-[85vh] w-full max-w-lg flex-col rounded-xl border border-slate-200 bg-white p-5 shadow-xl dark:border-slate-700 dark:bg-slate-900" onclick={(e) => { e.stopPropagation(); menu = null; }}>
      <h2 class="mb-1 text-base font-semibold text-slate-800 dark:text-slate-100">复制群组到…</h2>
      <p class="mb-2 text-xs text-slate-400">
        将在所选位置创建与「<span class="font-mono text-slate-600 dark:text-slate-300">{copySource.full_path}</span>」同名的群组，并把其<strong>直属项目</strong>以同名空仓库复制过去（不含代码、不递归子群组）。
      </p>
      <input bind:value={targetQuery} placeholder="过滤群组…" class="{cls.field} mb-2 py-1 text-xs" />
      <div class="min-h-0 flex-1 overflow-y-auto rounded-lg border border-slate-200 p-1 dark:border-slate-700">
        <button
          class="flex w-full items-center gap-2 rounded-lg px-2 py-1.5 text-left text-sm transition {copyParentSelected && copyParentId === null
            ? 'bg-indigo-50 text-indigo-700 dark:bg-indigo-950/40 dark:text-indigo-300'
            : 'text-slate-600 hover:bg-slate-100 dark:text-slate-300 dark:hover:bg-slate-800/60'}"
          onclick={selectCopyTopLevel}
        >
          <Icon name="globe" size={14} class="shrink-0 text-slate-400" />
          顶层（无父级）
        </button>
        {#each targetTree as node (node.path)}
          <GroupTreeNode
            {node}
            selectedId={copyParentSelected && copyParentId !== null ? copyParentId : null}
            expanded={expandedTargets}
            expandAll={expandAllTargets}
            onselect={selectCopyParentNode}
            ontoggle={toggleTargetExpand}
          />
        {/each}
      </div>
      <div class="mt-4 flex justify-end gap-2">
        <button class={cls.btn} onclick={() => (copySource = null)}>取消</button>
        <button class={cls.btnPrimary} disabled={!copyParentSelected} onclick={runGroupCopyPreflight}>下一步：预检</button>
      </div>
    </div>
  </div>
{/if}

<!-- 新建群组 -->
{#if showGroupForm}
  <GroupForm
    parents={groupFormParents}
    initialParentId={groupFormParent}
    onsubmit={doCreateGroup}
    oncancel={() => (showGroupForm = false)}
  />
{/if}

{#if menu}
  <ContextMenu x={menu.x} y={menu.y} items={menu.items} onclose={() => (menu = null)} />
{/if}

<!-- 预检确认 -->
{#if preflight}
  <div class="fixed inset-0 z-40 flex items-center justify-center bg-black/40 p-4" role="presentation" onclick={() => (preflight = null)}>
    <!-- svelte-ignore a11y_click_events_have_key_events a11y_no_static_element_interactions -->
    <div class="flex max-h-[85vh] w-full max-w-lg flex-col rounded-xl border border-slate-200 bg-white p-5 shadow-xl dark:border-slate-700 dark:bg-slate-900" onclick={(e) => e.stopPropagation()}>
      <h2 class="mb-1 text-base font-semibold text-slate-800 dark:text-slate-100">预检确认</h2>
      <p class="mb-2 text-xs text-slate-400">将在 <span class="font-mono text-slate-600 dark:text-slate-300">{preflightTargetLabel}</span> 下创建同名项目。已存在的同名项目将跳过。{#if flowMode === "groupCopy"}（确认后才会真正创建该群组）{/if}</p>
      <div class="min-h-0 flex-1 space-y-3 overflow-y-auto">
        <div>
          <div class="mb-1 text-xs font-medium text-emerald-600">将创建 {preflight.willCreate.length} 个</div>
          {#if preflight.willCreate.length === 0}
            <p class="px-1 text-xs text-slate-400">无</p>
          {:else}
            <div class="space-y-0.5">
              {#each preflight.willCreate as p}<div class="rounded bg-emerald-50 px-2 py-1 font-mono text-xs text-emerald-700 dark:bg-emerald-950/30 dark:text-emerald-300">{p}</div>{/each}
            </div>
          {/if}
        </div>
        {#if preflight.willSkip.length > 0}
          <div>
            <div class="mb-1 text-xs font-medium text-amber-600">将跳过（同名已存在）{preflight.willSkip.length} 个</div>
            <div class="space-y-0.5">
              {#each preflight.willSkip as p}<div class="rounded bg-amber-50 px-2 py-1 font-mono text-xs text-amber-700 dark:bg-amber-950/30 dark:text-amber-300">{p}</div>{/each}
            </div>
          </div>
        {/if}
      </div>
      <label class="mt-3 flex cursor-pointer items-center gap-2 text-xs text-slate-600 dark:text-slate-300">
        <input type="checkbox" class="accent-indigo-600" bind:checked={initReadme} />
        使用自述文件初始化仓库（建带 README 的初始提交；不勾则为完全空仓库）
      </label>
      <div class="mt-3 flex justify-end gap-2">
        <button class={cls.btn} onclick={() => (preflight = null)}>取消</button>
        <button class={cls.btnPrimary} disabled={flowMode === "projects" && preflight.willCreate.length === 0} onclick={confirmCreate}>{flowMode === "groupCopy" ? `建群组并创建 ${preflight.willCreate.length} 个` : `确认创建 ${preflight.willCreate.length} 个`}</button>
      </div>
    </div>
  </div>
{/if}

<!-- 执行 + 结果 -->
{#if creating || results !== null}
  <div class="fixed inset-0 z-40 flex items-center justify-center bg-black/40 p-4" role="presentation">
    <div class="flex max-h-[85vh] w-full max-w-lg flex-col rounded-xl border border-slate-200 bg-white p-5 shadow-xl dark:border-slate-700 dark:bg-slate-900">
      <div class="mb-2 flex items-center justify-between">
        <h2 class="text-base font-semibold text-slate-800 dark:text-slate-100">{creating ? "创建中…" : "结果汇总"}</h2>
        {#if !creating}
          <div class="flex gap-2 text-xs">
            <span class="text-emerald-600">成功 {resultStat.ok}</span>
            <span class="text-amber-600">跳过 {resultStat.skip}</span>
            <span class="text-red-500">失败 {resultStat.fail}</span>
          </div>
        {/if}
      </div>
      {#if creating && progress}
        <p class="mb-2 text-xs text-slate-400">{progress.index} / {progress.total}</p>
      {/if}
      <div class="min-h-0 flex-1 space-y-0.5 overflow-y-auto">
        {#each results ?? [] as r}
          <div class="flex items-center gap-2 rounded px-2 py-1 text-xs {r.status === 'success'
            ? 'bg-emerald-50 dark:bg-emerald-950/20'
            : r.status === 'skip'
              ? 'bg-amber-50 dark:bg-amber-950/20'
              : 'bg-red-50 dark:bg-red-950/20'}">
            <Icon name={r.status === "success" ? "check" : r.status === "skip" ? "chevron-left" : "trash"} size={12} class={r.status === "success" ? "text-emerald-500" : r.status === "skip" ? "text-amber-500" : "text-red-500"} />
            <span class="truncate font-mono text-slate-700 dark:text-slate-200">{r.path}</span>
            {#if r.reason}<span class="ml-auto truncate text-[11px] text-slate-400" title={r.reason}>{r.reason}</span>{/if}
          </div>
        {/each}
      </div>
      <div class="mt-4 flex justify-end">
        <button class={cls.btnPrimary} disabled={creating} onclick={closeResults}>完成</button>
      </div>
    </div>
  </div>
{/if}

{#if toast}
  <div class="fixed bottom-4 left-1/2 z-50 -translate-x-1/2 rounded-lg bg-slate-800 px-4 py-2 text-sm text-white shadow-lg dark:bg-slate-700">{toast}</div>
{/if}
