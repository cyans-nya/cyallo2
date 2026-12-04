<script lang="ts">
  import { CircleAlert, TriangleAlert } from '@lucide/svelte'
  import { Badge } from '$lib/components/ui/badge'
  import { rowKeys } from '$lib/keyboard'
  import type { ByteRange } from '$lib/offsets'
  import { count } from '$lib/output'
  import { PROBLEM_STAGES, STAGE_LABELS, type ProblemStage } from '$lib/problems'
  import { playground } from '$lib/state.svelte'
  import EmptyState from './EmptyState.svelte'
  import PaneToolbar from './PaneToolbar.svelte'

  const problems = $derived(playground.problems)
  const counts = $derived(playground.problemCounts)

  const byStage = $derived(
    PROBLEM_STAGES.map((stage) => {
      const items = problems.filter((p) => p.stage === stage)
      return {
        stage,
        n: items.length,
        hasError: items.some((p) => p.severity === 'error'),
      }
    }).filter((s) => s.n > 0),
  )

  const activeStage = $derived(
    playground.problemStageFilter && byStage.some((s) => s.stage === playground.problemStageFilter)
      ? playground.problemStageFilter
      : null,
  )

  const visible = $derived(activeStage ? problems.filter((p) => p.stage === activeStage) : problems)

  function toggleStage(stage: ProblemStage) {
    playground.problemStageFilter = activeStage === stage ? null : stage
  }

  function place(start: number | null, end: number | null): ByteRange | null {
    return start === null || end === null ? null : { start, end }
  }
</script>

{#snippet severityIcon(severity: 'error' | 'warning')}
  {#if severity === 'warning'}
    <TriangleAlert class="text-warning mt-0.5 size-3.5 shrink-0" aria-label="Warning" />
  {:else}
    <CircleAlert class="text-destructive mt-0.5 size-3.5 shrink-0" aria-label="Error" />
  {/if}
{/snippet}

<div class="flex h-full flex-col">
  <PaneToolbar>
    {#if byStage.length > 0}
      <div class="flex items-center gap-1" role="group" aria-label="Filter by stage">
        <button
          type="button"
          class="focus-visible:ring-ring/60 rounded-full border px-2 py-0.5 text-xs transition-colors outline-none focus-visible:ring-2 {activeStage ===
          null
            ? 'bg-accent text-accent-foreground border-border font-medium'
            : 'text-muted-foreground hover:text-foreground border-transparent'}"
          aria-pressed={activeStage === null}
          onclick={() => (playground.problemStageFilter = null)}
        >
          All <span class="font-mono tabular-nums">{problems.length}</span>
        </button>
        {#each byStage as s (s.stage)}
          {@const selected = activeStage === s.stage}
          <button
            type="button"
            class="focus-visible:ring-ring/60 inline-flex items-center gap-1 rounded-full border px-2 py-0.5 text-xs transition-colors outline-none focus-visible:ring-2 {selected
              ? 'bg-accent text-accent-foreground border-border font-medium'
              : 'text-muted-foreground hover:text-foreground border-transparent'}"
            aria-pressed={selected}
            onclick={() => toggleStage(s.stage)}
          >
            <span>{STAGE_LABELS[s.stage]}</span>
            <span class="font-mono tabular-nums {s.hasError ? 'text-destructive' : 'text-warning'}">{s.n}</span>
          </button>
        {/each}
      </div>
    {:else}
      <span class="shrink-0">All compiler stages</span>
    {/if}

    <span class="ml-auto shrink-0 tabular-nums">
      {#if counts.errors > 0}
        <span class="text-destructive">{count(counts.errors, 'error')}</span>
        {#if counts.warnings > 0}
          <span class="text-warning"> · {count(counts.warnings, 'warning')}</span>
        {/if}
      {:else if counts.warnings > 0}
        <span class="text-warning">{count(counts.warnings, 'warning')}</span>
      {:else}
        <span>0 problems</span>
      {/if}
    </span>
  </PaneToolbar>

  {#if problems.length === 0}
    <EmptyState title="No problems">
      <p>No errors or warnings across lexing, parsing, HIR, AIR, MIR, or bytecode.</p>
    </EmptyState>
  {:else}
    <!-- svelte-ignore a11y_no_noninteractive_tabindex (a scrolling pane must take focus, so it can be scrolled and its rows reached with the keyboard) -->
    <div class="cy-pane min-h-0 flex-1 overflow-auto text-sm" tabindex="0" aria-label="Problems" use:rowKeys>
      {#each visible as d, i (i)}
        {@const range = place(d.start, d.end)}
        {#if range}
          {@const pos = playground.map.lineCol(range.start)}
          <div
            class="cy-row flex flex-col gap-1 border-b px-3 py-2"
            role="button"
            tabindex="-1"
            data-row
            onmouseenter={() => (playground.hover = range)}
            onmouseleave={() => (playground.hover = null)}
            onfocus={() => (playground.hover = range)}
            onblur={() => (playground.hover = null)}
            onclick={() => playground.selectInEditor(range)}
            onkeydown={(e) => e.key === 'Enter' && playground.selectInEditor(range)}
          >
            <div class="flex items-start gap-2">
              {@render severityIcon(d.severity)}
              <span class="cy-link shrink-0 font-mono text-xs tabular-nums" title="Select in the editor">
                {pos.line}:{pos.col}
              </span>
              <Badge variant="outline" class="shrink-0">{STAGE_LABELS[d.stage]}</Badge>
              <span class="min-w-0 flex-1 [overflow-wrap:anywhere]">{d.message}</span>
              {#if d.code}
                <code class="text-muted-foreground hidden shrink-0 text-xs sm:inline">{d.code}</code>
              {/if}
            </div>
            <code class="text-muted-foreground truncate pl-5 font-mono text-xs whitespace-pre"
              >{playground.map.lineText(pos.line).trim() || ' '}</code
            >
            {#if d.fix}
              {@const fix = d.fix}
              <div class="flex items-baseline gap-2 pl-5 text-xs">
                <span class="text-muted-foreground shrink-0">Fix:</span>
                <code class="min-w-0 flex-1 truncate font-mono"
                  >{fix.map((e) => playground.map.slice(e.start, e.end)).join(' … ')} → {fix
                    .map((e) => e.text)
                    .join(' … ')}</code
                >
                <button
                  type="button"
                  class="cy-link shrink-0"
                  onclick={(e) => {
                    e.stopPropagation()
                    playground.applyFix(fix)
                  }}>Apply</button
                >
              </div>
            {/if}
          </div>
        {:else}
          <div class="flex items-start gap-2 border-b px-3 py-2">
            {@render severityIcon(d.severity)}
            <span class="text-muted-foreground shrink-0 font-mono text-xs">no place</span>
            <Badge variant="outline" class="shrink-0">{STAGE_LABELS[d.stage]}</Badge>
            <span class="min-w-0 flex-1 [overflow-wrap:anywhere]">{d.message}</span>
            {#if d.code}
              <code class="text-muted-foreground hidden shrink-0 text-xs sm:inline">{d.code}</code>
            {/if}
          </div>
        {/if}
      {/each}
    </div>
  {/if}
</div>
