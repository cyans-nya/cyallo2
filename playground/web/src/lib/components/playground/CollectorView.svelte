<!-- What the collector did in the last run: totals, the `gc` memory in use
     over time, and a row for each cycle. -->
<script lang="ts">
  import { Button } from '$lib/components/ui/button'
  import type { GcPoint, GcSummary } from '$lib/collector'
  import { formatSize } from '$lib/limits'
  import { count } from '$lib/output'

  interface Props {
    collector: GcSummary
    /** How long the run took, or 0 while it goes on. */
    millis: number
    running: boolean
  }

  let { collector, millis, running }: Props = $props()

  /** The chart's own units: it is stretched to the pane. */
  const WIDTH = 600
  const HEIGHT = 120
  /** How many rows are shown at first, and how many more each time. */
  const FIRST_ROWS = 20
  const MORE_ROWS = 200
  /** A browser rounds its clock, so a shorter time can't be told from 0. */
  const SHORTEST_MS = 0.1

  const last = $derived(collector.points.at(-1))
  const end = $derived(Math.max(millis, last?.at ?? 0, 1))
  const top = $derived(ceiling(collector.peak))

  const x = (at: number) => (at / end) * WIDTH
  const y = (bytes: number) => HEIGHT - (bytes / top) * HEIGHT

  /** Up to each sweep, then straight down to what it kept. */
  const line = $derived(
    collector.points.reduce(
      (d, p) => `${d} L${x(p.at)},${y(p.before)} L${x(p.at)},${y(p.after)}`,
      `M0,${HEIGHT}`,
    ),
  )
  const area = $derived(last ? `${line} L${x(last.at)},${HEIGHT} Z` : '')

  let hovered = $state.raw<GcPoint | null>(null)
  let shown = $state(FIRST_ROWS)

  /** The next round size at or above `bytes`, in quarters of its power of 2. */
  function ceiling(bytes: number): number {
    const step = 2 ** Math.floor(Math.log2(Math.max(bytes, 4))) / 4
    return Math.ceil(bytes / step) * step || step
  }

  function time(ms: number): string {
    if (ms < SHORTEST_MS) return `<${SHORTEST_MS} ms`
    return ms < 100 ? `${ms.toFixed(1)} ms` : `${Math.round(ms).toLocaleString('en-US')} ms`
  }

  function hover(e: PointerEvent) {
    const box = (e.currentTarget as Element).getBoundingClientRect()
    const at = ((e.clientX - box.left) / box.width) * end
    let nearest: GcPoint | null = null
    for (const p of collector.points) {
      if (!nearest || Math.abs(p.at - at) < Math.abs(nearest.at - at)) nearest = p
    }
    hovered = nearest
  }

  const figures = $derived([
    { label: 'Cycles', value: collector.cycles.toLocaleString('en-US') },
    { label: 'Longest pause', value: time(collector.longest) },
    { label: 'Total paused', value: time(collector.paused), title: count(collector.pauses, 'pause') },
    { label: 'Peak GC memory', value: formatSize(collector.peak) },
    { label: 'Freed', value: formatSize(collector.freed) },
    { label: 'Heap reserved', value: formatSize(collector.reserved) },
  ])
</script>

