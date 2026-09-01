<script lang="ts">
  import { untrack } from "svelte";
  import Self from "./XmlTree.svelte"; // 递归自引用
  import { childElements, directText, type XmlNode } from "../xml";

  let {
    node,
    depth = 0,
    defaultDepth = 2,
  }: { node: XmlNode; depth?: number; defaultDepth?: number } = $props();

  // 仅取初始值：节点展开状态由用户切换；defaultDepth 变化通过 {#key} 重挂载生效。
  let open = $state(untrack(() => depth < defaultDepth));

  const kids = $derived(node.kind === "element" ? childElements(node) : []);
  const text = $derived(node.kind === "element" ? directText(node) : "");

  /** 纯缩进空白不进树，其余（注释、CDATA、混合文本）都要能看到。 */
  function visible(n: XmlNode): boolean {
    return n.kind === "element" || n.kind === "comment" || n.value.trim() !== "";
  }
</script>

{#snippet tag(name: string, attrs: [string, string][], tail: string)}<span
    class="text-slate-400">&lt;</span><span class="text-indigo-600 dark:text-indigo-300"
    >{name}</span
  >{#each attrs as [k, v] (k)}<span class="text-amber-600 dark:text-amber-400"> {k}</span><span
      class="text-slate-400">=</span
    ><span class="text-emerald-600 dark:text-emerald-400">"{v}"</span>{/each}<span
    class="text-slate-400">{tail}</span
  >{/snippet}

{#if node.kind === "element"}
  {#if !kids.length}
    <!-- 叶子元素：标签与文本压成一行 -->
    <div class="whitespace-pre-wrap">
      {@render tag(node.name, node.attrs, text ? ">" : "/>")}{#if text}<span
          class="text-slate-700 dark:text-slate-200">{text}</span
        ><span class="text-slate-400">&lt;/{node.name}&gt;</span>{/if}
    </div>
  {:else}
    <div>
      <button
        type="button"
        onclick={() => (open = !open)}
        class="inline-flex items-center gap-1 rounded px-0.5 text-left hover:bg-slate-100 dark:hover:bg-slate-700/50"
      >
        <span class="inline-block w-3 select-none text-slate-400">{open ? "▾" : "▸"}</span>
        {@render tag(node.name, node.attrs, open ? ">" : "> … </" + node.name + ">")}
        <span
          class="rounded bg-slate-100 px-1 text-[10px] text-slate-500 dark:bg-slate-700 dark:text-slate-400"
        >
          {kids.length} 项
        </span>
      </button>
      {#if open}
        <div class="ml-1.5 border-l border-slate-200 pl-3 dark:border-slate-700">
          {#each node.children.filter(visible) as child, i (i)}
            <Self node={child} depth={depth + 1} {defaultDepth} />
          {/each}
        </div>
        <div class="pl-1 text-slate-400">&lt;/{node.name}&gt;</div>
      {/if}
    </div>
  {/if}
{:else if node.kind === "comment"}
  <div class="italic text-slate-400">&lt;!--{node.value}--&gt;</div>
{:else if node.kind === "cdata"}
  <div class="text-purple-600 dark:text-purple-400">&lt;![CDATA[{node.value}]]&gt;</div>
{:else}
  <div class="whitespace-pre-wrap text-slate-700 dark:text-slate-200">{node.value.trim()}</div>
{/if}
