<script lang="ts">
  import type { Snippet } from 'svelte'
  import { SvelteSet } from 'svelte/reactivity'
  import { ChevronDown, CircleAlert, TriangleAlert } from '@lucide/svelte'
  import type { MirBody } from '$lib/analysis'
  import { rowKeys } from '$lib/keyboard'
  import type { ByteRange } from '$lib/offsets'
  import { count } from '$lib/output'
  import { entryLabel } from '$lib/sample'
  import { playground } from '$lib/state.svelte'
  import EmptyState from './EmptyState.svelte'
  import PaneToolbar from './PaneToolbar.svelte'

  const mir = $derived(playground.report?.mir ?? null)
  const warningCount = $derived(mir?.errors.filter((e) => e.warning).length ?? 0)
  const problemCount = $derived((mir?.errors.length ?? 0) - warningCount)
  const kindLabel = $derived(entryLabel(playground.entry))

  /** Folded sections: `problems`, or a body by its name. */
  const closed = new SvelteSet<string>()

  /** One token of a body's text, and the class that colours it. */
  type Piece = { text: string; cls: string }

  /** The parts of MIR text worth colouring, with the classes `app.css`
   *  gives the AIR names: blocks as items, locals as locals, the
   *  operations as lang items, and comments muted. */
  const TOKEN =
    /(\/\/[^\n]*)|\b(bb\d+)\b|\b(_\d+)\b|\b(StorageLive|StorageDead|switch|goto|return|unreachable|drop|copy|move|get_prop|set_prop|delete_prop|call_prop|discriminant)\b/g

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

  function place(start: number | null, end: number | null): ByteRange | null {
    return start === null || end === null ? null : { start, end }
  }

  function lineCol(range: ByteRange): string {
    const { line, col } = playground.map.lineCol(range.start)
    return `${line}:${col}`
  }

  function toggle(id: string) {
    if (closed.has(id)) closed.delete(id)
    else closed.add(id)
  }

  /** Hover, focus and click on a row act on its range, like the AST tree. */
  function rowEvents(range: ByteRange) {
    return {
      onmouseenter: () => (playground.hover = range),
      onmouseleave: () => (playground.hover = null),
      onfocus: () => (playground.hover = range),
      onblur: () => (playground.hover = null),
      onclick: () => playground.selectInEditor(range),
      onkeydown: (e: KeyboardEvent) => {
        if (e.key === 'Enter') playground.selectInEditor(range)
      },
    }
  }

  function bodySummary(b: MirBody): string {
    return `${count(b.blocks, 'block')} · ${count(b.locals, 'local')}`
  }
</script>