<section class="border-t px-4 py-3 text-xs" aria-label="Collector activity">
  <h2 class="font-medium">Collector</h2>
  {#if collector.cycles === 0}
    <p class="text-muted-foreground mt-1.5">
      {#if collector.pauses === 0}
        No collection ran.
      {:else if running}
        The first cycle is under way…
      {:else}
        A cycle was under way, but none finished.
      {/if}
    </p>
  {:else}
    <dl class="mt-2 grid grid-cols-[repeat(auto-fit,minmax(8rem,1fr))] gap-2">
      {#each figures as figure (figure.label)}
        <div class="bg-surface rounded-lg px-3 py-2" title={figure.title}>
          <dt class="text-muted-foreground">{figure.label}</dt>
          <dd class="mt-0.5 text-lg font-medium tabular-nums">{figure.value}</dd>
        </div>
      {/each}
    </dl>

    <p class="text-muted-foreground mt-4 mb-1.5 tabular-nums">
      {#if hovered}
        At {time(hovered.at)}:
        <span class="text-foreground">{formatSize(hovered.before)} → {formatSize(hovered.after)}</span>
      {:else}
        GC memory in use over the run
      {/if}
    </p>
    <div class="flex gap-2">
      <div
        class="text-muted-foreground flex w-14 shrink-0 flex-col justify-between text-right text-[11px] tabular-nums"
        aria-hidden="true"
      >
        <span>{formatSize(top)}</span>
        <span>{formatSize(top / 2)}</span>
        <span>0</span>
      </div>
      <div class="min-w-0 flex-1">
        <svg
          class="text-brand block h-32 w-full overflow-visible"
          viewBox="0 0 {WIDTH} {HEIGHT}"
          preserveAspectRatio="none"
          role="img"
          aria-label="GC memory in use: {count(collector.cycles, 'cycle')} over {time(end)}, peak {formatSize(
            collector.peak,
          )}"
          onpointermove={hover}
          onpointerleave={() => (hovered = null)}
        >
          <rect width={WIDTH} height={HEIGHT} fill="transparent" />
          {#each [0, HEIGHT / 2, HEIGHT] as at (at)}
            <line x1="0" x2={WIDTH} y1={at} y2={at} class="stroke-border" vector-effect="non-scaling-stroke" />
          {/each}
          <path d={area} fill="currentColor" opacity="0.12" />
          <path
            d={line}
            fill="none"
            stroke="currentColor"
            stroke-width="1.5"
            stroke-linejoin="round"
            vector-effect="non-scaling-stroke"
          />
          {#if hovered}
            <line
              x1={x(hovered.at)}
              x2={x(hovered.at)}
              y1="0"
              y2={HEIGHT}
              class="stroke-muted-foreground"
              vector-effect="non-scaling-stroke"
            />
          {/if}
        </svg>
        <div class="text-muted-foreground mt-1 flex justify-between text-[11px] tabular-nums" aria-hidden="true">
          <span>0 ms</span>
          <span>{time(end)}</span>
        </div>
      </div>
    </div>

    <div class="cy-scroll mt-3 overflow-x-auto">
      <table class="w-full text-right whitespace-nowrap tabular-nums">
        <thead class="text-muted-foreground">
          <tr>
            <th class="py-1 pr-3 text-left font-normal">Cycle</th>
            <th class="px-1.5 py-1 font-normal">At</th>
            <th class="px-1.5 py-1 font-normal">Pauses</th>
            <th class="px-1.5 py-1 font-normal">Paused</th>
            <th class="px-1.5 py-1 font-normal">Longest</th>
            <th class="px-1.5 py-1 font-normal">Before → after</th>
            <th class="py-1 pl-2 font-normal">Freed</th>
          </tr>
        </thead>
        <tbody>
          {#each collector.rows.slice(0, shown) as row (row.cycle)}
            <tr class="border-t">
              <td class="py-1 pr-3 text-left">{row.cycle.toLocaleString('en-US')}</td>
              <td class="px-1.5 py-1">{time(row.at)}</td>
              <td class="px-1.5 py-1">{row.pauses.toLocaleString('en-US')}</td>
              <td class="px-1.5 py-1">{time(row.paused)}</td>
              <td class="px-1.5 py-1">{time(row.longest)}</td>
              <td class="px-1.5 py-1">{formatSize(row.kept + row.freed)} → {formatSize(row.kept)}</td>
              <td class="py-1 pl-2">{formatSize(row.freed)}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
    {#if collector.rows.length > shown}
      <Button variant="ghost" size="xs" class="mt-1" onclick={() => (shown += MORE_ROWS)}>
        Show more cycles
      </Button>
    {:else if collector.cycles > collector.rows.length}
      <p class="text-muted-foreground mt-1">
        Only the first {collector.rows.length.toLocaleString('en-US')} cycles are listed.
      </p>
    {/if}
  {/if}
</section>
