<script lang="ts">
  import { ChevronDown, ChevronUp, CircleAlert, TriangleAlert, Wrench } from '@lucide/svelte'
  import { Badge } from '$lib/components/ui/badge'
  import { Button } from '$lib/components/ui/button'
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
  const spanned = $derived(
    visible.filter((p): p is typeof p & { start: number; end: number } => p.start !== null && p.end !== null),
  )

  let currentIdx = $state(-1)

  function toggleStage(stage: ProblemStage) {
    playground.problemStageFilter = activeStage === stage ? null : stage
    currentIdx = -1
  }

  function place(start: number | null, end: number | null): ByteRange | null {
    return start === null || end === null ? null : { start, end }
  }

  function stepProblem(dir: 1 | -1) {
    if (spanned.length === 0) return
    currentIdx =
      currentIdx < 0
        ? dir === 1
          ? 0
          : spanned.length - 1
        : (currentIdx + dir + spanned.length) % spanned.length
    const target = spanned[currentIdx]
    if (target) playground.selectInEditor({ start: target.start, end: target.end })
  }

  function snippetParts(range: ByteRange): { line: number; before: string; hit: string; after: string } {
    const map = playground.map
    const startPos = map.lineCol(range.start)
    const rawLine = map.lineText(startPos.line)
    const lead = rawLine.length - rawLine.trimStart().length
    const trimmed = rawLine.slice(lead)
    const startUtf16 = map.utf16(range.start)
    const endUtf16 = map.utf16(range.end)
    const col0 = Math.max(0, startPos.col - 1 - lead)
    const spanLen = Math.max(1, endUtf16 - startUtf16)
    const clampedStart = Math.min(col0, trimmed.length)
    const clampedEnd = Math.min(clampedStart + spanLen, trimmed.length)
    return {
      line: startPos.line,
      before: trimmed.slice(0, clampedStart),
      hit: trimmed.slice(clampedStart, clampedEnd),
      after: trimmed.slice(clampedEnd),
    }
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
          class="focus-visible:ring-ring/60 cursor-pointer rounded-full border px-2 py-0.5 text-xs transition-colors outline-none focus-visible:ring-2 {activeStage ===
          null
            ? 'bg-background text-foreground border-border font-medium shadow-2xs'
            : 'text-muted-foreground hover:text-foreground border-transparent'}"
          aria-pressed={activeStage === null}
          onclick={() => (playground.problemStageFilter = null)}
        >
          All <span class="font-mono tabular-nums">{problems.length}</span>
        </button>
        {#each byStage as s (s.stage)}
          {const selected = $derived(activeStage === s.stage)}
          <button
            type="button"
            class="focus-visible:ring-ring/60 inline-flex cursor-pointer items-center gap-1 rounded-full border px-2 py-0.5 text-xs transition-colors outline-none focus-visible:ring-2 {selected
              ? 'bg-background text-foreground border-border font-medium shadow-2xs'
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

    <div class="ml-auto flex shrink-0 items-center gap-2 tabular-nums">
      {#if spanned.length > 1}
        <div class="flex items-center">
          <Button
            variant="ghost"
            size="icon-xs"
            title="Previous problem (Shift+F8 in editor)"
            aria-label="Previous problem"
            onclick={() => stepProblem(-1)}
          >
            <ChevronUp class="size-3.5" />
          </Button>
          <Button
            variant="ghost"
            size="icon-xs"
            title="Next problem (F8 in editor)"
            aria-label="Next problem"
            onclick={() => stepProblem(1)}
          >
            <ChevronDown class="size-3.5" />
          </Button>
        </div>
      {/if}
      <span class="font-mono text-[11px]">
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
    </div>
  </PaneToolbar>

  {#if problems.length === 0}
    <EmptyState title="No problems" tone="success">
      <p>Clean pass across lexing, parsing, HIR, AIR, MIR, and bytecode.</p>
    </EmptyState>
  {:else}
    <!-- svelte-ignore a11y_no_noninteractive_tabindex (a scrolling pane must take focus, so it can be scrolled and its rows reached with the keyboard) -->
    <div class="cy-pane min-h-0 flex-1 overflow-auto text-sm" tabindex="0" aria-label="Problems" {@attach rowKeys}>
      {#each visible as d, i (i)}
        {const range = $derived(place(d.start, d.end))}
        {const borderTone = $derived(d.severity === 'warning' ? 'border-l-warning' : 'border-l-destructive')}
        {#if range}
          {const pos = $derived(playground.map.lineCol(range.start))}
          {const snip = $derived(snippetParts(range))}
          <div
            class="cy-row flex flex-col gap-1.5 border-b border-l-2 {borderTone} px-3.5 py-2.5"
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
              <span class="text-foreground min-w-0 flex-1 text-[13px] leading-snug font-medium [overflow-wrap:anywhere]">
                {d.message}
              </span>
              <div class="flex shrink-0 items-center gap-2">
                {#if d.code}
                  <code class="text-muted-foreground hidden font-mono text-[11px] sm:inline">{d.code}</code>
                {/if}
                <Badge variant="outline" class="bg-surface-subtle h-5 px-1.5 text-[11px] font-normal">
                  {STAGE_LABELS[d.stage]}
                </Badge>
                <span class="cy-link min-w-10 text-right font-mono text-xs tabular-nums" title="Select in editor">
                  {pos.line}:{pos.col}
                </span>
              </div>
            </div>

            <div class="bg-surface-subtle ml-5 flex items-baseline gap-2.5 overflow-x-auto rounded-md border px-2.5 py-1.5 font-mono text-xs">
              <span class="text-muted-foreground/70 shrink-0 select-none tabular-nums">{snip.line}</span>
              <code class="whitespace-pre"
                >{snip.before}{#if snip.hit}<span
                    class="rounded-xs px-0.5 {d.severity === 'warning'
                      ? 'bg-warning/20 text-foreground underline decoration-warning decoration-wavy underline-offset-2'
                      : 'bg-destructive/20 text-foreground underline decoration-destructive decoration-wavy underline-offset-2'}"
                    >{snip.hit}</span
                  >{/if}{snip.after || (snip.before || snip.hit ? '' : ' ')}</code
              >
            </div>

            {#if d.fix}
              {const fix = $derived(d.fix)}
              <div class="ml-5 flex items-center gap-2 text-xs">
                <Wrench class="text-muted-foreground size-3 shrink-0" />
                <code class="text-muted-foreground min-w-0 flex-1 truncate font-mono"
                  >{fix.map((e) => playground.map.slice(e.start, e.end)).join(' … ')} →
                  <span class="text-foreground">{fix.map((e) => e.text).join(' … ')}</span></code
                >
                <Button
                  size="xs"
                  variant="outline"
                  onclick={(e) => {
                    e.stopPropagation()
                    playground.applyFix(fix)
                  }}>Apply fix</Button
                >
              </div>
            {/if}
          </div>
        {:else}
          <div class="flex items-start gap-2 border-b border-l-2 {borderTone} px-3.5 py-2.5">
            {@render severityIcon(d.severity)}
            <span class="text-foreground min-w-0 flex-1 text-[13px] leading-snug font-medium [overflow-wrap:anywhere]">
              {d.message}
            </span>
            <div class="flex shrink-0 items-center gap-2">
              {#if d.code}
                <code class="text-muted-foreground hidden font-mono text-[11px] sm:inline">{d.code}</code>
              {/if}
              <Badge variant="outline" class="bg-surface-subtle h-5 px-1.5 text-[11px] font-normal">
                {STAGE_LABELS[d.stage]}
              </Badge>
            </div>
          </div>
        {/if}
      {/each}
    </div>
  {/if}
</div>
