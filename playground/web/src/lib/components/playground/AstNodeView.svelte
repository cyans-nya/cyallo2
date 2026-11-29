<script lang="ts">
  import type { AstNode } from '$lib/analysis'
  import { playground } from '$lib/state.svelte'
  import AstNodeView from './AstNodeView.svelte'

  let {
    node,
    field = null,
    path,
    depth = 0,
  }: { node: AstNode; field?: string | null; path: Set<AstNode>; depth?: number } = $props()

  /** Nodes this deep start collapsed, unless the cursor is inside them. */
  const OPEN_DEPTH = 3

  let toggled = $state<boolean | null>(null)
  const onPath = $derived(path.has(node))
  const open = $derived(toggled ?? (depth < OPEN_DEPTH || onPath))
  const deepest = $derived(onPath && !node.children.some((c) => path.has(c.node)))
  const entries = $derived(Object.entries(node.props))

  function scrollIntoView(el: HTMLElement, active: boolean) {
    if (active) el.scrollIntoView({ block: 'nearest' })
    return {
      update(next: boolean) {
        if (next) el.scrollIntoView({ block: 'nearest' })
      },
    }
  }
</script>

<div class="font-mono text-xs leading-5">
  <div
    role="treeitem"
    aria-selected={deepest}
    aria-expanded={node.children.length > 0 ? open : undefined}
    tabindex="-1"
    class="hover:bg-accent flex cursor-pointer items-baseline gap-1 rounded px-1 {deepest ? 'bg-accent/60' : ''}"
    style="padding-left: {depth * 14 + 4}px"
    use:scrollIntoView={deepest}
    onmouseenter={() => (playground.hover = node)}
    onmouseleave={() => (playground.hover = null)}
    onclick={() => playground.selectInEditor(node)}
    onkeydown={(e) => e.key === 'Enter' && playground.selectInEditor(node)}
  >
    {#if node.children.length > 0}
      <button
        class="text-muted-foreground w-3 shrink-0"
        aria-label={open ? 'Collapse' : 'Expand'}
        onclick={(e) => {
          e.stopPropagation()
          toggled = !open
        }}>{open ? '▾' : '▸'}</button
      >
    {:else}
      <span class="w-3 shrink-0"></span>
    {/if}
    {#if field}<span class="text-muted-foreground">{field}:</span>{/if}
    <span class="ast-type font-semibold">{node.type}</span>
    {#each entries as [key, value] (key)}
      <span><span class="text-muted-foreground">{key}=</span><span class="ast-prop">{JSON.stringify(value)}</span></span>
    {/each}
    <span class="text-muted-foreground ml-auto pl-2">{node.start}..{node.end}</span>
  </div>
  {#if open}
    {#each node.children as child, i (i)}
      <AstNodeView node={child.node} field={child.field} {path} depth={depth + 1} />
    {/each}
  {/if}
</div>