{#snippet icon(warning: boolean)}
  {#if warning}
    <TriangleAlert class="text-warning mt-0.5 size-3.5 shrink-0" aria-label="Warning" />
  {:else}
    <CircleAlert class="text-destructive mt-0.5 size-3.5 shrink-0" aria-label="Error" />
  {/if}
{/snippet}

{#snippet section(id: string, title: Snippet, summary: string, tone: 'muted' | 'error', body: Snippet)}
  {@const open = !closed.has(id)}
  <section class="border-b last:border-b-0">
    <h3 class="bg-background sticky top-0 z-10">
      <button
        class="text-muted-foreground hover:text-foreground focus-visible:ring-ring/60 flex w-full items-center gap-1.5 px-3 py-2 text-left text-xs font-medium outline-none focus-visible:ring-2 focus-visible:ring-inset"
        aria-expanded={open}
        onclick={() => toggle(id)}
      >
        <ChevronDown class="size-3.5 shrink-0 transition-transform {open ? '' : '-rotate-90'}" />
        {@render title()}
        <span
          class="ml-auto shrink-0 rounded px-1.5 font-mono tracking-normal normal-case tabular-nums {tone === 'error'
            ? 'bg-destructive/10 text-destructive'
            : 'bg-muted'}">{summary}</span
        >
      </button>
    </h3>
    {#if open}
      <div class="pb-2">{@render body()}</div>
    {/if}
  </section>
{/snippet}

{#snippet none(text: string)}
  <p class="text-muted-foreground px-3 py-1 text-xs">{text}</p>
{/snippet}

{#if !mir}
  <EmptyState title="No MIR for {kindLabel}">
    <p>MIR is shown when parsing a whole File.</p>
    <p>
      Each routine, <code>const</code> value and closure becomes a control-flow graph, built from its AIR. Moves and
      <code>match</code> exhaustiveness are checked there, and drops are elaborated.
    </p>
  </EmptyState>
{:else}
  <div class="flex h-full flex-col">
    <PaneToolbar>
      <span class="shrink-0">
        <code class="text-foreground">main.ya</code>, generic, drops elaborated
      </span>
      <span class="ml-auto shrink-0 tabular-nums">
        <span class={problemCount ? 'text-destructive' : ''}>{count(problemCount, 'problem')}</span>
        {#if warningCount}<span class="text-warning">· {count(warningCount, 'warning')}</span>{/if}
        <span class="hidden sm:inline">· {count(mir.bodies.length, 'body', 'bodies')}</span>
      </span>
    </PaneToolbar>

    <!-- svelte-ignore a11y_no_noninteractive_tabindex (a scrolling pane must take focus, so it can be scrolled and its rows reached with the keyboard) -->
    <div class="cy-pane min-h-0 flex-1 overflow-auto text-xs" tabindex="0" aria-label="MIR" use:rowKeys>
      {#snippet problemsTitle()}
        <span class="tracking-wide uppercase">Problems</span>
      {/snippet}
      {#snippet problems()}
        {#if mir.errors.length === 0}
          {@render none('No value is used after a move, and every match covers every value.')}
        {:else}
          {#each mir.errors as e, i (i)}
            {@const range = place(e.start, e.end)}
            {#if range}
              <div class="cy-row flex gap-2 px-3 py-1" role="button" tabindex="-1" data-row {...rowEvents(range)}>
                {@render icon(e.warning)}
                <span class="min-w-0 flex-1 [overflow-wrap:anywhere]">
                  {e.message}
                  <code class="bg-muted rounded px-1 font-mono">{playground.map.slice(range.start, range.end)}</code>
                </span>
                <span class="cy-link shrink-0 font-mono tabular-nums">{lineCol(range)}</span>
              </div>
            {:else}
              <div class="flex gap-2 px-3 py-1">
                {@render icon(e.warning)}
                <span class="min-w-0 flex-1 [overflow-wrap:anywhere]">{e.message}</span>
                <span class="text-muted-foreground shrink-0">no place</span>
              </div>
            {/if}
          {/each}
        {/if}
      {/snippet}
      {@render section(
        'problems',
        problemsTitle,
        String(mir.errors.length),
        problemCount ? 'error' : 'muted',
        problems,
      )}

      {#if mir.bodies.length === 0}
        {@render none('There are no routine bodies, const values or closures in this source.')}
      {/if}
      {#each mir.bodies as b, i (i)}
        {#snippet title()}
          <span class="air-item truncate font-mono normal-case">{b.name}</span>
        {/snippet}
        {#snippet text()}
          <div class="cy-row px-3 py-0.5" role="button" tabindex="-1" data-row {...rowEvents(b)}>
            <span class="text-muted-foreground">Written at</span>
            <span class="cy-link font-mono tabular-nums">{lineCol(b)}</span>
          </div>
          <pre class="overflow-x-auto px-3 py-1 font-mono leading-relaxed">{#each pieces(b.text) as p, k (k)}{#if p.cls}<span
                  class={p.cls}>{p.text}</span
                >{:else}{p.text}{/if}{/each}</pre>
        {/snippet}
        {@render section(`body:${i}:${b.name}`, title, bodySummary(b), 'muted', text)}
      {/each}
    </div>
  </div>
{/if}
