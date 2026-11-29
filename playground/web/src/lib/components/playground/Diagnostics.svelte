<script lang="ts">
  import { Badge } from '$lib/components/ui/badge'
  import { playground } from '$lib/state.svelte'

  const diagnostics = $derived(playground.report?.diagnostics ?? [])
</script>

<div class="h-full overflow-auto text-sm">
  {#if playground.report?.error}
    <p class="text-destructive p-4">{playground.report.error}</p>
  {:else if diagnostics.length === 0}
    <p class="text-muted-foreground p-4">No problems found.</p>
  {:else}
    <ul>
      {#each diagnostics as d, i (i)}
        {@const pos = playground.map.lineCol(d.start)}
        <li>
          <button
            class="hover:bg-accent flex w-full items-baseline gap-3 border-b px-3 py-2 text-left"
            onmouseenter={() => (playground.hover = d)}
            onmouseleave={() => (playground.hover = null)}
            onclick={() => playground.selectInEditor(d)}
          >
            <span class="text-muted-foreground w-16 shrink-0 font-mono text-xs">{pos.line}:{pos.col}</span>
            <Badge variant="outline" class="shrink-0">{d.stage}</Badge>
            <span class="flex-1">{d.message}</span>
            <code class="text-muted-foreground hidden text-xs sm:inline">{d.code}</code>
          </button>
        </li>
      {/each}
    </ul>
  {/if}
</div>
