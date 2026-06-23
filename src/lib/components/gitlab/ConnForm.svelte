<script lang="ts">
  // GitLab 连接新增/编辑表单。新建必须填 token；编辑时 token 留空＝保持原 token。
  import { cls } from "../../ui";
  import type { GitlabConnView, GitlabConnInput } from "../../gitlab";

  let {
    conn,
    onsave,
    oncancel,
  }: {
    conn: GitlabConnView | null;
    onsave: (input: GitlabConnInput, token?: string) => void;
    oncancel: () => void;
  } = $props();

  let name = $state(conn?.name ?? "");
  let baseUrl = $state(conn?.baseUrl ?? "");
  let skipTls = $state(conn?.skipTls ?? false);
  let token = $state("");
  let err = $state("");

  const isEdit = $derived(conn !== null);

  function submit() {
    err = "";
    if (!name.trim()) {
      err = "请填写名称";
      return;
    }
    if (!baseUrl.trim()) {
      err = "请填写实例地址";
      return;
    }
    if (!isEdit && !token.trim()) {
      err = "新建连接需填写 Personal Access Token";
      return;
    }
    const input: GitlabConnInput = {
      id: conn?.id,
      name: name.trim(),
      baseUrl: baseUrl.trim(),
      skipTls,
    };
    onsave(input, token.trim() ? token.trim() : undefined);
  }
</script>

<div class="fixed inset-0 z-40 flex items-center justify-center bg-black/40 p-4" role="presentation" onclick={oncancel}>
  <!-- svelte-ignore a11y_click_events_have_key_events a11y_no_static_element_interactions -->
  <div
    class="w-full max-w-md rounded-xl border border-slate-200 bg-white p-5 shadow-xl dark:border-slate-700 dark:bg-slate-900"
    onclick={(e) => e.stopPropagation()}
  >
    <h2 class="mb-3 text-base font-semibold text-slate-800 dark:text-slate-100">
      {isEdit ? "编辑 GitLab 连接" : "新建 GitLab 连接"}
    </h2>

    <div class="space-y-3">
      <div>
        <div class={cls.label}>名称</div>
        <input bind:value={name} placeholder="例如：公司 GitLab" class="{cls.field} mt-1" />
      </div>
      <div>
        <div class={cls.label}>实例地址</div>
        <input
          bind:value={baseUrl}
          placeholder="https://gitlab.example.com"
          class="{cls.field} mt-1 font-mono"
        />
        <p class="mt-1 text-[11px] text-slate-400">无需带 /api/v4，自动补全；支持子路径部署。</p>
      </div>
      <div>
        <div class={cls.label}>Personal Access Token（api 权限）</div>
        <input
          type="password"
          bind:value={token}
          placeholder={isEdit ? "留空＝保持原 token" : "glpat-…"}
          class="{cls.field} mt-1 font-mono"
        />
        <p class="mt-1 text-[11px] text-slate-400">保存时会校验有效性。Token 经主密码加密存储。</p>
      </div>
      <label class="flex cursor-pointer items-center gap-2 text-sm text-slate-600 dark:text-slate-300">
        <input type="checkbox" class="accent-indigo-600" bind:checked={skipTls} />
        跳过 TLS 证书校验（仅自签名 / 内网 CA 的自托管实例，风险自担）
      </label>
    </div>

    {#if err}<p class="mt-3 text-sm text-red-600 dark:text-red-400">{err}</p>{/if}

    <div class="mt-4 flex justify-end gap-2">
      <button class={cls.btn} onclick={oncancel}>取消</button>
      <button class={cls.btnPrimary} onclick={submit}>保存</button>
    </div>
  </div>
</div>
