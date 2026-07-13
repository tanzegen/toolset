<script lang="ts">
  import { onMount } from "svelte";
  import { Channel } from "@tauri-apps/api/core";
  import { cls } from "../ui";
  import Icon from "../components/Icon.svelte";
  import VaultModal from "../components/vault/VaultModal.svelte";
  import ConnForm from "../components/binlog/ConnForm.svelte";
  import { vault, type VaultStatus } from "../vault";
  import {
    binlog,
    type BinlogConnView,
    type BinlogConnInput,
    type TableInfo,
    type CellView,
    type RowsPage,
    type PreflightReport,
    type BinlogChangeEvent,
    type DdlHit,
    type ScanFrame,
  } from "../binlog";

  // —— 连接 + vault ——
  let conns = $state<BinlogConnView[]>([]);
  let activeId = $state<string | null>(null);
  let vaultStatus = $state<VaultStatus>({ hasMaster: false, unlocked: false });
  const active = $derived(conns.find((c) => c.id === activeId) ?? null);

  // —— 弹窗 ——
  let showConnForm = $state(false);
  let editingConn = $state<BinlogConnView | null>(null);
  let showConnMgr = $state(false);
  let vaultMode = $state<null | "set" | "unlock" | "reset">(null);
  let pending: (() => void) | null = null;
  let toast = $state("");
  let cellModal = $state<{ col: string; cell: CellView } | null>(null);

  // —— 库表浏览 ——
  let dbs = $state<string[]>([]);
  let dbsLoaded = $state(false);
  let db = $state<string | null>(null);
  let tables = $state<TableInfo[]>([]);
  let tableQuery = $state("");
  let table = $state<TableInfo | null>(null);
  const filteredTables = $derived(
    tableQuery.trim()
      ? tables.filter((t) => t.name.toLowerCase().includes(tableQuery.trim().toLowerCase()))
      : tables,
  );

  // —— 行浏览 / SQL 检索 ——
  const PAGE_SIZE = 50;
  let page = $state(0);
  let rowsPage = $state<RowsPage | null>(null);
  let sqlActive = $state(false); // 当前结果来自 SQL 检索
  let sql = $state("");
  let loading = $state(false);
  let error = $state("");

  // 锚点列在当前结果列中的下标（全部命中才能从行发起追踪）
  const anchorIdxInView = $derived.by(() => {
    const a = table?.anchor;
    if (!a || !rowsPage) return null;
    const idx = a.columns.map((c) => rowsPage!.columns.indexOf(c));
    return idx.every((i) => i >= 0) ? idx : null;
  });

  // —— 列宽：固定布局 + 可拖拽调整。列集变化时重置，翻页不重置。 ——
  const DEFAULT_COL_W = 160;
  const ACTION_COL_W = 56;
  let colWidths = $state<number[]>([]);
  let colSig = "";
  $effect(() => {
    const sig = rowsPage ? rowsPage.columns.join("") : "";
    if (sig !== colSig) {
      colSig = sig;
      colWidths = rowsPage ? rowsPage.columns.map(() => DEFAULT_COL_W) : [];
    }
  });
  const tableWidth = $derived(
    colWidths.reduce((a, b) => a + b, 0) + (anchorIdxInView ? ACTION_COL_W : 0),
  );
  let resizing: { i: number; startX: number; startW: number } | null = null;
  function startResize(i: number, e: MouseEvent) {
    e.preventDefault();
    resizing = { i, startX: e.clientX, startW: colWidths[i] };
    const move = (ev: MouseEvent) => {
      if (!resizing) return;
      colWidths[resizing.i] = Math.max(60, resizing.startW + (ev.clientX - resizing.startX));
    };
    const up = () => {
      resizing = null;
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
    };
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
  }
  function headerTitle(name: string, comment: string): string {
    return comment ? `${name} · ${comment}` : name;
  }

  // —— 预检 ——
  let pf = $state<PreflightReport | null>(null);
  let pfErr = $state("");

  // —— 追踪面板 ——
  let showTrack = $state(false);
  let anchorText = $state(""); // 一行一组锚点值；复合锚点按列序逗号分隔
  let fromInput = $state("");
  let toInput = $state("");

  // —— 扫描 / 时间线 ——
  let showTimeline = $state(false);
  let scanning = $state(false);
  let scanId = $state<string | null>(null);
  let scanCols = $state<string[]>([]);
  let scanComments = $state<string[]>([]);
  let scanNarrowed = $state(false);
  let events = $state<BinlogChangeEvent[]>([]);
  // 批量追踪：本次扫描的锚点组（下拉切换展示）与各组命中数
  let scanAnchors = $state<string[][]>([]);
  let selectedAnchor = $state(0);
  let anchorCounts = $state<number[]>([]);
  let progress = $state<{ file: string; bytesDone: number; bytesTotal: number } | null>(null);
  let doneInfo = $state<{ events: number; stmtSkipped: number; ddlSeen: DdlHit[] } | null>(null);
  let scanError = $state("");
  let viewMode = $state<"diff" | "snapshot">("diff");
  let renderLimit = $state(200);
  // 列头显示切换：字段名 ⇄ 注释（浏览表格与时间线共用）
  let showComments = $state(false);
  const hasComments = $derived((rowsPage?.comments ?? []).some((c) => c));
  const scanHasComments = $derived(scanComments.some((c) => c));

  const MISSING = "(未记录)";

  function flash(m: string) {
    toast = m;
    setTimeout(() => (toast = ""), 2600);
  }

  async function refreshConns() {
    const r = await binlog.connList();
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
  // 命令抛出锁定哨兵时：刷新状态 → 弹解锁框 → 成功后重试。命中返回 true。
  async function vaultGate(msg: string, retry: () => void): Promise<boolean> {
    if (!msg.includes("__VAULT_LOCKED__")) return false;
    await refreshVault();
    ensureUnlocked(retry);
    return true;
  }

  // —— 连接管理 ——
  function newConn() {
    editingConn = null;
    showConnForm = true;
  }
  function editConn(c: BinlogConnView) {
    editingConn = c;
    showConnForm = true;
  }
  async function saveConn(input: BinlogConnInput, password?: string) {
    try {
      await binlog.connSave(input, password);
      await refreshConns();
      showConnForm = false;
      flash("已保存连接");
    } catch (e) {
      const msg = String(e);
      if (msg.includes("__VAULT_LOCKED__")) {
        showConnForm = false;
        ensureUnlocked(() => saveConn(input, password));
      } else {
        flash(msg);
      }
    }
  }
  async function delConn(c: BinlogConnView) {
    if (!confirm(`删除连接「${c.name}」？`)) return;
    await binlog.connDelete(c.id);
    await refreshConns();
    if (activeId === null) resetBrowse();
  }
  async function switchActive(id: string) {
    await binlog.connSetActive(id);
    await refreshConns();
    resetBrowse();
    showConnMgr = false;
  }
  function resetBrowse() {
    dbs = [];
    dbsLoaded = false;
    db = null;
    tables = [];
    table = null;
    rowsPage = null;
    sqlActive = false;
    pf = null;
    pfErr = "";
    error = "";
  }

  // —— 库表浏览 ——
  async function loadDatabases() {
    error = "";
    loading = true;
    try {
      dbs = await binlog.listDatabases();
      dbsLoaded = true;
      refreshPreflight();
      // 默认库自动定位
      const d = active?.defaultDb;
      if (d && dbs.includes(d) && !db) selectDb(d);
    } catch (e) {
      const msg = String(e);
      if (!(await vaultGate(msg, loadDatabases))) error = msg;
    } finally {
      loading = false;
    }
  }
  async function refreshPreflight() {
    pfErr = "";
    try {
      pf = await binlog.preflight();
    } catch (e) {
      pf = null;
      pfErr = String(e);
    }
  }
  async function selectDb(d: string) {
    db = d;
    table = null;
    rowsPage = null;
    sqlActive = false;
    error = "";
    loading = true;
    try {
      tables = await binlog.listTables(d);
    } catch (e) {
      const msg = String(e);
      if (!(await vaultGate(msg, () => selectDb(d)))) error = msg;
      tables = [];
    } finally {
      loading = false;
    }
  }
  function selectTable(t: TableInfo) {
    table = t;
    page = 0;
    sqlActive = false;
    loadRows();
  }
  async function loadRows() {
    if (!db || !table) return;
    error = "";
    loading = true;
    try {
      rowsPage = await binlog.browseRows(db, table.name, page, PAGE_SIZE);
    } catch (e) {
      const msg = String(e);
      if (!(await vaultGate(msg, loadRows))) error = msg;
    } finally {
      loading = false;
    }
  }
  function gotoPage(p: number) {
    if (p < 0) return;
    page = p;
    loadRows();
  }

  // —— SQL 检索（RQ-007）——
  async function runSql() {
    if (!db || !sql.trim()) return;
    error = "";
    loading = true;
    try {
      rowsPage = await binlog.query(db, sql);
      sqlActive = true;
    } catch (e) {
      const msg = String(e);
      if (!(await vaultGate(msg, runSql))) error = msg;
    } finally {
      loading = false;
    }
  }
  function exitSql() {
    sqlActive = false;
    if (table) loadRows();
    else rowsPage = null;
  }

  // —— 追踪发起 ——
  function toLocalInput(d: Date): string {
    const p = (n: number) => String(n).padStart(2, "0");
    return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}T${p(d.getHours())}:${p(d.getMinutes())}`;
  }
  function openTrack(values: string[]) {
    if (!table?.anchor) return;
    anchorText = values.length ? values.join(", ") : "";
    if (!fromInput) fromInput = toLocalInput(new Date(Date.now() - 24 * 3600 * 1000));
    if (!toInput) toInput = toLocalInput(new Date());
    showTrack = true;
  }
  function trackRow(row: CellView[]) {
    const idx = anchorIdxInView;
    if (!idx) return;
    openTrack(idx.map((i) => row[i]?.v ?? ""));
  }
  function trackManual() {
    if (!table?.anchor) return;
    openTrack([]);
  }
  // 批量锚点解析：一行一组，复合锚点按列序逗号拆分；字面重复静默去重；上限与后端一致
  const MAX_ANCHOR_SETS = 500;
  const anchorParse = $derived.by<{ sets: string[][]; err: string }>(() => {
    const cols = table?.anchor?.columns.length ?? 0;
    const sets: string[][] = [];
    if (!cols) return { sets, err: "" };
    const seen = new Set<string>();
    const lines = anchorText.split("\n");
    for (let n = 0; n < lines.length; n++) {
      const t = lines[n].trim();
      if (!t) continue;
      const parts = cols === 1 ? [t] : t.split(",").map((s) => s.trim());
      if (parts.length !== cols || parts.some((p) => p === "")) {
        return { sets: [], err: `第 ${n + 1} 行需要 ${cols} 个值（按 ${table!.anchor!.columns.join(", ")} 逗号分隔）` };
      }
      const key = JSON.stringify(parts);
      if (seen.has(key)) continue;
      seen.add(key);
      sets.push(parts);
    }
    if (sets.length > MAX_ANCHOR_SETS) return { sets: [], err: `最多 ${MAX_ANCHOR_SETS} 组锚点值，请分批` };
    return { sets, err: "" };
  });
  const trackReady = $derived(
    anchorParse.sets.length > 0 &&
      anchorParse.err === "" &&
      fromInput !== "" &&
      toInput !== "" &&
      new Date(fromInput).getTime() < new Date(toInput).getTime(),
  );

  // —— 扫描 ——
  async function startScan() {
    if (!db || !table || !trackReady) return;
    const fromTs = Math.floor(new Date(fromInput).getTime() / 1000);
    const toTs = Math.floor(new Date(toInput).getTime() / 1000);
    const theDb = db;
    const theTable = table.name;
    const sets = anchorParse.sets;

    events = [];
    scanAnchors = sets;
    selectedAnchor = 0; // 默认展示第一组
    anchorCounts = sets.map(() => 0);
    doneInfo = null;
    scanError = "";
    progress = null;
    renderLimit = 200;
    scanning = true;
    showTrack = false;
    showTimeline = true;

    const ch = new Channel<ScanFrame>();
    ch.onmessage = (f) => {
      if (f.type === "progress") progress = { file: f.file, bytesDone: f.bytesDone, bytesTotal: f.bytesTotal };
      else if (f.type === "event") {
        events.push(f.event);
        if (anchorCounts[f.event.anchor] !== undefined) anchorCounts[f.event.anchor]++;
      } else if (f.type === "done") {
        doneInfo = { events: f.events, stmtSkipped: f.stmtSkipped, ddlSeen: f.ddlSeen };
        scanning = false;
      } else if (f.type === "error") {
        scanError = f.message;
        scanning = false;
      }
    };
    try {
      const started = await binlog.scanStart(theDb, theTable, sets, fromTs, toTs, ch);
      scanId = started.scanId;
      scanCols = started.columns;
      scanComments = started.comments;
      scanNarrowed = started.narrowed;
    } catch (e) {
      scanning = false;
      const msg = String(e);
      if (
        !(await vaultGate(msg, () => {
          showTimeline = false;
          showTrack = true;
        }))
      ) {
        scanError = msg;
      }
    }
  }
  function cancelScan() {
    if (scanId) binlog.scanCancel(scanId);
    scanning = false;
  }
  function closeTimeline() {
    if (scanning) cancelScan();
    showTimeline = false;
  }

  // —— 时间线渲染 ——
  // 当前锚点组的事件（单组扫描即全部，行为与批量前一致）
  const groupEvents = $derived(
    scanAnchors.length > 1 ? events.filter((e) => e.anchor === selectedAnchor) : events,
  );
  const visibleEvents = $derived(groupEvents.slice(0, renderLimit));
  function changedIdx(e: BinlogChangeEvent): number[] {
    if (!e.before || !e.after) return [];
    const n = Math.max(e.before.length, e.after.length);
    const out: number[] = [];
    for (let i = 0; i < n; i++) {
      const a = e.after[i];
      const b = e.before[i];
      // after 未记录该列 = 本次未变更（MINIMAL 行像只记变更列）
      if (!a || a.v === MISSING) continue;
      // before 未记录（MINIMAL）或值不同 = 变更
      if (!b || b.v === MISSING || b.v !== a.v) out.push(i);
    }
    return out;
  }
  function colName(i: number): string {
    if (showComments && scanComments[i]) return scanComments[i];
    return scanCols[i] ?? `列#${i + 1}`;
  }
  // 快照模式：逐事件累积（MINIMAL 缺列时沿用前值）；仅在快照模式下计算。
  type SnapEntry = { e: BinlogChangeEvent; cells: CellView[] | null };
  const snapshots = $derived.by<SnapEntry[]>(() => {
    if (viewMode !== "snapshot") return [];
    let prev: CellView[] | null = null;
    return groupEvents.slice(0, renderLimit).map((e) => {
      let cells: CellView[] | null;
      if (e.kind === "delete") cells = null;
      else {
        const img = e.after ?? [];
        cells = img.map((c, i) => (c.v === MISSING && prev?.[i] ? prev[i] : c));
      }
      prev = cells;
      return { e, cells };
    });
  });

  function fmtTs(ts: number): string {
    return new Date(ts * 1000).toLocaleString();
  }
  function fmtBytes(n: number): string {
    if (n >= 1 << 30) return (n / (1 << 30)).toFixed(1) + " GiB";
    if (n >= 1 << 20) return (n / (1 << 20)).toFixed(1) + " MiB";
    if (n >= 1024) return (n / 1024).toFixed(0) + " KiB";
    return n + " B";
  }
  const kindStyle: Record<string, string> = {
    insert: "bg-emerald-50 text-emerald-600 dark:bg-emerald-950/40 dark:text-emerald-300",
    update: "bg-amber-50 text-amber-600 dark:bg-amber-950/40 dark:text-amber-300",
    delete: "bg-red-50 text-red-600 dark:bg-red-950/40 dark:text-red-300",
  };
  const kindLabel: Record<string, string> = { insert: "INSERT", update: "UPDATE", delete: "DELETE" };
  const pfFail = $derived(pf ? pf.items.filter((i) => i.status === "fail") : []);
  const pfWarn = $derived(pf ? pf.items.filter((i) => i.status === "warn") : []);
