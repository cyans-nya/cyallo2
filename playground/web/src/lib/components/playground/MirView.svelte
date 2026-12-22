<script lang="ts">
  import { SvelteSet } from 'svelte/reactivity'
  import { ArrowRight, ArrowUpRight, ChevronDown, ChevronsDownUp, ChevronsUpDown } from '@lucide/svelte'
  import { Button } from '$lib/components/ui/button'
  import type { MirBody } from '$lib/analysis'
  import type { ByteRange } from '$lib/offsets'
  import { count } from '$lib/output'
  import { isNotBuiltError } from '$lib/problems'
  import { entryLabel } from '$lib/sample'
  import { playground } from '$lib/state.svelte'
  import EmptyState from './EmptyState.svelte'
  import PaneToolbar from './PaneToolbar.svelte'
  import StageProblemBanner from './StageProblemBanner.svelte'

  const mir = $derived(playground.report?.mir ?? null)
  const realErrors = $derived(mir ? mir.errors.filter((e) => !isNotBuiltError(e.message)) : [])
  const warningCount = $derived(realErrors.filter((e) => e.warning).length)
  const problemCount = $derived(realErrors.length - warningCount)
  const skippedDueToErrors = $derived(
    mir !== null && mir.bodies.length === 0 && mir.errors.length > 0 && realErrors.length === 0,
  )
  const kindLabel = $derived(entryLabel(playground.entry))

  /** Folded body ids. */
  const closed = new SvelteSet<string>()
  const allClosed = $derived(
    mir !== null && mir.bodies.length > 0 && mir.bodies.every((b, i) => closed.has(bodyKey(i, b.name))),
  )

  /** One token of a body's text, and the class that colours it. */
  type Piece = { text: string; cls: string }

  const TOKEN =
    /(\/\/[^\n]*)|\b(bb\d+)\b|\b(_\d+)\b|\b(StorageLive|StorageDead|switch|goto|return|unreachable|drop|copy|move|get_prop|set_prop|delete_prop|call_prop|discriminant)\b/g

  function bodyKey(index: number, name: string): string {
    return `body:${index}:${name}`
  }

  function pieces(text: string): Piece[] {
    const out: Piece[] = []
    let last = 0
    for (const m of text.matchAll(TOKEN)) {
      const at = m.index ?? 0
      if (at > last) out.push({ text: text.slice(last, at), cls: '' })
      const cls = m[1] ? 'text-muted-foreground' : m[2] ? 'air-item' : m[3] ? 'air-local' : 'air-lang'
      out.push({ text: m[0], cls })
      last = at + m[0].length
    }
    if (last < text.length) out.push({ text: text.slice(last), cls: '' })
    return out
  }

  function lineCol(range: ByteRange): string {
    const { line, col } = playground.map.lineCol(range.start)
    return `${line}:${col}`
  }

  function toggle(id: string) {
    if (closed.has(id)) closed.delete(id)
    else closed.add(id)
  }

  function toggleAll() {
    if (!mir) return
    if (allClosed) {
      closed.clear()
    } else {
      for (let i = 0; i < mir.bodies.length; i++) {
        closed.add(bodyKey(i, mir.bodies[i].name))
      }
    }
  }

  function bodySummary(b: MirBody): string {
    return `${count(b.blocks, 'block')} · ${count(b.locals, 'local')}`
  }
</script>

{#if !mir}
  <EmptyState title="No MIR for {kindLabel}">
    <p>MIR is shown when parsing a whole File.</p>
    <p>
      Each routine, <code>const</code> value and closure becomes a control-flow graph, built from its AIR. Moves and
      <code>match</code> exhaustiveness are checked there, and drops are elaborated.
    </p>
  </EmptyState>
{:else if skippedDueToErrors}
  <EmptyState title="MIR not built">
    <p>MIR construction is skipped while earlier compiler stages have errors.</p>
    {#if playground.problemCounts.errors > 0}
      <div class="pt-2">
        <Button size="xs" variant="outline" onclick={() => playground.openProblems(null)}>
          View {count(playground.problemCounts.errors, 'error')} in Problems
          <ArrowRight class="size-3.5" />
        </Button>
      </div>
    {/if}
  </EmptyState>
{:else}
  <div class="flex h-full flex-col">
    <PaneToolbar>
      {#if mir.bodies.length > 1}
        <Button variant="ghost" size="xs" onclick={toggleAll}>
          {#if allClosed}
            <ChevronsUpDown class="size-3.5" />
            Expand all
          {:else}
            <ChevronsDownUp class="size-3.5" />
            Collapse all
          {/if}
        </Button>
      {:else}
        <span class="shrink-0">Generic, drops elaborated</span>
      {/if}
      <span class="ml-auto shrink-0 tabular-nums">
        <span>{count(mir.bodies.length, 'body', 'bodies')}</span>
      </span>
    </PaneToolbar>

    <StageProblemBanner stage="mir" errors={problemCount} warnings={warningCount} />

    <!-- svelte-ignore a11y_no_noninteractive_tabindex (a scrolling pane must take focus, so it can be scrolled) -->
    <div class="cy-pane min-h-0 flex-1 overflow-auto text-xs" tabindex="0" aria-label="MIR">
      {#if mir.bodies.length === 0}
        <p class="text-muted-foreground px-3 py-3 text-xs">
          There are no routine bodies, const values or closures in this source.
        </p>
      {/if}
      {#each mir.bodies as b, i (i)}
        {const key = $derived(bodyKey(i, b.name))}
        {const open = $derived(!closed.has(key))}
        <section class="border-b last:border-b-0">
          <div class="bg-background sticky top-0 z-10 flex items-center gap-1.5 border-b border-transparent px-3 py-2 {open ? 'border-border/50' : ''}">
            <button
              type="button"
              class="text-muted-foreground hover:text-foreground focus-visible:ring-ring/60 flex min-w-0 flex-1 cursor-pointer items-center gap-1.5 text-left font-medium outline-none focus-visible:ring-2"
              aria-expanded={open}
              onclick={() => toggle(key)}
            >
              <ChevronDown class="size-3.5 shrink-0 transition-transform {open ? '' : '-rotate-90'}" />
              <span class="air-item truncate font-mono">{b.name}</span>
            </button>

            <button
              type="button"
              class="cy-link focus-visible:ring-ring/60 inline-flex shrink-0 cursor-pointer items-center gap-0.5 rounded px-1 py-0.5 font-mono tabular-nums outline-none focus-visible:ring-2"
              title="Jump to definition at {lineCol(b)}"
              onmouseenter={() => (playground.hover = b)}
              onmouseleave={() => (playground.hover = null)}
              onclick={() => playground.selectInEditor(b)}
            >
              {lineCol(b)}<ArrowUpRight class="size-3" />
            </button>

            <span class="bg-muted text-muted-foreground shrink-0 rounded px-1.5 py-0.5 font-mono tabular-nums">
              {bodySummary(b)}
            </span>
          </div>

          {#if open}
            <pre class="overflow-x-auto px-3 py-2 font-mono leading-relaxed">{#each pieces(b.text) as p, k (k)}{#if p.cls}<span
                    class={p.cls}>{p.text}</span
                  >{:else}{p.text}{/if}{/each}</pre>
          {/if}
        </section>
      {/each}
    </div>
  </div>
{/if}
