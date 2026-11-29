<script lang="ts">
  import { Switch } from '$lib/components/ui/switch'
  import { generatedCount } from '$lib/output'
  import { entryLabel } from '$lib/sample'
  import { playground } from '$lib/state.svelte'
  import EmptyState from './EmptyState.svelte'
  import TreePane from './TreePane.svelte'

  const hir = $derived(playground.report?.hir ?? null)
  const generated = $derived(hir ? generatedCount(hir.root) : 0)
  const kindLabel = $derived(entryLabel(playground.entry))
</script>

{#if !hir}
  <EmptyState title="No HIR for {kindLabel}">
    <p>HIR is shown for File, Expression and Statements. Types and patterns are lowered only as parts of those.</p>
  </EmptyState>
{:else}
  <TreePane
    root={hir.root}
    text={playground.hirMarked ? hir.marked : hir.text}
    bind:view={playground.hirView}
    label="HIR"
    marks={playground.hirMarked}
  >
    {#snippet toolbar()}
      <Switch id="hir-marked" bind:checked={playground.hirMarked} />
      <label for="hir-marked" class="shrink-0 whitespace-nowrap">
        Markers <span class="hir-mark tabular-nums" title="Nodes made by a desugaring">{generated}</span>
      </label>
      <span class="hidden shrink-0 whitespace-nowrap xl:inline">
        · <span class="hir-lang">&lt;lang X&gt;</span> lang item ·
        <span class="hir-gen">&lt;_n&gt;</span> generated binding
      </span>
    {/snippet}
  </TreePane>
{/if}
