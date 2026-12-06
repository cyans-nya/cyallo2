<script lang="ts">
  import {
    ArrowRight,
    Check,
    CheckCircle2,
    ChevronDown,
    CircleAlert,
    Command,
    Copy,
    CornerDownLeft,
    LoaderCircle,
    Play,
    RotateCw,
    Square,
    Trash2,
  } from '@lucide/svelte'
  import { Button, buttonVariants } from '$lib/components/ui/button'
  import * as DropdownMenu from '$lib/components/ui/dropdown-menu'
  import { count } from '$lib/output'
  import { entryLabel } from '$lib/sample'
  import { customWorkLimit, parseWorkBudget, playground, WORK_LIMITS } from '$lib/state.svelte'
  import { cn } from '$lib/utils'
  import EmptyState from './EmptyState.svelte'
  import PaneToolbar from './PaneToolbar.svelte'

  const COPIED_MS = 1500

  const run = $derived(playground.lastRun)
  const outcome = $derived(run?.outcome ?? null)
  const running = $derived(playground.running)
  const runningSlow = $derived(playground.runningSlow)
  /** The source changed since the last run. */
  const stale = $derived(run !== null && run.source !== playground.source)
  const kindLabel = $derived(entryLabel(playground.entry))

  let consoleEl = $state<HTMLDivElement | null>(null)
  let copied = $state(false)
  let limitMenuOpen = $state(false)
  let customInput = $state(playground.workLimit.label === 'Custom' ? (playground.workLimit.budget ?? '') : '')
  let customInvalid = $state(false)

  function applyCustomLimit(e: SubmitEvent) {
    e.preventDefault()
    const parsed = parseWorkBudget(customInput)
    if (parsed === null) {
      customInvalid = true
      return
    }
    customInvalid = false
    const limit = customWorkLimit(parsed)
    playground.setWorkLimit(limit)
    customInput = limit.budget ?? ''
    limitMenuOpen = false
  }

  // Keep streamed output scrolled to the bottom while running.
  $effect(() => {
    const _len = run?.printed.length ?? 0
    if (running && consoleEl) {
      consoleEl.scrollTop = consoleEl.scrollHeight
    }
  })

  function cleanOutcomeMessage(status: string, message: string): string {
    if (status === 'not_run') {
      return message.replace(/^not run:\s*/i, '')
    }
    return message
  }

  async function copyOutput() {
    if (!run) return
    const text = run.printed || outcome?.value || outcome?.message || ''
    if (!text) return
    try {
      await navigator.clipboard.writeText(text)
      copied = true
      setTimeout(() => (copied = false), COPIED_MS)
    } catch {
      // Clipboard unavailable.
    }
  }
</script>

