<script lang="ts">
  import { Switch } from '$lib/components/ui/switch'
  import { prettySexpr } from '$lib/sexpr'
  import { playground } from '$lib/state.svelte'

  let marked = $state(true)
  const hir = $derived(playground.report?.hir ?? null)
  const text = $derived(hir ? prettySexpr(marked ? hir.marked : hir.text) : '')
</script>

{#if !hir}
  <div class="text-muted-foreground p-4 text-sm">
    <p>HIR is shown for File, Expression and Statements.</p>
    <p class="mt-2">Types and patterns are lowered only as parts of those.</p>
  </div>
{:else}
  <div class="flex h-full flex-col">
    <div class="text-muted-foreground flex items-center gap-2 border-b px-3 py-2 text-xs">
      <Switch id="hir-marked" bind:checked={marked} />
      <label for="hir-marked">Show desugaring markers</label>
      <span class="ml-auto hidden sm:inline">
        <code>&lt;lang X&gt;</code> is a lang item, <code>&lt;_n&gt;</code> a generated binding
      </span>
    </div>
    <pre class="min-h-0 flex-1 overflow-auto p-3 font-mono text-xs">{text}</pre>
  </div>
{/if}
