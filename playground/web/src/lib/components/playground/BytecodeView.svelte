<script lang="ts">
  import { tick } from 'svelte'
  import { SvelteSet } from 'svelte/reactivity'
  import {
    ArrowRight,
    ArrowUpRight,
    Check,
    ChevronDown,
    ChevronsDownUp,
    ChevronsUpDown,
    Copy,
  } from '@lucide/svelte'
  import { Button } from '$lib/components/ui/button'
  import type { BytecodeFunction } from '$lib/analysis'
  import type { ByteRange } from '$lib/offsets'
  import { count } from '$lib/output'
  import { isNotBuiltError } from '$lib/problems'
  import { entryLabel } from '$lib/sample'
  import { playground } from '$lib/state.svelte'
  import EmptyState from './EmptyState.svelte'
  import PaneToolbar from './PaneToolbar.svelte'
  import StageProblemBanner from './StageProblemBanner.svelte'

  const COPIED_MS = 1500
  const FLASH_MS = 900

  const bytecode = $derived(playground.report?.bytecode ?? null)
  const kindLabel = $derived(entryLabel(playground.entry))

  const realErrors = $derived(bytecode ? bytecode.errors.filter((e) => !isNotBuiltError(e.message)) : [])
  const skippedDueToErrors = $derived(
    bytecode !== null &&
      bytecode.functions.length === 0 &&
      bytecode.errors.length > 0 &&
      realErrors.length === 0,
  )
  const totalBytes = $derived(bytecode?.functions.reduce((sum, f) => sum + f.size, 0) ?? 0)

  /** Each function's key, by name, for resolving the callee of a `br.call`. */
  const functionKeys = $derived.by(() => {
    const keys = new Map<string, string>()
    bytecode?.functions.forEach((f, i) => {
      if (!keys.has(f.name)) keys.set(f.name, fnKey(i, f.name))
    })
    return keys
  })

  /** Folded function ids. */
  const closed = new SvelteSet<string>()
  const allClosed = $derived(
    bytecode !== null &&
      bytecode.functions.length > 0 &&
      bytecode.functions.every((f, i) => closed.has(fnKey(i, f.name))),
  )

  /** Currently hovered jump target: `<fnKey>:<offset>`. */
  let hoveredTarget = $state<string | null>(null)
  /** Recently jumped-to instruction: `<fnKey>:<offset>`. */
  let flashedTarget = $state<string | null>(null)
  let flashTimer: ReturnType<typeof setTimeout> | undefined
  /** Function key that was just copied. */
  let copiedKey = $state<string | null>(null)
  let copyTimer: ReturnType<typeof setTimeout> | undefined

  interface OperandPiece {
    text: string
    cls: string
    target?: string
    /** The routine a `br.call` calls, by name. */
    callee?: string
  }

  interface Instruction {
    offset: string
    mnemonic: string
    mnemonicCls: string
    operands: OperandPiece[]
  }

  interface ParsedFunction {
    meta: string[]
    insns: Instruction[]
  }

  const HEADER_RE = /^fn\s+\S+\s+\(([^)]+)\)/
  const LINE_RE = /^\s*(\d{4}|\?\?\?\?)\s+(\S+)(?:\s+(.*))?$/
  const OPERAND_RE = /(->\s*(\d{4}))|\b(r\d+)\b|\b(k\d+\([^)]*\))|\b(\d{4})\b(?=[,\]]|$)|\b(-?\d+)\b/g

  function fnKey(index: number, name: string): string {
    return `fn:${index}:${name}`
  }

  function mnemonicClass(mnemonic: string): string {
    if (mnemonic.startsWith('br.call') || mnemonic.startsWith('call')) return 'air-lang font-medium'
    if (mnemonic.startsWith('br') || mnemonic === 'ret' || mnemonic === 'trap' || mnemonic.startsWith('switch'))
      return 'tok-Keyword font-medium'
    if (
      mnemonic.startsWith('move') ||
      mnemonic.startsWith('load') ||
      mnemonic.startsWith('store') ||
      mnemonic.startsWith('addr') ||
      mnemonic.startsWith('alloc') ||
      mnemonic.startsWith('copy')
    )
      return 'tok-Operator font-medium'
    return 'text-foreground font-medium'
  }

  function parseOperands(raw: string): OperandPiece[] {
    if (!raw) return []
    const out: OperandPiece[] = []
    let last = 0
    for (const m of raw.matchAll(OPERAND_RE)) {
      const at = m.index ?? 0
      if (at > last) out.push({ text: raw.slice(last, at), cls: '' })
      if (m[1] && m[2]) {
        out.push({ text: m[1], cls: 'cy-link', target: m[2] })
      } else if (m[3]) {
        out.push({ text: m[3], cls: 'air-local' })
      } else if (m[4]) {
        out.push({ text: m[4], cls: 'tok-Number' })
      } else if (m[5]) {
        out.push({ text: m[5], cls: 'cy-link', target: m[5] })
      } else if (m[6]) {
        out.push({ text: m[6], cls: 'tok-Number' })
      }
      last = at + m[0].length
    }
    if (last < raw.length) out.push({ text: raw.slice(last), cls: '' })
    return out
  }

  function parseFunction(f: BytecodeFunction): ParsedFunction {
    const lines = f.text.split('\n')
    const meta: string[] = []
    const headerMatch = lines[0] ? HEADER_RE.exec(lines[0]) : null
    if (headerMatch) {
      for (const part of headerMatch[1].split(',')) {
        const trimmed = part.trim()
        if (trimmed) meta.push(trimmed)
      }
    }
    const insns: Instruction[] = []
    for (const line of lines.slice(headerMatch ? 1 : 0)) {
      if (!line.trim()) continue
      const m = LINE_RE.exec(line)
      if (!m) continue
      const offset = m[1]
      const mnemonic = m[2]
      const rest = (m[3] ?? '').trim()
      // A `br.call` names its callee first, then its window register; the name
      // may hold commas (`f[i64, u8]`), so split at the last one.
      const call = mnemonic === 'br.call' ? /^(.*), (r\d+)$/.exec(rest) : null
      const operands = call
        ? [{ text: call[1], cls: '', callee: call[1] }, ...parseOperands(rest.slice(call[1].length))]
        : parseOperands(rest)
      insns.push({
        offset,
        mnemonic,
        mnemonicCls: mnemonicClass(mnemonic),
        operands,
      })
    }
    return { meta, insns }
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

  function toggleAll() {
    if (!bytecode) return
    if (allClosed) {
      closed.clear()
    } else {
      for (let i = 0; i < bytecode.functions.length; i++) {
        closed.add(fnKey(i, bytecode.functions[i].name))
      }
    }
  }

  function jumpToTarget(key: string, offset: string) {
    const id = `${key}:${offset}`
    flashedTarget = id
    clearTimeout(flashTimer)
    flashTimer = setTimeout(() => {
      if (flashedTarget === id) flashedTarget = null
    }, FLASH_MS)
    const el = document.querySelector<HTMLElement>(`[data-bc-insn="${CSS.escape(id)}"]`)
    el?.scrollIntoView({ block: 'nearest', behavior: 'smooth' })
  }

  async function jumpToFunction(name: string) {
    const key = functionKeys.get(name)
    if (!key) return
    closed.delete(key)
    await tick()
    document
      .querySelector<HTMLElement>(`[data-bc-fn="${CSS.escape(key)}"]`)
      ?.scrollIntoView({ block: 'start', behavior: 'smooth' })
  }

  async function copyFn(key: string, text: string) {
    try {
      await navigator.clipboard.writeText(text)
      copiedKey = key
      clearTimeout(copyTimer)
      copyTimer = setTimeout(() => {
        if (copiedKey === key) copiedKey = null
      }, COPIED_MS)
    } catch {
      // Clipboard unavailable.
    }
  }
</script>

{#if !bytecode}
  <EmptyState title="No bytecode for {kindLabel}">
    <p>Bytecode is shown when parsing a whole File.</p>
    <p>
      Each routine's MIR is lowered to typed, three-operand instructions over scalar registers, the code the interpreter
      runs.
    </p>
  </EmptyState>
{:else if skippedDueToErrors}
  <EmptyState title="Bytecode not built">
    <p>Bytecode lowering is skipped while earlier compiler stages have errors.</p>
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
      {#if bytecode.functions.length > 1}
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
        <span class="shrink-0">Lowered from MIR</span>
      {/if}
      <span class="ml-auto shrink-0 tabular-nums">
        <span>{count(bytecode.functions.length, 'function')}</span>
        {#if totalBytes > 0}
          <span class="hidden sm:inline"> · {count(totalBytes, 'byte')}</span>
        {/if}
      </span>
    </PaneToolbar>

    <StageProblemBanner
      stage="bytecode"
      errors={realErrors.length}
      label={realErrors.length ? `${count(realErrors.length, 'routine')} not lowered` : undefined}
    />

    <!-- svelte-ignore a11y_no_noninteractive_tabindex (a scrolling pane must take focus, so it can be scrolled) -->
    <div class="cy-pane min-h-0 flex-1 overflow-auto text-xs" tabindex="0" aria-label="Bytecode">
      {#if bytecode.functions.length === 0}
        <p class="text-muted-foreground px-3 py-3 text-xs">No routine in this source lowers yet.</p>
      {/if}
      {#each bytecode.functions as f, i (i)}
        {const key = $derived(fnKey(i, f.name))}
        {const open = $derived(!closed.has(key))}
        {const range = $derived(place(f.start, f.end))}
        {const parsed = $derived(parseFunction(f))}
        <section class="border-b last:border-b-0" data-bc-fn={key}>
          <div class="bg-background sticky top-0 z-10 flex items-center gap-1.5 border-b border-transparent px-3 py-2 {open ? 'border-border/50' : ''}">
            <button
              type="button"
              class="text-muted-foreground hover:text-foreground focus-visible:ring-ring/60 flex min-w-0 flex-1 cursor-pointer items-center gap-1.5 text-left font-medium outline-none focus-visible:ring-2"
              aria-expanded={open}
              onclick={() => toggle(key)}
            >
              <ChevronDown class="size-3.5 shrink-0 transition-transform {open ? '' : '-rotate-90'}" />
              <span class="air-item truncate font-mono">{f.name}</span>
            </button>

            {#if range}
              <button
                type="button"
                class="cy-link focus-visible:ring-ring/60 inline-flex shrink-0 cursor-pointer items-center gap-0.5 rounded px-1 py-0.5 font-mono tabular-nums outline-none focus-visible:ring-2"
                title="Jump to definition at {lineCol(range)}"
                onmouseenter={() => (playground.hover = range)}
                onmouseleave={() => (playground.hover = null)}
                onclick={() => playground.selectInEditor(range)}
              >
                {lineCol(range)}<ArrowUpRight class="size-3" />
              </button>
            {/if}

            <span class="bg-muted text-muted-foreground shrink-0 rounded px-1.5 py-0.5 font-mono tabular-nums">
              {count(parsed.insns.length, 'instruction')} · {count(f.size, 'byte')}
            </span>

            <button
              type="button"
              class="text-muted-foreground hover:text-foreground hover:bg-accent focus-visible:ring-ring/60 inline-flex size-6 shrink-0 cursor-pointer items-center justify-center rounded outline-none focus-visible:ring-2"
              title="Copy disassembly"
              aria-label="Copy disassembly for {f.name}"
              onclick={() => copyFn(key, f.text)}
            >
              {#if copiedKey === key}
                <Check class="size-3" />
              {:else}
                <Copy class="size-3" />
              {/if}
            </button>
          </div>

          {#if open}
            {#if parsed.meta.length > 0}
              <div class="text-muted-foreground flex flex-wrap gap-1.5 px-3 pt-1.5 pb-1 font-mono text-[11px]">
                {#each parsed.meta as item (item)}
                  <span class="bg-muted/60 rounded px-1.5 py-0.5">{item}</span>
                {/each}
              </div>
            {/if}
            <div class="overflow-x-auto py-1 font-mono leading-relaxed">
              {#each parsed.insns as insn, j (j)}
                {const insnId = $derived(`${key}:${insn.offset}`)}
                {const highlighted = $derived(hoveredTarget === insnId || flashedTarget === insnId)}
                <div
                  data-bc-insn={insnId}
                  class="grid grid-cols-[3.25rem_minmax(9rem,max-content)_minmax(0,1fr)] items-baseline gap-x-3 px-3 py-0.5 transition-colors {highlighted
                    ? 'bg-accent ring-ring/40 ring-1 ring-inset'
                    : 'hover:bg-accent/40'}"
                >
                  <span class="text-muted-foreground select-none tabular-nums">{insn.offset}</span>
                  <span class={insn.mnemonicCls}>{insn.mnemonic}</span>
                  <span class="whitespace-pre"
                    >{#each insn.operands as op, k (k)}{#if op.target}<button
                          type="button"
                          class="cy-link bg-accent/50 hover:bg-accent inline cursor-pointer rounded px-1 font-mono"
                          title="Jump to offset {op.target}"
                          onmouseenter={() => (hoveredTarget = `${key}:${op.target}`)}
                          onmouseleave={() => {
                            if (hoveredTarget === `${key}:${op.target}`) hoveredTarget = null
                          }}
                          onclick={() => jumpToTarget(key, op.target!)}>{op.text}</button
                        >{:else if op.callee && functionKeys.has(op.callee)}<button
                          type="button"
                          class="cy-link bg-accent/50 hover:bg-accent inline cursor-pointer rounded px-1 font-mono"
                          title="Jump to {op.callee}"
                          onclick={() => jumpToFunction(op.callee!)}>{op.text}</button
                        >{:else if op.cls}<span class={op.cls}>{op.text}</span>{:else}{op.text}{/if}{/each}</span
                  >
                </div>
              {/each}
            </div>
          {/if}
        </section>
      {/each}
    </div>
  </div>
{/if}
