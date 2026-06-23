<script lang="ts">
  // 新建群组表单：名称 + 路径(URL slug，按名称自动建议、可改) + 父群组(可选，空＝顶层) + 可见性。
  import { cls } from "../../ui";
  import type { GitlabGroup } from "../../gitlab";

  let {
    parents,
    initialParentId = null,
    onsubmit,
    oncancel,
  }: {
    parents: GitlabGroup[];
    initialParentId?: number | null;
    onsubmit: (name: string, path: string, parentId: number | null, visibility: string) => void;
    oncancel: () => void;
  } = $props();

  let name = $state("");
  let path = $state("");
  let pathEdited = $state(false);
  let parentId = $state<number | null>(initialParentId);
  let visibility = $state("private");
  let err = $state("");

  function slug(s: string): string {
    return s
      .trim()
      .toLowerCase()
      .replace(/[^a-z0-9._-]+/g, "-")
      .replace(/^-+|-+$/g, "");
  }
  function onName() {
    if (!pathEdited) path = slug(name);
  }
  function submit() {
    err = "";
    if (!name.trim()) {
      err = "请填写群组名称";
      return;
    }
    if (!path.trim()) {
      err = "请填写群组路径（URL slug）";
      return;
    }
    onsubmit(name.trim(), path.trim(), parentId, visibility);
  }
</script>

<div class="fixed inset-0 z-50 flex items-center justify-center bg-black/40 p-4" role="presentation" onclick={oncancel}>
  <!-- svelte-ignore a11y_click_events_have_key_events a11y_no_static_element_interactions -->
  <div
    class="w-full max-w-md rounded-xl border border-slate-200 bg-white p-5 shadow-xl dark:border-slate-700 dark:bg-slate-900"
    onclick={(e) => e.stopPropagation()}
  >
    <h2 class="mb-3 text-base font-semibold text-slate-800 dark:text-slate-100">新建群组</h2>

    <div class="space-y-3">
      <div>
        <div class={cls.label}>名称</div>
        <input bind:value={name} oninput={onName} placeholder="群组显示名" class="{cls.field} mt-1" />
      </div>
      <div>
        <div class={cls.label}>路径（URL slug）</div>
        <input
          bind:value={path}
          oninput={() => (pathEdited = true)}
          placeholder="group-path"
          class="{cls.field} mt-1 font-mono"
        />
        <p class="mt-1 text-[11px] text-slate-400">仅小写字母/数字/-._，按名称自动建议，可手改。</p>
      </div>
      <div>
        <div class={cls.label}>父群组</div>
        <select
          class="{cls.field} mt-1"
          value={parentId ?? ""}
          onchange={(e) => {
            const v = (e.target as HTMLSelectElement).value;
            parentId = v ? Number(v) : null;
          }}
        >
          <option value="">（顶层群组 / 无父级）</option>
          {#each parents as p (p.id)}
            <option value={p.id}>{p.full_path}</option>
          {/each}
        </select>
        <p class="mt-1 text-[11px] text-slate-400">顶层群组的创建可能被实例限制；子群组需对父群组有相应权限。</p>
      </div>
      <div>
        <div class={cls.label}>可见性</div>
        <select bind:value={visibility} class="{cls.field} mt-1">
          <option value="private">私有 private</option>
          <option value="internal">内部 internal</option>
          <option value="public">公开 public</option>
        </select>
      </div>
    </div>

    {#if err}<p class="mt-3 text-sm text-red-600 dark:text-red-400">{err}</p>{/if}

    <div class="mt-4 flex justify-end gap-2">
      <button class={cls.btn} onclick={oncancel}>取消</button>
      <button class={cls.btnPrimary} onclick={submit}>创建</button>
    </div>
  </div>
</div>
