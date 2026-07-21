<script lang="ts">
  // 启动后延迟检查 GitHub Releases，有新版本弹出提示。
  // 检查失败静默（离线 / GitHub 不可达时不打扰）；「跳过此版本」持久化，
  // 同一版本不再提示，出更新的版本后恢复提示。
  import { onMount } from "svelte";
  import { api, type UpdateInfo } from "../ipc";
  import { cls } from "../ui";

  const SKIP_KEY = "update-skip-version";

  let info = $state<UpdateInfo | null>(null);

  onMount(() => {
    const timer = setTimeout(async () => {
      try {
        const r = await api.updateCheck();
        if (r && localStorage.getItem(SKIP_KEY) !== r.latest) info = r;
      } catch {
        // 静默：网络异常不打扰
      }
    }, 3000);
    return () => clearTimeout(timer);
  });

  function skip() {
    if (info) localStorage.setItem(SKIP_KEY, info.latest);
    info = null;
  }

  function download() {
    if (info) api.updateOpen(info.url).catch(() => {});
    info = null;
  }
</script>

{#if info}
  <div class="fixed inset-0 z-40 flex items-center justify-center bg-black/40 p-4" role="presentation" onclick={() => (info = null)}>
    <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
    <div class="flex max-h-[70vh] w-full max-w-md flex-col rounded-xl border border-slate-200 bg-white p-5 shadow-xl dark:border-slate-700 dark:bg-slate-900" onclick={(e) => e.stopPropagation()}>
      <h2 class="mb-1 text-base font-semibold text-slate-800 dark:text-slate-100">发现新版本</h2>
      <p class="text-sm text-slate-600 dark:text-slate-300">
        v{info.latest} 已发布（当前 v{info.current}）
      </p>
      {#if info.notes.trim()}
        <div class="mt-2 min-h-0 flex-1 overflow-y-auto whitespace-pre-wrap rounded-lg bg-slate-50 p-3 text-xs text-slate-600 dark:bg-slate-800/60 dark:text-slate-300">{info.notes.trim()}</div>
      {/if}
      <div class="mt-4 flex items-center gap-2">
        <button class="text-xs text-slate-400 hover:text-slate-600 dark:hover:text-slate-300" onclick={skip}>跳过此版本</button>
        <div class="ml-auto flex gap-2">
          <button class={cls.btn} onclick={() => (info = null)}>稍后</button>
          <button class={cls.btnPrimary} onclick={download}>前往下载</button>
        </div>
      </div>
    </div>
  </div>
{/if}
