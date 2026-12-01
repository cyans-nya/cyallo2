<script lang="ts">
  import type { Snippet } from 'svelte'
  import { SvelteSet } from 'svelte/reactivity'
  import { ArrowUpRight, ChevronDown, CircleAlert, TriangleAlert } from '@lucide/svelte'
  import type { AirName, AirNameKind } from '$lib/analysis'
  import { rowKeys } from '$lib/keyboard'
  import type { ByteRange } from '$lib/offsets'
  import { count, ROWS_PER_PAGE } from '$lib/output'
  import { entryLabel } from '$lib/sample'
  import { playground } from '$lib/state.svelte'
  import EmptyState from './EmptyState.svelte'
  import PaneToolbar from './PaneToolbar.svelte'

  /** The kinds of name, in the order the filter shows them. Each is coloured
   *  by its `air-<kind>` class (see `app.css`). */
  const KINDS: AirNameKind[] = ['item', 'local', 'type', 'lang', 'module', 'deferred']

  type SectionId = 'problems' | 'names' | 'types' | 'lang'

  const air = $derived(playground.report?.air ?? null)
  const warningCount = $derived(air?.errors.filter((e) => e.warning).length ?? 0)
  const problemCount = $derived((air?.errors.length ?? 0) - warningCount)
  const kindLabel = $derived(entryLabel(playground.entry))

  const closed = new SvelteSet<SectionId>()
  const hiddenKinds = new SvelteSet<AirNameKind>()
  let limit = $state(ROWS_PER_PAGE)

  const kindCounts = $derived(
    KINDS.map((kind) => ({ kind, n: air?.names.filter((n) => n.kind === kind).length ?? 0 })).filter((k) => k.n > 0),
  )
  const names = $derived(air?.names.filter((n) => !hiddenKinds.has(n.kind)) ?? [])
  const boundLang = $derived(air?.lang.filter((l) => l.target !== null).length ?? 0)

  function place(start: number | null, end: number | null): ByteRange | null {
    return start === null || end === null ? null : { start, end }
  }

  function lineCol(range: ByteRange): string {
    const { line, col } = playground.map.lineCol(range.start)
    return `${line}:${col}`
  }

  function toggle<T>(set: SvelteSet<T>, value: T) {
    if (set.has(value)) set.delete(value)
    else set.add(value)
  }

  /** Hover, focus and click on a row act on its range, like the AST tree. */
  function rowEvents(range: ByteRange) {
    return {
      onmouseenter: () => (playground.hover = range),
      onmouseleave: () => (playground.hover = null),
      onfocus: () => (playground.hover = range),
      onblur: () => (playground.hover = null),
      onclick: () => playground.selectInEditor(range),
      onkeydown: (e: KeyboardEvent) => onRowKey(e, range),
    }
  }

  /** Enter selects the row's range. Right moves to the row's definition
   *  link, if it has one, and Left moves back. */
  function onRowKey(e: KeyboardEvent, range: ByteRange) {
    const row = e.currentTarget as HTMLElement
    if (e.key === 'Enter') {
      playground.selectInEditor(range)
    } else if (e.key === 'ArrowRight') {
      row.querySelector<HTMLElement>('[data-definition]')?.focus()
    }
  }

  function definitionEvents(name: AirName, target: ByteRange) {
    return {
      onmouseenter: () => (playground.hover = target),
      onmouseleave: () => (playground.hover = name),
      onfocus: () => (playground.hover = target),
      onclick: (e: MouseEvent) => {
        e.stopPropagation()
        playground.selectInEditor(target)
      },
      onkeydown: (e: KeyboardEvent) => {
        e.stopPropagation()
        if (e.key === 'ArrowLeft') (e.currentTarget as HTMLElement).closest<HTMLElement>('[data-row]')?.focus()
        else if (e.key === 'Enter') {
          e.preventDefault()
          playground.selectInEditor(target)
        }
      },
    }
  }
</script>

