<script lang="ts">
  import { CheckCircle2, CircleAlert, Keyboard, LoaderCircle, TriangleAlert } from '@lucide/svelte'
  import { count } from '$lib/output'
  import { entryLabel } from '$lib/sample'
  import { playground } from '$lib/state.svelte'

  let { onOpenShortcuts }: { onOpenShortcuts: () => void } = $props()

  const report = $derived(playground.report)
  const problemCounts = $derived(playground.problemCounts)
  const tokenCount = $derived(report ? report.tokens.filter((t) => !t.trivia).length : 0)
  const cursorPos = $derived(playground.map.lineCol(playground.cursor))
</script>

<footer
  class="bg-surface text-muted-foreground flex h-7.5 shrink-0 items-center gap-2 border-t px-3 text-[11px] select-none sm:px-3.5"
  aria-label="Playground status"
>
  {#if report}
    <button
      type="button"
      class="hover:bg-accent/70 hover:text-foreground focus-visible:ring-ring/60 inline-flex h-5 cursor-pointer items-center gap-1.5 rounded px-1.5 transition-colors outline-none focus-visible:ring-2"
      title="Open Problems pane"
      onclick={() => playground.openProblems(null)}
    >
      {#if problemCounts.errors > 0}
        <CircleAlert class="text-destructive size-3 shrink-0" />
        <span class="cy-label text-destructive font-mono font-medium tabular-nums">
          {count(problemCounts.errors, 'error')}
        </span>
        {#if problemCounts.warnings > 0}
          <span class="cy-label text-warning font-mono tabular-nums">· {problemCounts.warnings} warn</span>
        {/if}
      {:else if problemCounts.warnings > 0}
        <TriangleAlert class="text-warning size-3 shrink-0" />
        <span class="cy-label text-warning font-mono font-medium tabular-nums">
          {count(problemCounts.warnings, 'warning')}
        </span>
      {:else}
        <CheckCircle2 class="text-success size-3 shrink-0" />
        <span class="cy-label text-foreground/80">No problems</span>
      {/if}
    </button>
  {:else if !playground.error}
    <span class="inline-flex items-center gap-1.5 px-1" role="status">
      <LoaderCircle class="size-3 animate-spin" />
      <span class="cy-label">Loading WASM…</span>
    </span>
  {/if}

  <span class="bg-border hidden h-3 w-px sm:inline-block" aria-hidden="true"></span>
  <span class="cy-label hidden font-mono sm:inline" title="Current parse mode">{entryLabel(playground.entry)}</span>

  <div class="ml-auto flex items-center gap-2 font-mono tabular-nums sm:gap-3">
    <span class="cy-label" title="Cursor line, column and UTF-8 byte offset">
      Ln {cursorPos.line}, Col {cursorPos.col}
      <span class="hidden opacity-60 md:inline"> · {playground.cursor}B</span>
    </span>

    {#if report}
      <span class="bg-border hidden h-3 w-px sm:inline-block" aria-hidden="true"></span>
      <span class="cy-label hidden sm:inline" title="Non-trivia tokens">{count(tokenCount, 'token')}</span>
      <span class="cy-label hidden lg:inline" title="Time to lex, parse, lower and analyze">
        {playground.millis.toFixed(2)} ms
      </span>
    {/if}

    <span class="bg-border hidden h-3 w-px sm:inline-block" aria-hidden="true"></span>
    <button
      type="button"
      class="hover:bg-accent/70 hover:text-foreground focus-visible:ring-ring/60 hidden h-5 cursor-pointer items-center gap-1 rounded px-1.5 font-sans transition-colors outline-none focus-visible:ring-2 sm:inline-flex"
      title="Keyboard shortcuts (?)"
      onclick={onOpenShortcuts}
    >
      <Keyboard class="size-3" />
      <span class="cy-label hidden md:inline">Shortcuts</span>
    </button>
  </div>
</footer>
