<script lang="ts">
  import { Badge } from '$lib/components/ui/badge'
  import type { Diagnostic } from '$lib/analysis'
  import { rowKeys } from '$lib/keyboard'
  import { count } from '$lib/output'
  import { playground } from '$lib/state.svelte'
  import EmptyState from './EmptyState.svelte'
  import PaneToolbar from './PaneToolbar.svelte'

  const STAGES: Diagnostic['stage'][] = ['lexer', 'parser', 'hir']

  const diagnostics = $derived(playground.report?.diagnostics ?? [])
  const byStage = $derived(
    STAGES.map((stage) => ({ stage, n: diagnostics.filter((d) => d.stage === stage).length })).filter((s) => s.n > 0),
  )
</script>

<div class="flex h-full flex-col">
  <PaneToolbar>
    <span class="shrink-0">Lexer, parser and HIR</span>
    <span class="ml-auto shrink-0 tabular-nums">
      {#each byStage as s (s.stage)}<span class="mr-2 hidden sm:inline">{s.stage} {s.n}</span>{/each}
      <span class={diagnostics.length ? 'text-destructive' : ''}>{count(diagnostics.length, 'problem')}</span>
    </span>
  </PaneToolbar>
  {#if playground.report?.error}
    <EmptyState title="The source could not be lexed" tone="error"><p>{playground.report.error}</p></EmptyState>
  {:else if diagnostics.length === 0}
    <EmptyState title="No problems">
      <p>The lexer, the parser and the HIR lowering found nothing wrong. AIR's problems are on the AIR tab.</p>
    </EmptyState>
  {:else}
    <!-- svelte-ignore a11y_no_noninteractive_tabindex (a scrolling pane must take focus, so it can be scrolled and its rows reached with the keyboard) -->
    <div class="cy-pane min-h-0 flex-1 overflow-auto text-sm" tabindex="0" aria-label="Diagnostics" use:rowKeys>
      {#each diagnostics as d, i (i)}
        {@const pos = playground.map.lineCol(d.start)}
        <div
          class="cy-row flex flex-col gap-1 border-b px-3 py-2"
          role="button"
          tabindex="-1"
          data-row
          onmouseenter={() => (playground.hover = d)}
          onmouseleave={() => (playground.hover = null)}
          onfocus={() => (playground.hover = d)}
          onblur={() => (playground.hover = null)}
          onclick={() => playground.selectInEditor(d)}
          onkeydown={(e) => e.key === 'Enter' && playground.selectInEditor(d)}
        >
          <div class="flex items-baseline gap-2">
            <span class="cy-link shrink-0 font-mono text-xs tabular-nums" title="Select in the editor">
              {pos.line}:{pos.col}
            </span>
            <Badge variant="outline" class="shrink-0">{d.stage}</Badge>
            <span class="min-w-0 flex-1 [overflow-wrap:anywhere]">{d.message}</span>
            <code class="text-muted-foreground hidden shrink-0 text-xs sm:inline">{d.code}</code>
          </div>
          <code class="text-muted-foreground truncate pl-1 font-mono text-xs whitespace-pre"
            >{playground.map.lineText(pos.line).trim() || ' '}</code
          >
          {#if d.fix}
            {@const fix = d.fix}
            <div class="flex items-baseline gap-2 pl-1 text-xs">
              <span class="text-muted-foreground shrink-0">Fix:</span>
              <code class="min-w-0 flex-1 truncate font-mono"
                >{fix.map((e) => playground.map.slice(e.start, e.end)).join(' … ')} → {fix
                  .map((e) => e.text)
                  .join(' … ')}</code
              >
              <button
                class="cy-link shrink-0"
                onclick={(e) => {
                  e.stopPropagation()
                  playground.applyFix(fix)
                }}>Apply</button
              >
            </div>
          {/if}
        </div>
      {/each}
    </div>
  {/if}
</div>
