<script lang="ts">
  // 群组树的单节点（递归自渲染子节点）。
  import Icon from "../Icon.svelte";
  import Self from "./GroupTreeNode.svelte";
  import type { GroupNode } from "../../gitlab";

  let {
    node,
    depth = 0,
    selectedId,
    expanded,
    expandAll,
    onselect,
    ontoggle,
    oncontext,
  }: {
    node: GroupNode;
    depth?: number;
    selectedId: number | null;
    expanded: Set<string>;
    expandAll: boolean;
    onselect: (node: GroupNode) => void;
    ontoggle: (path: string) => void;
    oncontext?: (node: GroupNode, e: MouseEvent) => void;
  } = $props();

  const hasChildren = $derived(node.children.length > 0);
  const isOpen = $derived(expandAll || expanded.has(node.path));
  const isSelected = $derived(node.id != null && node.id === selectedId);

  function rowClick() {
    if (node.id != null) onselect(node);
    else if (hasChildren) ontoggle(node.path);
  }
</script>

<div
  class="flex items-center gap-1 rounded-lg pr-2 transition {isSelected
    ? 'bg-indigo-50 text-indigo-700 dark:bg-indigo-950/40 dark:text-indigo-300'
    : 'text-slate-600 hover:bg-slate-100 dark:text-slate-300 dark:hover:bg-slate-800/60'}"
  style="padding-left: {depth * 12}px"
  oncontextmenu={(e) => {
    if (oncontext) {
      e.preventDefault();
      e.stopPropagation();
      oncontext(node, e);
    }
  }}
>
  {#if hasChildren}
    <button
      class="shrink-0 rounded p-0.5 text-slate-400 hover:text-slate-600 dark:hover:text-slate-200"
      onclick={() => ontoggle(node.path)}
      title="展开 / 折叠"
      aria-label="展开 / 折叠"
    >
      <Icon name="chevron-left" size={12} class="transition {isOpen ? '-rotate-90' : 'rotate-180'}" />
    </button>
  {:else}
    <span class="w-[18px] shrink-0"></span>
  {/if}
  <button class="flex min-w-0 flex-1 items-center gap-1.5 py-1.5 text-left text-sm" onclick={rowClick} title={node.path}>
    <Icon name="folder" size={14} class="shrink-0 {node.id == null ? 'text-slate-300 dark:text-slate-600' : 'text-slate-400'}" />
    <span class="truncate {node.id == null ? 'text-slate-400' : ''}">{node.name}</span>
  </button>
</div>

{#if isOpen && hasChildren}
  {#each node.children as child (child.path)}
    <Self node={child} depth={depth + 1} {selectedId} {expanded} {expandAll} {onselect} {ontoggle} {oncontext} />
  {/each}
{/if}