{#if playground.entry !== 'file'}
  <EmptyState title="Nothing to run for {kindLabel}">
    <p>Switch <strong>Parse as</strong> to <code>File</code> to execute a program's <code>main</code> procedure.</p>
  </EmptyState>
{:else}
  <div class="flex h-full flex-col">
    <PaneToolbar>
      {#if runningSlow}
        <Button size="xs" variant="destructive" onclick={() => playground.stopRun()}>
          <Square class="size-3 fill-current" />
          <span class="cy-label">Stop</span>
        </Button>
      {:else if playground.problemCounts.errors > 0}
        <button
          type="button"
          class="bg-destructive/12 text-destructive border-destructive/25 hover:bg-destructive/18 focus-visible:ring-ring inline-flex h-6 cursor-pointer items-center gap-1 rounded-md border px-2 text-xs font-medium transition-colors outline-none focus-visible:ring-2"
          onclick={() => playground.openProblems(null)}
          title="Fix compiler errors before running"
        >
          <CircleAlert class="size-3 shrink-0" />
          <span class="cy-label tabular-nums">{count(playground.problemCounts.errors, 'error')}</span>
        </button>
      {:else}
        <Button
          size="xs"
          variant={!run || stale ? 'default' : 'outline'}
          onclick={() => playground.runMain()}
          title="Run main (⌘/Ctrl+Enter)"
        >
          <Play class="size-3 fill-current" />
          <span class="cy-label">{run ? 'Re-run' : 'Run'}</span>
        </Button>
      {/if}
      <DropdownMenu.Root
        bind:open={limitMenuOpen}
        onOpenChange={(open) => {
          if (open) {
            customInput = playground.workLimit.label === 'Custom' ? (playground.workLimit.budget ?? '') : ''
            customInvalid = false
          }
        }}
      >
        <DropdownMenu.Trigger
          class={cn(buttonVariants({ variant: 'ghost', size: 'xs' }), 'shrink-0 gap-1')}
          title="Interpreter work budget before stopping"
          aria-label="Work limit: {playground.workLimit.label}"
        >
          <span class="cy-label">
            Budget: <span class="text-foreground font-medium">{playground.workLimit.label}</span>{#if playground.workLimit.budget}
              <span class="text-muted-foreground ml-1 font-mono">({playground.workLimit.budget})</span>
            {/if}
          </span>
          <ChevronDown class="text-muted-foreground size-3.5" />
        </DropdownMenu.Trigger>
        <DropdownMenu.Content align="start" class="w-56">
          <DropdownMenu.Label>Work budget</DropdownMenu.Label>
          <DropdownMenu.RadioGroup
            value={playground.workLimit.label}
            onValueChange={(v) => {
              const limit = WORK_LIMITS.find((l) => l.label === v)
              if (limit) playground.setWorkLimit(limit)
            }}
          >
            {#each WORK_LIMITS as limit (limit.label)}
              <DropdownMenu.RadioItem value={limit.label} closeOnSelect>
                <span class="font-medium">{limit.label}</span>
                {#if limit.budget}
                  <span class="text-muted-foreground ml-auto font-mono tabular-nums">{limit.budget}</span>
                {/if}
              </DropdownMenu.RadioItem>
            {/each}
          </DropdownMenu.RadioGroup>
          <DropdownMenu.Separator />
          <form class="space-y-1.5 px-2 py-1.5" onsubmit={applyCustomLimit}>
            <label for="custom-work-limit" class="text-muted-foreground block text-[11px] font-medium">
              Custom budget
            </label>
            <div class="flex items-center gap-1.5">
              <input
                id="custom-work-limit"
                type="text"
                inputmode="text"
                placeholder="e.g. 500M, 1.5G"
                bind:value={customInput}
                oninput={() => (customInvalid = false)}
                onkeydown={(e) => {
                  if (e.key !== 'Escape') e.stopPropagation()
                }}
                class="bg-background border-input placeholder:text-muted-foreground/70 focus-visible:ring-ring/60 h-7 min-w-0 flex-1 rounded-md border px-2 font-mono text-xs outline-none focus-visible:ring-2 {customInvalid
                  ? 'border-destructive'
                  : ''}"
              />
              <Button type="submit" size="xs" variant="secondary">Set</Button>
            </div>
            {#if customInvalid}
              <p class="text-destructive text-[11px]">Enter a positive number (optional K, M, G).</p>
            {/if}
          </form>
        </DropdownMenu.Content>
      </DropdownMenu.Root>

      {#if run}
        <div class="ml-auto flex shrink-0 items-center gap-1">
          {#if run.printed || outcome?.value}
            <Button variant="ghost" size="xs" onclick={copyOutput} title="Copy output">
              {#if copied}
                <Check class="text-success size-3.5" />
                <span class="cy-label">Copied</span>
              {:else}
                <Copy class="size-3.5" />
                <span class="cy-label">Copy</span>
              {/if}
            </Button>
          {/if}
          {#if !running}
            <Button variant="ghost" size="icon-xs" onclick={() => playground.clearRun()} title="Clear output">
              <Trash2 class="size-3.5" />
            </Button>
          {/if}
        </div>
      {/if}
    </PaneToolbar>

    {#if stale}
      <div class="bg-warning/8 border-warning/20 flex shrink-0 items-center justify-between gap-2 border-b px-3 py-1.5 text-xs">
        <span class="cy-label text-muted-foreground">
          {#if playground.problemCounts.errors > 0}
            Source has {count(playground.problemCounts.errors, 'error')}.
          {:else}
            Source changed since this run.
          {/if}
        </span>
        {#if playground.problemCounts.errors > 0}
          <button
            type="button"
            class="cy-link inline-flex cursor-pointer items-center gap-1 font-medium"
            onclick={() => playground.openProblems(null)}
          >
            <span class="cy-label">View in Problems</span>
            <ArrowRight class="size-3 shrink-0" />
          </button>
        {:else}
          <button
            type="button"
            class="text-foreground hover:text-brand inline-flex cursor-pointer items-center gap-1 font-medium transition-colors"
            onclick={() => playground.runMain()}
          >
            <RotateCw class="size-3 shrink-0" />
            <span class="cy-label">Re-run</span>
          </button>
        {/if}
      </div>
    {/if}

    {#if !run}
      {#if playground.problemCounts.errors > 0}
        <EmptyState title="Fix {count(playground.problemCounts.errors, 'error')} to run" tone="error">
          <p>The interpreter runs once the file compiles cleanly.</p>
          <div class="pt-2">
            <button
              type="button"
              class="bg-destructive/12 text-destructive border-destructive/25 hover:bg-destructive/18 focus-visible:ring-ring inline-flex h-8 cursor-pointer items-center gap-1.5 rounded-lg border px-3.5 text-xs font-medium transition-colors outline-none focus-visible:ring-2"
              onclick={() => playground.openProblems(null)}
            >
              <span class="cy-label">View in Problems</span>
              <ArrowRight class="size-3.5 shrink-0" />
            </button>
          </div>
        </EmptyState>
      {:else}
        <EmptyState title="Ready to run">
          <p>
            Checks the file and executes <code>main</code> in a Web Worker, streaming output from
            <code>debug::print</code> and <code>debug::println</code>.
          </p>
          <div class="pt-2">
            <button
              type="button"
              class="bg-brand text-brand-foreground hover:bg-brand/90 focus-visible:ring-ring inline-flex h-8 cursor-pointer items-center gap-2 rounded-lg pl-3 pr-1.5 text-xs font-medium shadow-xs transition-colors outline-none focus-visible:ring-2"
              onclick={() => playground.runMain()}
            >
              <Play class="size-3 shrink-0 fill-current" />
              <span class="cy-label">Run main</span>
              <kbd
                class="border-brand-foreground/25 bg-brand-foreground/10 text-brand-foreground inline-flex h-5 items-center justify-center gap-1 rounded-[5px] border px-1.5"
                aria-hidden="true"
              >
                <Command class="size-3 shrink-0 stroke-[2]" />
                <CornerDownLeft class="size-3 shrink-0 stroke-[2]" />
              </kbd>
            </button>
          </div>
        </EmptyState>
      {/if}
    {:else}
      <div
        bind:this={consoleEl}
        class="cy-scroll flex min-h-0 flex-1 flex-col overflow-auto {stale ? 'opacity-65' : ''}"
      >
        {#if run.printed}
          <pre
            class="px-4 py-3.5 font-mono text-[13px] leading-relaxed whitespace-pre-wrap [overflow-wrap:anywhere]">{run.printed}</pre>
          {#if run.cut}
            <p class="text-muted-foreground px-4 pb-2.5 text-xs">Output truncated at 256 KB.</p>
          {/if}
        {:else if !running && outcome?.status === 'returned' && outcome.value === '()'}
          <p class="text-muted-foreground px-4 py-3.5 font-mono text-xs italic">Program produced no output.</p>
        {/if}

        <div class="px-4 py-3 {run.printed ? 'border-t' : ''}">
          {#if !outcome}
            {#if runningSlow}
              <div class="text-muted-foreground flex items-center gap-2 text-xs">
                <LoaderCircle class="size-3.5 shrink-0 animate-spin" />
                <span class="cy-label">Running…</span>
              </div>
            {/if}
          {:else if outcome.status === 'returned'}
            <div class="flex flex-wrap items-center gap-x-2.5 gap-y-1 text-xs">
              <span class="text-foreground inline-flex items-center gap-1.5 font-medium">
                <CheckCircle2 class="text-success size-3.5 shrink-0" />
                <span class="cy-label">Returned</span>
                {#if outcome.value !== null}
                  <code class="bg-surface rounded px-1.5 py-0.5 font-mono text-xs font-normal">
                    {outcome.value}
                  </code>
                {:else if outcome.type !== null}
                  <span class="cy-label text-muted-foreground font-normal">
                    value of type <code class="text-foreground font-mono">{outcome.type}</code>
                  </span>
                {/if}
              </span>
              <span class="text-muted-foreground ml-auto inline-flex items-center gap-2 font-mono text-[11px] tabular-nums">
                <span class="cy-label">{run.millis.toFixed(1)} ms</span>
                {#if outcome.interrupts !== null && outcome.interrupts !== undefined}
                  <span class="cy-label" title="Interpreter work-budget refills (a measure of work done)">
                    · {count(outcome.interrupts, 'budget tick')}
                  </span>
                {/if}
              </span>
            </div>
          {:else}
            <div class="space-y-1.5 text-xs">
              <div class="flex items-center gap-2">
                <CircleAlert class="text-destructive size-3.5 shrink-0" />
                <span class="cy-label text-destructive font-medium">
                  {outcome.status === 'stopped' ? 'Stopped' : 'Not run'}
                </span>
                <span class="cy-label text-muted-foreground font-mono text-[11px] tabular-nums">
                  {run.millis.toFixed(1)} ms
                </span>
              </div>
              {#if outcome.message !== null}
                <p class="text-foreground/85 pl-5.5 font-mono text-xs leading-relaxed whitespace-pre-wrap [overflow-wrap:anywhere]">
                  {cleanOutcomeMessage(outcome.status, outcome.message)}
                </p>
              {/if}
              {#if outcome.status === 'not_run' && playground.problemCounts.errors > 0}
                <div class="pl-5.5 pt-0.5">
                  <button
                    type="button"
                    class="cy-link inline-flex cursor-pointer items-center gap-1 text-xs font-medium"
                    onclick={() => playground.openProblems(null)}
                  >
                    <span class="cy-label">View {count(playground.problemCounts.errors, 'error')} in Problems</span>
                    <ArrowRight class="size-3 shrink-0" />
                  </button>
                </div>
              {/if}
            </div>
          {/if}
        </div>
      </div>
    {/if}
  </div>
{/if}