</script>

<div class="flex h-full flex-col">
  <!-- 头部：连接 + vault -->
  <div class="flex flex-wrap items-center gap-2 border-b border-slate-200 px-4 py-2.5 dark:border-slate-800">
    <Icon name="database" size={18} class="text-indigo-500" />
    <span class="text-sm font-semibold text-slate-700 dark:text-slate-200">Binlog 追踪</span>

    <div class="mx-1 h-4 w-px bg-slate-200 dark:bg-slate-700"></div>

    {#if conns.length > 0}
      <span class="text-xs text-slate-400">连接</span>
      <select
        class="rounded-md border border-slate-200 bg-white px-2 py-1 text-xs text-slate-700 outline-none dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200"
        value={activeId ?? ""}
        onchange={(e) => switchActive((e.target as HTMLSelectElement).value)}
      >
        {#each conns as c (c.id)}
          <option value={c.id}>{c.name} ({c.username}@{c.host})</option>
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
      <Icon name="database" size={40} class="text-slate-300 dark:text-slate-600" />
      <p class="text-sm text-slate-500">还没有 MySQL 连接</p>
      <button class={cls.btnPrimary} onclick={newConn}>＋ 新建连接</button>
    </div>
  {:else}
    <div class="flex min-h-0 flex-1">
      <!-- 左：库 → 表 -->
      <aside class="flex w-64 shrink-0 flex-col border-r border-slate-200 dark:border-slate-800">
        <div class="flex items-center justify-between px-3 py-2">
          <span class="text-xs font-semibold uppercase tracking-wide text-slate-400">数据库</span>
          <button class="{cls.btn} px-1.5 py-0.5 text-[11px]" onclick={loadDatabases} title="加载/刷新数据库">
            <Icon name="refresh" size={12} />
          </button>
        </div>
        {#if dbsLoaded}
          <div class="px-3 pb-2">
            <select
              class="w-full rounded-md border border-slate-200 bg-white px-2 py-1 text-xs text-slate-700 outline-none dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200"
              value={db ?? ""}
              onchange={(e) => selectDb((e.target as HTMLSelectElement).value)}
            >
              <option value="" disabled>选择数据库…</option>
              {#each dbs as d (d)}
                <option value={d}>{d}</option>
              {/each}
            </select>
          </div>
        {/if}
        {#if db}
          <div class="px-3 pb-1">
            <input bind:value={tableQuery} placeholder="过滤表…" class="{cls.field} py-1 text-xs" />
          </div>
        {/if}
        <div class="min-h-0 flex-1 overflow-y-auto px-2 pb-2">
          {#if !dbsLoaded}
            <p class="px-2 py-6 text-center text-xs text-slate-400">点右上 ⟳ 连接并加载数据库</p>
          {:else if !db}
            <p class="px-2 py-6 text-center text-xs text-slate-400">选择一个数据库</p>
          {:else if filteredTables.length === 0}
            <p class="px-2 py-6 text-center text-xs text-slate-400">无表</p>
          {:else}
            {#each filteredTables as t (t.name)}
              <button
                class="flex w-full items-center gap-1.5 rounded-lg px-2 py-1.5 text-left text-sm transition {table?.name === t.name
                  ? 'bg-indigo-50 text-indigo-700 dark:bg-indigo-950/40 dark:text-indigo-300'
                  : 'text-slate-600 hover:bg-slate-100 dark:text-slate-300 dark:hover:bg-slate-800/60'}"
                onclick={() => selectTable(t)}
                title={t.anchor
                  ? `锚点：${t.anchor.kind === "primary" ? "主键" : `唯一键 ${t.anchor.name}`}（${t.anchor.columns.join(", ")}）`
                  : "无主键/非空唯一键，不支持追踪"}
              >
                <span class="min-w-0 flex-1 truncate">{t.name}</span>
                {#if t.anchor}
                  <Icon name="key" size={11} class="shrink-0 text-slate-400" />
                {:else}
                  <span class="shrink-0 rounded bg-slate-100 px-1 text-[10px] text-slate-400 dark:bg-slate-800">无锚点</span>
                {/if}
              </button>
            {/each}
          {/if}
        </div>
        <!-- 预检状态 -->
        {#if dbsLoaded}
          <div class="border-t border-slate-200 px-3 py-2 dark:border-slate-800">
            {#if pf}
              <div class="flex items-center gap-1.5 text-[11px] {pf.ok ? 'text-emerald-600 dark:text-emerald-400' : 'text-red-500'}">
                <Icon name={pf.ok ? "check" : "asterisk"} size={11} />
                {pf.ok ? "预检通过，可追踪" : `预检未通过（${pfFail.length} 项）`}
                <button class="ml-auto text-slate-400 hover:text-indigo-500" title="重新预检" onclick={refreshPreflight}>
                  <Icon name="refresh" size={11} />
                </button>
              </div>
            {:else if pfErr}
              <div class="text-[11px] text-red-500">预检失败：{pfErr}</div>
            {:else}
              <div class="text-[11px] text-slate-400">预检中…</div>
            {/if}
          </div>
        {/if}
      </aside>

      <!-- 右：行浏览 / SQL 检索 -->
      <section class="flex min-w-0 flex-1 flex-col">
        <div class="flex items-center gap-2 border-b border-slate-200 px-3 py-2 dark:border-slate-800">
          <div class="relative flex-1">
            <span class="pointer-events-none absolute left-2 top-1.5 text-slate-400"><Icon name="search" size={13} /></span>
            <input
              bind:value={sql}
              onkeydown={(e) => e.key === "Enter" && runSql()}
              placeholder={db ? `SELECT 检索 ${db} 中的数据行（回车执行，仅只读）…` : "先选择数据库"}
              disabled={!db}
              class="w-full rounded-md border border-slate-200 bg-white py-1 pl-7 pr-2 font-mono text-xs outline-none transition focus:border-indigo-500 focus:ring-2 focus:ring-indigo-500/30 disabled:opacity-50 dark:border-slate-700 dark:bg-slate-800 dark:text-slate-100"
            />
          </div>
          {#if sqlActive}
            <button class="{cls.btn} shrink-0 px-2 py-1 text-xs" onclick={exitSql}>返回浏览</button>
          {/if}
          {#if hasComments}
            <button
              class="{cls.btn} shrink-0 px-2 py-1 text-xs"
              title="切换列头显示为{showComments ? '字段名' : '注释'}"
              onclick={() => (showComments = !showComments)}
            >{showComments ? "字段名" : "注释"}</button>
          {/if}
          <button
            class="{cls.btnPrimary} shrink-0 px-2 py-1 text-xs"
            disabled={!table?.anchor}
            title={table ? (table.anchor ? "手动输入锚点值发起追踪（支持批量，一行一组；可溯源已删除的行）" : "该表无锚点，不支持追踪") : "先选择表"}
            onclick={trackManual}
          >
            手动锚点追踪
          </button>
        </div>

        <div class="min-h-0 flex-1 overflow-auto p-2">
          {#if loading}
            <p class="px-3 py-8 text-center text-sm text-slate-400">加载中…</p>
          {:else if error}
            <div class="px-3 py-8 text-center">
              <p class="break-all text-sm text-red-500">{error}</p>
              <button class="{cls.btn} mt-2 px-3 py-1 text-xs" onclick={() => (sqlActive ? runSql() : loadRows())}>重试</button>
            </div>
          {:else if !rowsPage}
            <p class="px-3 py-8 text-center text-sm text-slate-400">
              {db ? "从左侧选择表浏览数据，或用上方 SELECT 检索定位行" : "先加载并选择数据库"}
            </p>
          {:else if rowsPage.rows.length === 0}
            <p class="px-3 py-8 text-center text-sm text-slate-400">无数据</p>
          {:else}
            {#if rowsPage.capped}
              <p class="mb-1 px-1 text-[11px] text-amber-600 dark:text-amber-400">结果已达 500 行上限，仅展示前 500 行——请收窄条件。</p>
            {/if}
            {#if sqlActive && table?.anchor && !anchorIdxInView}
              <p class="mb-1 px-1 text-[11px] text-slate-400">检索结果未包含全部锚点列（{table.anchor.columns.join(", ")}），无法从行发起追踪。</p>
            {/if}
            <table class="table-fixed border-collapse text-xs" style="width: {tableWidth}px">
              <colgroup>
                {#each colWidths as w, ci (ci)}
                  <col style="width: {w}px" />
                {/each}
                {#if anchorIdxInView}
                  <col style="width: {ACTION_COL_W}px" />
                {/if}
              </colgroup>
              <thead>
                <tr class="border-b border-slate-200 text-left text-slate-400 dark:border-slate-700">
                  {#each rowsPage.columns as c, ci (c)}
                    <th
                      class="relative px-2 py-1.5 font-medium {table?.anchor?.columns.includes(c) ? 'text-indigo-500' : ''}"
                      title={headerTitle(c, rowsPage.comments[ci] ?? "")}
                    >
                      <span class="block truncate">{showComments && rowsPage.comments[ci] ? rowsPage.comments[ci] : c}</span>
                      <!-- svelte-ignore a11y_no_static_element_interactions -->
                      <span
                        class="absolute -right-1 top-0 z-20 h-full w-2 cursor-col-resize select-none hover:bg-indigo-400/40"
                        onmousedown={(e) => startResize(ci, e)}
                      ></span>
                    </th>
                  {/each}
                  {#if anchorIdxInView}
                    <!-- 动作列固定在最右：横向滚动时「追踪」始终可点 -->
                    <th class="sticky right-0 z-10 bg-white px-2 py-1.5 dark:bg-slate-900"></th>
                  {/if}
                </tr>
              </thead>
              <tbody>
                {#each rowsPage.rows as row, ri (ri)}
                  <tr class="group border-b border-slate-100 hover:bg-slate-50 dark:border-slate-800/60 dark:hover:bg-slate-800/40">
                    {#each row as cell, ci (ci)}
                      <td class="overflow-hidden px-2 py-1">
                        <button
                          class="block w-full truncate text-left font-mono text-slate-700 hover:text-indigo-500 dark:text-slate-300"
                          title="查看完整值"
                          onclick={() => (cellModal = { col: rowsPage!.columns[ci] ?? "", cell })}
                        >{cell.v}{cell.t ? "…" : ""}</button>
                      </td>
                    {/each}
                    {#if anchorIdxInView}
                      <td class="sticky right-0 z-10 bg-white px-2 py-1 text-right group-hover:bg-slate-50 dark:bg-slate-900 dark:group-hover:bg-slate-800">
                        <button
                          class="rounded bg-indigo-50 px-1.5 py-0.5 text-[10px] text-indigo-600 hover:bg-indigo-100 dark:bg-indigo-950/40 dark:text-indigo-300 dark:hover:bg-indigo-950/70"
                          title="追踪该行的变更历史"
                          onclick={() => trackRow(row)}
                        >追踪</button>
                      </td>
                    {/if}
                  </tr>
                {/each}
              </tbody>
            </table>
            {#if !sqlActive}
              <div class="flex items-center justify-end gap-2 px-2 py-2 text-xs text-slate-400">
                <button class="{cls.btn} px-2 py-0.5 text-xs" disabled={page === 0} onclick={() => gotoPage(page - 1)}>上一页</button>
                <span>第 {page + 1} 页</span>
                <button class="{cls.btn} px-2 py-0.5 text-xs" disabled={!rowsPage.hasMore} onclick={() => gotoPage(page + 1)}>下一页</button>
              </div>
            {/if}
          {/if}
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
        <h2 class="text-base font-semibold text-slate-800 dark:text-slate-100">MySQL 连接</h2>
        <button class={cls.btnPrimary} onclick={newConn}>＋ 新建</button>
      </div>
      <div class="min-h-0 flex-1 space-y-1 overflow-y-auto">
        {#each conns as c (c.id)}
          <div class="flex items-center gap-2 rounded-lg border border-slate-200 px-3 py-2 dark:border-slate-700">
            <div class="min-w-0 flex-1">
              <div class="flex items-center gap-1.5">
                <span class="truncate text-sm text-slate-700 dark:text-slate-200">{c.name}</span>
                {#if c.id === activeId}<span class="rounded bg-indigo-50 px-1 text-[10px] text-indigo-600 dark:bg-indigo-950/40 dark:text-indigo-300">当前</span>{/if}
                {#if c.hasPassword}<Icon name="lock" size={11} class="text-slate-400" />{/if}
              </div>
              <div class="truncate font-mono text-[11px] text-slate-400">{c.username}@{c.host}:{c.port}{c.defaultDb ? ` / ${c.defaultDb}` : ""}</div>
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

<!-- 追踪面板 -->
{#if showTrack && table?.anchor}
  <div class="fixed inset-0 z-40 flex items-center justify-center bg-black/40 p-4" role="presentation" onclick={() => (showTrack = false)}>
    <!-- svelte-ignore a11y_click_events_have_key_events a11y_no_static_element_interactions -->
    <div class="flex max-h-[85vh] w-full max-w-lg flex-col rounded-xl border border-slate-200 bg-white p-5 shadow-xl dark:border-slate-700 dark:bg-slate-900" onclick={(e) => e.stopPropagation()}>
      <h2 class="mb-1 text-base font-semibold text-slate-800 dark:text-slate-100">追踪行变更</h2>
      <p class="mb-3 text-xs text-slate-400">
        <span class="font-mono">{db}.{table.name}</span>
        · 锚点：{table.anchor.kind === "primary" ? "主键" : `唯一键 ${table.anchor.name}`}
        · 已删除的行也可凭锚点值溯源
      </p>

      <div class="min-h-0 flex-1 space-y-3 overflow-y-auto">
        <div>
          <div class={cls.label}>锚点值（{table.anchor.columns.join(", ")}）· 一行一组，可批量</div>
          <textarea
            bind:value={anchorText}
            rows="4"
            placeholder={table.anchor.columns.length === 1
              ? "一行一个值，可粘贴多行批量追踪，例如：\n1001\n1002"
              : `一行一组，按 ${table.anchor.columns.join(", ")} 顺序逗号分隔，例如：\n1, a\n2, b`}
            class="{cls.field} mt-1 font-mono"
          ></textarea>
          {#if anchorParse.err}
            <p class="mt-1 text-[11px] text-red-500">{anchorParse.err}</p>
          {:else if anchorParse.sets.length > 1}
            <p class="mt-1 text-[11px] text-slate-400">将批量追踪 {anchorParse.sets.length} 组锚点，结果可按组切换查看。</p>
          {/if}
        </div>
        <div class="flex gap-2">
          <div class="flex-1">
            <div class={cls.label}>起始时间</div>
            <input type="datetime-local" bind:value={fromInput} class="{cls.field} mt-1" />
          </div>
          <div class="flex-1">
            <div class={cls.label}>结束时间</div>
            <input type="datetime-local" bind:value={toInput} class="{cls.field} mt-1" />
          </div>
        </div>
        {#if pf?.earliestTs}
          <p class="text-[11px] text-slate-400">binlog 最早可查：{fmtTs(pf.earliestTs)}；早于此的起点会自动收窄。</p>
        {/if}

        <!-- 预检结论 -->
        {#if pf}
          <div class="space-y-1 rounded-lg border border-slate-200 p-2 dark:border-slate-700">
            {#each pf.items as it (it.key)}
              <div class="flex items-start gap-1.5 text-[11px]">
                <span class="mt-0.5 inline-block h-2 w-2 shrink-0 rounded-full {it.status === 'pass' ? 'bg-emerald-500' : it.status === 'warn' ? 'bg-amber-500' : 'bg-red-500'}"></span>
                <span class="text-slate-600 dark:text-slate-300">{it.title}</span>
                {#if it.detail}<span class="text-slate-400">{it.detail}</span>{/if}
              </div>
            {/each}
          </div>
        {:else if pfErr}
          <p class="text-[11px] text-red-500">预检失败：{pfErr}</p>
        {/if}
        <p class="text-[11px] text-slate-400">
          提示：binlog 事件不含列名，按当前表结构对位；若时间范围内表结构变更过（加/删列），历史事件的字段名可能偏移，结果中会标注。
        </p>
      </div>

      <div class="mt-4 flex justify-end gap-2">
        <button class={cls.btn} onclick={() => (showTrack = false)}>取消</button>
        <button
          class={cls.btnPrimary}
          disabled={!trackReady || (pf !== null && !pf.ok)}
          title={pf && !pf.ok ? "预检未通过，无法追踪" : ""}
          onclick={startScan}
        >开始扫描</button>
      </div>
    </div>
  </div>
{/if}

<!-- 时间线 -->
{#if showTimeline}
  <div class="fixed inset-0 z-40 flex items-center justify-center bg-black/40 p-4" role="presentation">
    <div class="flex h-[90vh] w-full max-w-4xl flex-col rounded-xl border border-slate-200 bg-white p-5 shadow-xl dark:border-slate-700 dark:bg-slate-900">
      <div class="mb-2 flex items-center gap-2">
        <h2 class="text-base font-semibold text-slate-800 dark:text-slate-100">变更时间线</h2>
        <span class="truncate font-mono text-xs text-slate-400">{db}.{table?.name}</span>
        {#if scanAnchors.length > 1}
          <select
            class="max-w-56 rounded-md border border-slate-200 bg-white px-2 py-1 font-mono text-xs text-slate-700 outline-none dark:border-slate-700 dark:bg-slate-800 dark:text-slate-200"
            bind:value={selectedAnchor}
            onchange={() => (renderLimit = 200)}
            title="切换展示的锚点（{table?.anchor?.columns.join(', ')}）"
          >
            {#each scanAnchors as s, i (i)}
              <option value={i}>{s.join(", ")}（{anchorCounts[i] ?? 0} 条）</option>
            {/each}
          </select>
        {/if}
        <div class="ml-auto flex items-center gap-1 rounded-lg border border-slate-200 p-0.5 text-xs dark:border-slate-700">
          <button
            class="rounded-md px-2 py-0.5 {viewMode === 'diff' ? 'bg-indigo-600 text-white' : 'text-slate-500 hover:text-indigo-500'}"
            onclick={() => (viewMode = "diff")}
            title="每条只展示本次事件变更的字段"
          >增量</button>
          <button
            class="rounded-md px-2 py-0.5 {viewMode === 'snapshot' ? 'bg-indigo-600 text-white' : 'text-slate-500 hover:text-indigo-500'}"
            onclick={() => (viewMode = "snapshot")}
            title="每条展示该时刻的完整行状态"
          >快照</button>
        </div>
        {#if scanHasComments}
          <button
            class="{cls.btn} px-2 py-1 text-xs"
            title="切换字段显示为{showComments ? '字段名' : '注释'}"
            onclick={() => (showComments = !showComments)}
          >{showComments ? "字段名" : "注释"}</button>
        {/if}
        <button class="{cls.btn} px-2 py-1 text-xs" onclick={closeTimeline}>关闭</button>
      </div>

      <!-- 进度 / 状态条 -->
      {#if scanning}
        <div class="mb-2">
          <div class="mb-1 flex items-center justify-between text-[11px] text-slate-400">
            <span class="font-mono">{progress ? `${progress.file} · ${fmtBytes(progress.bytesDone)} / ${fmtBytes(progress.bytesTotal)}` : "正在启动扫描…"}</span>
            <button class="{cls.btn} px-2 py-0.5 text-[11px]" onclick={cancelScan}>取消</button>
          </div>
          <div class="h-1.5 overflow-hidden rounded bg-slate-100 dark:bg-slate-800">
            <div
              class="h-full rounded bg-indigo-500 transition-all"
              style="width: {progress && progress.bytesTotal > 0 ? Math.min(100, (progress.bytesDone / progress.bytesTotal) * 100) : 2}%"
            ></div>
          </div>
        </div>
      {/if}
      {#if scanError}
        <div class="mb-2 rounded-lg bg-red-50 px-3 py-2 text-xs text-red-600 dark:bg-red-950/40 dark:text-red-300">
          {scanError}
          <button class="{cls.btn} ml-2 px-2 py-0.5 text-[11px]" onclick={() => { showTimeline = false; showTrack = true; }}>返回重扫</button>
        </div>
      {/if}
      {#if scanNarrowed}
        <p class="mb-1 text-[11px] text-amber-600 dark:text-amber-400">起始时间早于 binlog 保留起点，已自动收窄为实际可查范围。</p>
      {/if}
      {#if doneInfo}
        <div class="mb-2 flex flex-wrap items-center gap-2 text-[11px] text-slate-400">
          <span>扫描完成：命中 <strong class="text-slate-600 dark:text-slate-300">{doneInfo.events}</strong> 条变更</span>
          {#if doneInfo.stmtSkipped > 0}
            <span class="text-amber-600 dark:text-amber-400">范围内有 {doneInfo.stmtSkipped} 条语句型 DML（STATEMENT/MIXED 产物）未解析，历史可能不完整</span>
          {/if}
          {#if scanning === false && doneInfo.ddlSeen.length > 0}
            <span class="text-amber-600 dark:text-amber-400" title={doneInfo.ddlSeen.map((d) => `${fmtTs(d.ts)}  ${d.query}`).join("\n")}>
              检测到该表 {doneInfo.ddlSeen.length} 次结构变更（悬停查看），此前事件列对位可能偏移
            </span>
          {/if}
        </div>
      {/if}

      <!-- 事件列表 -->
      <div class="min-h-0 flex-1 space-y-2 overflow-y-auto pr-1">
        {#if groupEvents.length === 0}
          <p class="px-3 py-10 text-center text-sm text-slate-400">
            {scanning
              ? "扫描中，暂无命中…"
              : scanError
                ? ""
                : events.length > 0
                  ? "该锚点在所选范围内无命中（可用上方下拉切换其他锚点）"
                  : "无变更记录：所选时间范围内该行没有 INSERT / UPDATE / DELETE 事件"}
          </p>
        {:else if viewMode === "diff"}
          {#each visibleEvents as e, i (i)}
            <div class="rounded-lg border border-slate-200 p-2.5 dark:border-slate-700">
              <div class="mb-1.5 flex flex-wrap items-center gap-2 text-[11px]">
                <span class="rounded px-1.5 py-0.5 font-semibold {kindStyle[e.kind]}">{kindLabel[e.kind]}</span>
                <span class="text-slate-500 dark:text-slate-400">{fmtTs(e.ts)}</span>
                <span class="font-mono text-slate-400">{e.file}:{e.pos}</span>
                {#if e.drift}
                  <span class="rounded bg-amber-50 px-1 text-[10px] text-amber-600 dark:bg-amber-950/40 dark:text-amber-300" title="事件列数与当前表结构不一致，字段名可能偏移">结构漂移</span>
                {/if}
              </div>
              {#if e.kind === "update"}
                {@const idx = changedIdx(e)}
                {#if idx.length === 0}
                  <p class="text-[11px] text-slate-400">无字段变化</p>
                {:else}
                  <div class="space-y-0.5">
                    {#each idx as i2 (i2)}
                      <div class="flex items-baseline gap-1.5 text-xs">
                        <span class="shrink-0 font-medium text-slate-500 dark:text-slate-400">{colName(i2)}</span>
                        <span class="break-all font-mono text-red-400 line-through">{e.before?.[i2]?.v}</span>
                        <span class="shrink-0 text-slate-300">→</span>
                        <span class="break-all font-mono text-emerald-600 dark:text-emerald-400">{e.after?.[i2]?.v}</span>
                      </div>
                    {/each}
                  </div>
                {/if}
              {:else}
                {@const cells = e.kind === "insert" ? e.after : e.before}
                {#if e.kind === "delete"}<p class="mb-1 text-[11px] text-red-400">删除前的值：</p>{/if}
                <div class="grid grid-cols-2 gap-x-4 gap-y-0.5 md:grid-cols-3">
                  {#each cells ?? [] as c, i2 (i2)}
                    <div class="flex items-baseline gap-1.5 text-xs">
                      <span class="shrink-0 font-medium text-slate-500 dark:text-slate-400">{colName(i2)}</span>
                      <span class="break-all font-mono text-slate-700 dark:text-slate-300">{c.v}{c.t ? "…" : ""}</span>
                    </div>
                  {/each}
                </div>
              {/if}
            </div>
          {/each}
        {:else}
          {#each snapshots as s, i (i)}
            <div class="rounded-lg border border-slate-200 p-2.5 dark:border-slate-700">
              <div class="mb-1.5 flex flex-wrap items-center gap-2 text-[11px]">
                <span class="rounded px-1.5 py-0.5 font-semibold {kindStyle[s.e.kind]}">{kindLabel[s.e.kind]}</span>
                <span class="text-slate-500 dark:text-slate-400">{fmtTs(s.e.ts)}</span>
                <span class="font-mono text-slate-400">{s.e.file}:{s.e.pos}</span>
                {#if s.e.drift}
                  <span class="rounded bg-amber-50 px-1 text-[10px] text-amber-600 dark:bg-amber-950/40 dark:text-amber-300">结构漂移</span>
                {/if}
              </div>
              {#if s.cells === null}
                <p class="text-xs text-red-400">该行已被删除</p>
              {:else}
                <div class="grid grid-cols-2 gap-x-4 gap-y-0.5 md:grid-cols-3">
                  <!-- 只展示已追踪到的字段：某字段首次在事件中出现后才加入（避免 MINIMAL 下大量「(未记录)」刷屏） -->
                  {#each s.cells as c, i2 (i2)}
                    {#if c.v !== MISSING}
                      <div class="flex items-baseline gap-1.5 text-xs">
                        <span class="shrink-0 font-medium text-slate-500 dark:text-slate-400">{colName(i2)}</span>
                        <span class="break-all font-mono text-slate-700 dark:text-slate-300">{c.v}{c.t ? "…" : ""}</span>
                      </div>
                    {/if}
                  {/each}
                </div>
              {/if}
            </div>
          {/each}
        {/if}
        {#if groupEvents.length > renderLimit}
          <div class="py-2 text-center">
            <button class="{cls.btn} px-3 py-1 text-xs" onclick={() => (renderLimit += 200)}>
              加载更多（已显示 {Math.min(renderLimit, groupEvents.length)} / {groupEvents.length}）
            </button>
          </div>
        {/if}
      </div>
    </div>
  </div>
{/if}

<!-- 完整值查看 -->
{#if cellModal}
  <div class="fixed inset-0 z-50 flex items-center justify-center bg-black/40 p-4" role="presentation" onclick={() => (cellModal = null)}>
    <!-- svelte-ignore a11y_click_events_have_key_events a11y_no_static_element_interactions -->
    <div class="flex max-h-[80vh] w-full max-w-2xl flex-col rounded-xl border border-slate-200 bg-white p-5 shadow-xl dark:border-slate-700 dark:bg-slate-900" onclick={(e) => e.stopPropagation()}>
      <div class="mb-2 flex items-center justify-between">
        <h2 class="font-mono text-sm font-semibold text-slate-800 dark:text-slate-100">{cellModal.col}</h2>
        <button class={cls.btn} onclick={() => (cellModal = null)}>关闭</button>
      </div>
      {#if cellModal.cell.t}
        <p class="mb-1 text-[11px] text-amber-600 dark:text-amber-400">该值超过 64KiB，仅展示前段。</p>
      {/if}
      <pre class="min-h-0 flex-1 overflow-auto whitespace-pre-wrap break-all rounded-lg bg-slate-50 p-3 font-mono text-xs text-slate-700 dark:bg-slate-800 dark:text-slate-200">{cellModal.cell.v}</pre>
    </div>
  </div>
{/if}

<!-- Toast -->
{#if toast}
  <div class="fixed bottom-4 left-1/2 z-50 -translate-x-1/2 rounded-lg bg-slate-800 px-4 py-2 text-sm text-white shadow-lg dark:bg-slate-700">
    {toast}
  </div>
{/if}
