<script lang="ts">
  import type { Snippet } from 'svelte'
  import type { AstNode } from '$lib/analysis'
  import * as Tabs from '$lib/components/ui/tabs'
  import { rowKeys } from '$lib/keyboard'
  import { count, nodeCount, type TreeView } from '$lib/output'
  import { pathTo, playground } from '$lib/state.svelte'
  import AstNodeView from './AstNodeView.svelte'
  import EmptyState from './EmptyState.svelte'
  import PaneToolbar from './PaneToolbar.svelte'
  import SexprText from './SexprText.svelte'

  /** A tree shown three ways: as rows, as the S-expression dump, and as
   *  JSON. The AST and HIR panes both use it. */
  let {
    root,
    text,
    view = $bindable(),
    label,
    marks = true,
    toolbar,
  }: {
    root: AstNode | null
    /** The S-expression dump, if there is one. */
    text: string | null
    view: TreeView
    /** What the tree is, for screen readers (`AST`, `HIR`). */
    label: string
    /** Show HIR desugaring markers. */
    marks?: boolean
    /** The pane's own controls, at the start of the toolbar. */
    toolbar: Snippet
  } = $props()

  const path = $derived(root ? pathTo(root, playground.cursor) : new Set<AstNode>())
  const nodes = $derived(root ? nodeCount(root) : 0)
</script>

<Tabs.Root bind:value={view} class="flex h-full flex-col gap-0">
  <PaneToolbar>
    {@render toolbar()}
    <span class="ml-auto hidden shrink-0 tabular-nums sm:inline">{count(nodes, 'node')}</span>
    <Tabs.List class="ml-auto h-7 shrink-0 sm:ml-0">
      <Tabs.Trigger value="tree" class="text-xs">Tree</Tabs.Trigger>
      <Tabs.Trigger value="text" class="text-xs" disabled={!text}>Text</Tabs.Trigger>
      <Tabs.Trigger value="json" class="text-xs">JSON</Tabs.Trigger>
    </Tabs.List>
  </PaneToolbar>
  <Tabs.Content value="tree" class="min-h-0 flex-1">
    {#if root}
      <div class="cy-pane h-full overflow-auto p-2" role="tree" aria-label={label} tabindex="0" use:rowKeys>
        <div class="w-max min-w-full">
          <AstNodeView node={root} {path} {marks} />
        </div>
      </div>
    {:else}
      <EmptyState title="Nothing was parsed" />
    {/if}
  </Tabs.Content>
  <Tabs.Content value="text" class="min-h-0 flex-1 overflow-auto">
    <SexprText text={text ?? ''} />
  </Tabs.Content>
  <Tabs.Content value="json" class="min-h-0 flex-1 overflow-auto">
    <pre class="p-3 font-mono text-xs">{JSON.stringify(root, null, 2)}</pre>
  </Tabs.Content>
</Tabs.Root>