{#snippet icon(warning: boolean)}
  {#if warning}
    <TriangleAlert class="text-warning mt-0.5 size-3.5 shrink-0" aria-label="Warning" />
  {:else}
    <CircleAlert class="text-destructive mt-0.5 size-3.5 shrink-0" aria-label="Error" />
  {/if}
{/snippet}

{#snippet section(id: SectionId, title: string, summary: string, tone: 'muted' | 'error' | 'warning', body: Snippet)}
  {@const open = !closed.has(id)}
  <section class="border-b last:border-b-0">
    <h3 class="bg-background sticky top-0 z-10">
      <button
        class="text-muted-foreground hover:text-foreground focus-visible:ring-ring/60 flex w-full items-center gap-1.5 px-3 py-2 text-left text-xs font-medium tracking-wide uppercase outline-none focus-visible:ring-2 focus-visible:ring-inset"
        aria-expanded={open}
        onclick={() => toggle(closed, id)}
      >
        <ChevronDown class="size-3.5 transition-transform {open ? '' : '-rotate-90'}" />
        {title}
        <span
          class="ml-auto rounded px-1.5 font-mono tracking-normal normal-case tabular-nums {tone === 'error'
            ? 'bg-destructive/10 text-destructive'
            : tone === 'warning'
              ? 'bg-warning/10 text-warning'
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

{#if !air}
  <EmptyState title="No AIR for {kindLabel}">
    <p>AIR is shown when parsing a whole File.</p>
    <p>The source is loaded as <code>main.ya</code>, with <code>core</code> bound as <code>core</code>.</p>
  </EmptyState>
{:else}
  <div class="flex h-full flex-col">
    <PaneToolbar>
      <span class="shrink-0">
        <code class="text-foreground">main.ya</code>, with <code class="text-foreground">core</code>
      </span>
      <span class="ml-auto shrink-0 tabular-nums">
        <span class={problemCount ? 'text-destructive' : ''}>{count(problemCount, 'problem')}</span>
        {#if warningCount}<span class="text-warning">· {count(warningCount, 'warning')}</span>{/if}
        <span class="hidden sm:inline">· {count(air.names.length, 'name')}</span>
      </span>
    </PaneToolbar>

    <!-- svelte-ignore a11y_no_noninteractive_tabindex (a scrolling pane must take focus, so it can be scrolled and its rows reached with the keyboard) -->
    <div class="cy-pane min-h-0 flex-1 overflow-auto text-xs" tabindex="0" aria-label="AIR" use:rowKeys>
      {#snippet problems()}
        {#if air.errors.length === 0}
          {@render none('Every name resolves.')}
        {:else}
          <div>
            {#each air.errors as e, i (i)}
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
          </div>
        {/if}
      {/snippet}

      {#snippet nameRows()}
        {#if air.names.length === 0}
          {@render none('There are no names in this source.')}
        {:else}
          <div class="flex flex-wrap gap-1 px-3 pb-2" role="group" aria-label="Show kinds">
            {#each kindCounts as k (k.kind)}
              {@const shown = !hiddenKinds.has(k.kind)}
              <button
                class="focus-visible:ring-ring/60 flex items-center gap-1 rounded-full border px-2 py-0.5 outline-none focus-visible:ring-2 {shown
                  ? 'bg-background'
                  : 'text-muted-foreground line-through opacity-60'}"
                aria-pressed={shown}
                title={shown ? `Hide ${k.kind} names` : `Show ${k.kind} names`}
                onclick={() => toggle(hiddenKinds, k.kind)}
              >
                <span class="air-{k.kind} font-mono">{k.kind}</span>
                <span class="text-muted-foreground tabular-nums">{k.n}</span>
              </button>
            {/each}
          </div>
          {#if names.length === 0}
            {@render none('Every kind is hidden.')}
          {/if}
          <!-- One grid for all rows, so the columns line up; each row is a
               subgrid, so it can still be hovered and focused as a whole. -->
          <div class="grid grid-cols-[minmax(3rem,max-content)_minmax(0,1fr)_auto_auto] gap-x-3">
            {#each names.slice(0, limit) as n, i (i)}
              <div
                class="cy-row col-span-full grid grid-cols-subgrid items-baseline px-3 py-0.5"
                role="button"
                tabindex="-1"
                data-row
                {...rowEvents(n)}
              >
                <span class="air-{n.kind} max-w-40 truncate font-mono">{playground.map.slice(n.start, n.end)}</span>
                <span class="[overflow-wrap:anywhere]">{n.label}</span>
                <span class="text-muted-foreground font-mono tabular-nums">{lineCol(n)}</span>
                {#if n.target}
                  <button
                    class="cy-link focus-visible:ring-ring/60 flex items-center rounded font-mono tabular-nums outline-none focus-visible:ring-2"
                    tabindex="-1"
                    data-definition
                    title="Go to the definition, at {lineCol(n.target)}"
                    aria-label="Go to the definition, at {lineCol(n.target)}"
                    {...definitionEvents(n, n.target)}
                  >
                    <ArrowUpRight class="size-3" />{lineCol(n.target)}
                  </button>
                {:else}
                  <span></span>
                {/if}
              </div>
            {/each}
          </div>
          {#if names.length > limit}
            <button
              class="text-muted-foreground hover:text-foreground w-full py-2 hover:underline"
              onclick={() => (limit += ROWS_PER_PAGE)}
            >
              Show {Math.min(ROWS_PER_PAGE, names.length - limit).toLocaleString('en-US')} more of {(
                names.length - limit
              ).toLocaleString('en-US')}
            </button>
          {/if}
        {/if}
      {/snippet}

      {#snippet typeRows()}
        {#if air.signatures.length === 0 && air.expansions.length === 0}
          {@render none('There are no items or type-building calls in this source.')}
        {:else}
          <div class="grid grid-cols-[minmax(3rem,max-content)_minmax(0,1fr)_auto] gap-x-3">
            {#each air.signatures as s, i (i)}
              <div
                class="cy-row col-span-full grid grid-cols-subgrid items-baseline px-3 py-0.5"
                role="button"
                tabindex="-1"
                data-row
                {...rowEvents(s)}
              >
                <span class="air-item max-w-40 truncate font-mono"
                  ><span class="text-muted-foreground">{s.kind}</span> {s.name}</span
                >
                <span class="font-mono [overflow-wrap:anywhere]">{s.text}</span>
                <span class="text-muted-foreground font-mono tabular-nums">{lineCol(s)}</span>
              </div>
            {/each}
          </div>
          {#if air.expansions.length > 0}
            <h4 class="text-muted-foreground px-3 pt-2 pb-1 text-[0.7rem] font-medium tracking-wide uppercase">
              Calls expand to
            </h4>
            <div class="grid grid-cols-[minmax(3rem,max-content)_minmax(0,1fr)_auto] gap-x-3">
              {#each air.expansions as e, i (i)}
                <div
                  class="cy-row col-span-full grid grid-cols-subgrid items-baseline px-3 py-0.5"
                  role="button"
                  tabindex="-1"
                  data-row
                  {...rowEvents(e)}
                >
                  <span class="air-type max-w-56 truncate font-mono">{e.call}</span>
                  <span class="font-mono [overflow-wrap:anywhere]">{e.result}</span>
                  <span class="text-muted-foreground font-mono tabular-nums">{lineCol(e)}</span>
                </div>
              {/each}
            </div>
          {/if}
        {/if}
      {/snippet}

      {#snippet lang()}
        {#if air.lang.length === 0}
          {@render none('There are no lang items.')}
        {:else}
          <dl class="grid grid-cols-[max-content_minmax(0,1fr)] gap-x-3 gap-y-0.5 px-3 font-mono">
            {#each air.lang as l (l.item)}
              <dt class="hir-lang">&lt;lang {l.item}&gt;</dt>
              <dd class="[overflow-wrap:anywhere] {l.target ? '' : 'text-destructive'}">{l.target ?? 'not bound'}</dd>
            {/each}
          </dl>
        {/if}
      {/snippet}

      {@render section('problems', 'Problems', String(air.errors.length), problemCount ? 'error' : warningCount ? 'warning' : 'muted', problems)}
      {@render section(
        'names',
        'Resolved names',
        names.length === air.names.length ? String(air.names.length) : `${names.length} of ${air.names.length}`,
        'muted',
        nameRows,
      )}
      {@render section(
        'types',
        'Types',
        `${air.signatures.length} · ${air.expansions.length}`,
        'muted',
        typeRows,
      )}
      {@render section(
        'lang',
        'Lang items in core',
        `${boundLang} of ${air.lang.length}`,
        boundLang < air.lang.length ? 'error' : 'muted',
        lang,
      )}
    </div>
  </div>
{/if}
