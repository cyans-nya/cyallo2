<script lang="ts">
  import {
    ArrowRight,
    Check,
    CheckCircle2,
    ChevronDown,
    CircleAlert,
    Copy,
    LoaderCircle,
    Play,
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
    <p>A whole File is run from its <code>main</code>.</p>
  </EmptyState>
{:else}
  <div class="flex h-full flex-col">
    <PaneToolbar>
      {#if runningSlow}
        <Button size="xs" variant="destructive" onclick={() => playground.stopRun()}>
          <Square class="size-3" />
          Stop
        </Button>
      {:else}
        <Button
          size="xs"
          variant={!run || stale ? 'default' : 'outline'}
          onclick={() => playground.runMain()}
          title="Run main (⌘/Ctrl+Enter)"
        >
          <Play class="size-3" />
          {run ? 'Re-run' : 'Run'}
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
          <span>
            Limit: {playground.workLimit.label}{#if playground.workLimit.budget}
              <span class="text-muted-foreground font-mono"> ({playground.workLimit.budget})</span>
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
          {#if stale}
            <span class="text-muted-foreground mr-1 hidden text-xs sm:inline">Edited since last run</span>
          {/if}
          {#if run.printed || outcome?.value}
            <Button variant="ghost" size="xs" onclick={copyOutput} title="Copy output">
              {#if copied}<Check class="size-3.5" /> Copied{:else}<Copy class="size-3.5" /> Copy{/if}
            </Button>
          {/if}
          {#if !running}
            <Button variant="ghost" size="xs" onclick={() => playground.clearRun()} title="Clear output">
              <Trash2 class="size-3.5" />
            </Button>
          {/if}
        </div>
      {/if}
    </PaneToolbar>

    {#if !run}
      <EmptyState title="Ready to run">
        <p>
          Checks the file and calls <code>main</code> on the interpreter, streaming output from
          <code>debug::print</code> and <code>debug::println</code>.
        </p>
      </EmptyState>
    {:else}
      <div
        bind:this={consoleEl}
        class="flex min-h-0 flex-1 flex-col overflow-auto {stale ? 'opacity-65' : ''}"
      >
        {#if run.printed}
          <pre
            class="px-4 py-3 font-mono text-[13px] leading-relaxed whitespace-pre-wrap [overflow-wrap:anywhere]">{run.printed}</pre>
          {#if run.cut}
            <p class="text-muted-foreground px-4 pb-2 text-xs">Output truncated at 256 KB.</p>
          {/if}
        {:else if !running && outcome?.status === 'returned' && outcome.value === '()'}
          <p class="text-muted-foreground px-4 py-3 text-xs">Program produced no output.</p>
        {/if}

        <div class="px-4 py-3 {run.printed ? 'border-t' : ''}">
          {#if !outcome}
            {#if runningSlow}
              <div class="text-muted-foreground flex items-center gap-2 text-xs">
                <LoaderCircle class="size-3.5 animate-spin" />
                <span>Running…</span>
              </div>
            {/if}
          {:else if outcome.status === 'returned'}
            <div class="flex flex-wrap items-center gap-x-2.5 gap-y-1 text-xs">
              <span class="text-foreground inline-flex items-center gap-1.5 font-medium">
                <CheckCircle2 class="text-muted-foreground size-3.5 shrink-0" />
                <span>Returned</span>
                {#if outcome.value !== null}
                  <code class="bg-muted rounded px-1.5 py-0.5 font-mono font-normal">{outcome.value}</code>
                {:else if outcome.type !== null}
                  <span class="text-muted-foreground font-normal">
                    value of type <code class="text-foreground font-mono">{outcome.type}</code>
                  </span>
                {/if}
              </span>
              <span class="text-muted-foreground ml-auto inline-flex items-center gap-2 font-mono tabular-nums">
                <span>{run.millis.toFixed(1)} ms</span>
                {#if outcome.interrupts !== null && outcome.interrupts !== undefined}
                  <span title="Interpreter work-budget refills (a measure of work done)">
                    · {count(outcome.interrupts, 'budget tick')}
                  </span>
                {/if}
              </span>
            </div>
          {:else}
            <div class="space-y-2">
              <div class="flex items-start gap-2 text-xs">
                <CircleAlert class="text-destructive mt-0.5 size-4 shrink-0" />
                <div class="min-w-0 flex-1 space-y-1">
                  <div class="flex items-center gap-2">
                    <span class="text-destructive font-medium">
                      {outcome.status === 'stopped' ? 'Stopped' : 'Not run'}
                    </span>
                    <span class="text-muted-foreground font-mono tabular-nums">{run.millis.toFixed(1)} ms</span>
                  </div>
                  {#if outcome.message !== null}
                    <p class="font-mono whitespace-pre-wrap [overflow-wrap:anywhere]">{outcome.message}</p>
                  {/if}
                </div>
              </div>
              {#if outcome.status === 'not_run' && playground.problemCounts.errors > 0}
                <button
                  type="button"
                  class="cy-link inline-flex cursor-pointer items-center gap-1 pl-6 text-xs font-medium"
                  onclick={() => playground.openProblems(null)}
                >
                  View {count(playground.problemCounts.errors, 'error')} in Problems
                  <ArrowRight class="size-3" />
                </button>
              {/if}
            </div>
          {/if}
        </div>
      </div>
    {/if}
  </div>
{/if}
