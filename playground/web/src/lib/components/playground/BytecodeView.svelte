<script lang="ts">
  import type { Snippet } from 'svelte'
  import { SvelteSet } from 'svelte/reactivity'
  import { ChevronDown, CircleAlert } from '@lucide/svelte'
  import type { BytecodeFunction } from '$lib/analysis'
  import { rowKeys } from '$lib/keyboard'
  import type { ByteRange } from '$lib/offsets'
  import { count } from '$lib/output'
  import { entryLabel } from '$lib/sample'
  import { playground } from '$lib/state.svelte'
  import EmptyState from './EmptyState.svelte'
  import PaneToolbar from './PaneToolbar.svelte'

  const bytecode = $derived(playground.report?.bytecode ?? null)
  const kindLabel = $derived(entryLabel(playground.entry))

  /** Folded sections: `unlowered`, or a function by its name. */
  const closed = new SvelteSet<string>()

  /** One piece of a function's text, and the class that colours it. */
  type Piece = { text: string; cls: string }

  /** One instruction line: its offset, its mnemonic, and its operands. */
  const LINE = /^(\s+)(\d{4})(\s+)(\S+)(.*)$/
  /** Registers and jump targets inside the operands. */
  const OPERAND = /\b(r\d+)\b|(->\s*\d{4})/g

  /** The pieces of a function's text, coloured with the classes `app.css`
   *  gives the AIR names: offsets and targets as items, mnemonics as lang
   *  items, registers as locals. */
  function pieces(text: string): Piece[] {
    const out: Piece[] = []
    for (const line of text.split('\n')) {
      const m = LINE.exec(line)
      if (!m) {
        out.push({ text: `${line}\n`, cls: '' })
        continue
      }
      out.push({ text: m[1], cls: '' })
      out.push({ text: m[2], cls: 'text-muted-foreground' })
      out.push({ text: m[3], cls: '' })
      out.push({ text: m[4], cls: 'air-lang' })
      let last = 0
      const rest = m[5]
      for (const o of rest.matchAll(OPERAND)) {
        const at = o.index ?? 0
        if (at > last) out.push({ text: rest.slice(last, at), cls: '' })
        out.push({ text: o[0], cls: o[1] ? 'air-local' : 'air-item' })
        last = at + o[0].length
      }
      out.push({ text: `${rest.slice(last)}\n`, cls: '' })
    }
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

  function summary(f: BytecodeFunction): string {
    return `${count(f.size, 'byte')} · ${count(f.registers, 'register')}`
  }
</script>

{#snippet section(id: string, title: Snippet, summaryText: string, tone: 'muted' | 'error', body: Snippet)}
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
            : 'bg-muted'}">{summaryText}</span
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

{#if !bytecode}
  <EmptyState title="No bytecode for {kindLabel}">
    <p>Bytecode is shown when parsing a whole File.</p>
    <p>
      Each routine's MIR is lowered to typed, three-operand instructions over scalar registers, the code the interpreter
      runs.
    </p>
  </EmptyState>
{:else}
  <div class="flex h-full flex-col">
    <PaneToolbar>
      <span class="shrink-0">
        <code class="text-foreground">main.ya</code>, lowered from MIR
      </span>
      <span class="ml-auto shrink-0 tabular-nums">
        <span>{count(bytecode.functions.length, 'function')}</span>
        {#if bytecode.errors.length}<span class="text-destructive"
            >· {count(bytecode.errors.length, 'routine')} not lowered</span
          >{/if}
      </span>
    </PaneToolbar>

    <!-- svelte-ignore a11y_no_noninteractive_tabindex (a scrolling pane must take focus, so it can be scrolled and its rows reached with the keyboard) -->
    <div class="cy-pane min-h-0 flex-1 overflow-auto text-xs" tabindex="0" aria-label="Bytecode" use:rowKeys>
      {#snippet unloweredTitle()}
        <span class="tracking-wide uppercase">Not lowered yet</span>
      {/snippet}
      {#snippet unlowered()}
        {#if bytecode.errors.length === 0}
          {@render none('Every routine is lowered.')}
        {:else}
          {#each bytecode.errors as e, i (i)}
            {@const range = place(e.start, e.end)}
            {#if range}
              <div class="cy-row flex gap-2 px-3 py-1" role="button" tabindex="-1" data-row {...rowEvents(range)}>
                <CircleAlert class="text-destructive mt-0.5 size-3.5 shrink-0" aria-label="Not lowered" />
                <span class="min-w-0 flex-1 [overflow-wrap:anywhere]">{e.message}</span>
                <span class="cy-link shrink-0 font-mono tabular-nums">{lineCol(range)}</span>
              </div>
            {:else}
              <div class="flex gap-2 px-3 py-1">
                <CircleAlert class="text-destructive mt-0.5 size-3.5 shrink-0" aria-label="Not lowered" />
                <span class="min-w-0 flex-1 [overflow-wrap:anywhere]">{e.message}</span>
              </div>
            {/if}
          {/each}
        {/if}
      {/snippet}
      {@render section(
        'unlowered',
        unloweredTitle,
        String(bytecode.errors.length),
        bytecode.errors.length ? 'error' : 'muted',
        unlowered,
      )}

      {#if bytecode.functions.length === 0}
        {@render none('No routine in this source lowers yet.')}
      {/if}
      {#each bytecode.functions as f, i (i)}
        {@const range = place(f.start, f.end)}
        {#snippet title()}
          <span class="air-item truncate font-mono normal-case">{f.name}</span>
        {/snippet}
        {#snippet text()}
          {#if range}
            <div class="cy-row px-3 py-0.5" role="button" tabindex="-1" data-row {...rowEvents(range)}>
              <span class="text-muted-foreground">Written at</span>
              <span class="cy-link font-mono tabular-nums">{lineCol(range)}</span>
            </div>
          {/if}
          <pre class="overflow-x-auto px-3 py-1 font-mono leading-relaxed">{#each pieces(f.text) as p, k (k)}{#if p.cls}<span
                  class={p.cls}>{p.text}</span
                >{:else}{p.text}{/if}{/each}</pre>
        {/snippet}
        {@render section(`fn:${i}:${f.name}`, title, summary(f), 'muted', text)}
      {/each}
    </div>
  </div>
{/if}
