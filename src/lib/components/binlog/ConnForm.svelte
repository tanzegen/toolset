<script lang="ts">
  // MySQL 连接新增/编辑表单。编辑时密码留空＝保持原密码；保存时后端实连校验。
  import { cls } from "../../ui";
  import type { BinlogConnView, BinlogConnInput } from "../../binlog";

  let {
    conn,
    onsave,
    oncancel,
  }: {
    conn: BinlogConnView | null;
    onsave: (input: BinlogConnInput, password?: string) => void;
    oncancel: () => void;
  } = $props();

  let name = $state(conn?.name ?? "");
  let host = $state(conn?.host ?? "");
  let port = $state(conn?.port ?? 3306);
  let username = $state(conn?.username ?? "");
  let defaultDb = $state(conn?.defaultDb ?? "");
  let compress = $state(conn?.compress ?? false);
  let password = $state("");
  let err = $state("");

  const isEdit = $derived(conn !== null);

  function submit() {
    err = "";
    if (!name.trim()) {
      err = "请填写名称";
      return;
    }
    if (!host.trim()) {
      err = "请填写主机地址";
      return;
    }
    if (!port || port < 1 || port > 65535) {
      err = "端口需在 1-65535 之间";
      return;
    }
    if (!username.trim()) {
      err = "请填写用户名";
      return;
    }
    const input: BinlogConnInput = {
      id: conn?.id,
      name: name.trim(),
      host: host.trim(),
      port,
      username: username.trim(),
      defaultDb: defaultDb.trim() ? defaultDb.trim() : null,
      compress,
    };
    // 编辑留空 = 保持原密码；新建留空 = 无密码账号
    onsave(input, password ? password : isEdit ? undefined : "");
  }
</script>

<div class="fixed inset-0 z-50 flex items-center justify-center bg-black/40 p-4" role="presentation" onclick={oncancel}>
  <!-- svelte-ignore a11y_click_events_have_key_events a11y_no_static_element_interactions -->
  <div
    class="w-full max-w-md rounded-xl border border-slate-200 bg-white p-5 shadow-xl dark:border-slate-700 dark:bg-slate-900"
    onclick={(e) => e.stopPropagation()}
  >
    <h2 class="mb-3 text-base font-semibold text-slate-800 dark:text-slate-100">
      {isEdit ? "编辑 MySQL 连接" : "新建 MySQL 连接"}
    </h2>

    <div class="space-y-3">
      <div>
        <div class={cls.label}>名称</div>
        <input bind:value={name} placeholder="例如：测试库" class="{cls.field} mt-1" />
      </div>
      <div class="flex gap-2">
        <div class="flex-1">
          <div class={cls.label}>主机</div>
          <input bind:value={host} placeholder="127.0.0.1" class="{cls.field} mt-1 font-mono" />
        </div>
        <div class="w-24">
          <div class={cls.label}>端口</div>
          <input type="number" bind:value={port} min="1" max="65535" class="{cls.field} mt-1 font-mono" />
        </div>
      </div>
      <div class="flex gap-2">
        <div class="flex-1">
          <div class={cls.label}>用户名</div>
          <input bind:value={username} placeholder="root" class="{cls.field} mt-1 font-mono" />
        </div>
        <div class="flex-1">
          <div class={cls.label}>密码</div>
          <input
            type="password"
            bind:value={password}
            placeholder={isEdit ? "留空＝保持原密码" : "留空＝无密码"}
            class="{cls.field} mt-1 font-mono"
          />
        </div>
      </div>
      <div>
        <div class={cls.label}>默认数据库（可选）</div>
        <input bind:value={defaultDb} placeholder="连接后自动定位到该库" class="{cls.field} mt-1 font-mono" />
      </div>
      <label class="flex items-center gap-2 text-sm text-slate-600 dark:text-slate-300">
        <input type="checkbox" class="accent-indigo-600" bind:checked={compress} />
        压缩传输（远程库推荐，可加速变更扫描；本地连接无需勾选）
      </label>
      <p class="text-[11px] text-slate-400">
        保存时会实连校验（SELECT 1）。密码经主密码加密存储；变更追踪需账号具备 REPLICATION SLAVE / REPLICATION CLIENT 权限。
      </p>
    </div>

    {#if err}<p class="mt-3 text-sm text-red-600 dark:text-red-400">{err}</p>{/if}

    <div class="mt-4 flex justify-end gap-2">
      <button class={cls.btn} onclick={oncancel}>取消</button>
      <button class={cls.btnPrimary} onclick={submit}>保存</button>
    </div>
  </div>
</div>
