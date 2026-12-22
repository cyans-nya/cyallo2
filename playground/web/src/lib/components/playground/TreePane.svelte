<script lang="ts">
  import type { Snippet } from 'svelte'
  import { Check, Copy } from '@lucide/svelte'
  import type { AstNode } from '$lib/analysis'
  import { Button } from '$lib/components/ui/button'
  import * as Tabs from '$lib/components/ui/tabs'
  import { rowKeys } from '$lib/keyboard'
  import { count, nodeCount, type TreeView } from '$lib/output'
  import { pathTo, playground } from '$lib/state.svelte'
  import AstNodeView from './AstNodeView.svelte'
  import EmptyState from './EmptyState.svelte'
  import PaneToolbar from './PaneToolbar.svelte'
  import SexprText from './SexprText.svelte'

  const COPIED_MS = 1500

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

  let copied = $state(false)

  async function copyView() {
    const content = view === 'text' ? (text ?? '') : JSON.stringify(root, null, 2)
    if (!content) return
    try {
      await navigator.clipboard.writeText(content)
      copied = true
      setTimeout(() => (copied = false), COPIED_MS)
    } catch {
      // Clipboard unavailable.
    }
  }
</script>

<Tabs.Root bind:value={view} class="flex h-full flex-col gap-0">
  <PaneToolbar>
    {@render toolbar()}
    <span class="ml-auto hidden shrink-0 tabular-nums sm:inline">{count(nodes, 'node')}</span>
    {#if view !== 'tree'}
      <Button variant="ghost" size="xs" onclick={copyView} title="Copy {view === 'text' ? 'text' : 'JSON'}">
        {#if copied}<Check class="size-3.5" /> Copied{:else}<Copy class="size-3.5" /> Copy{/if}
      </Button>
    {/if}
    <Tabs.List class="ml-auto shrink-0 rounded-md p-0.5 group-data-horizontal/tabs:h-7 sm:ml-0">
      <Tabs.Trigger value="tree" class="rounded-sm px-2 text-xs">Tree</Tabs.Trigger>
      <Tabs.Trigger value="text" class="rounded-sm px-2 text-xs" disabled={!text}>Text</Tabs.Trigger>
      <Tabs.Trigger value="json" class="rounded-sm px-2 text-xs">JSON</Tabs.Trigger>
    </Tabs.List>
  </PaneToolbar>
  <Tabs.Content value="tree" class="min-h-0 flex-1">
    {#if root}
      <div class="cy-pane h-full overflow-auto p-2" role="tree" aria-label={label} tabindex="0" {@attach rowKeys}>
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
