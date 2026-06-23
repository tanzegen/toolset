<script lang="ts">
  // 共享主密码弹窗：设置 / 解锁 / 重置。调共享 vault IPC（后端为同一把 vault，解锁全局生效）。
  import { cls } from "../../ui";
  import { vault } from "../../vault";

  let {
    mode,
    onclose,
    onsuccess,
  }: { mode: "set" | "unlock" | "reset"; onclose: () => void; onsuccess: () => void } = $props();

  let value = $state("");
  let error = $state("");

  async function submit() {
    try {
      if (mode === "set") {
        await vault.setMaster(value);
      } else if (mode === "unlock") {
        const ok = await vault.unlock(value);
        if (!ok) {
          error = "主密码错误";
          return;
        }
      } else {
        await vault.reset(value);
      }
      onsuccess();
      onclose();
    } catch (e) {
      error = String(e);
    }
  }
</script>

<div class="fixed inset-0 z-40 flex items-center justify-center bg-black/40 p-4" role="presentation" onclick={onclose}>
  <!-- svelte-ignore a11y_click_events_have_key_events a11y_no_static_element_interactions -->
  <div
    class="w-full max-w-sm rounded-xl border border-slate-200 bg-white p-5 shadow-xl dark:border-slate-700 dark:bg-slate-900"
    onclick={(e) => e.stopPropagation()}
  >
    <h2 class="mb-1 text-base font-semibold text-slate-800 dark:text-slate-100">
      {mode === "set" ? "设置主密码" : mode === "unlock" ? "解锁主密码" : "重置主密码"}
    </h2>
    <p class="mb-3 text-xs text-slate-400">
      {#if mode === "set"}
        SSH 与 GitLab 共用这一把主密码，用于加密所有连接的密码 / 私钥 / token。无法找回——忘记将无法解密已存密钥。
      {:else if mode === "reset"}
        将清空所有已保存的密码 / 私钥 / token（连接本身保留），并设为新主密码。
      {:else}
        输入主密码以解锁本次会话——一次解锁，SSH 与 GitLab 全局可用。
      {/if}
    </p>
    <!-- svelte-ignore a11y_autofocus -->
    <input
      type="password"
      bind:value
      autofocus
      onkeydown={(e) => e.key === "Enter" && submit()}
      placeholder="主密码"
      class="{cls.field} font-mono"
    />
    {#if error}<p class="mt-2 text-sm text-red-600 dark:text-red-400">{error}</p>{/if}
    <div class="mt-4 flex justify-end gap-2">
      <button class={cls.btn} onclick={onclose}>取消</button>
      <button class={cls.btnPrimary} onclick={submit}>确定</button>
    </div>
  </div>
</div>
