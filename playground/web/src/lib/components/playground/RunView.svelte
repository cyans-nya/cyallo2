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
  import { playground, WORK_LIMITS } from '$lib/state.svelte'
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
      <DropdownMenu.Root>
        <DropdownMenu.Trigger
          class={cn(buttonVariants({ variant: 'ghost', size: 'xs' }), 'shrink-0 gap-1')}
          title="Maximum interpreter work before stopping"
          aria-label="Work limit: {playground.workLimit.label}"
        >
          <span>Limit {playground.workLimit.label}</span>
          <ChevronDown class="text-muted-foreground size-3.5" />
        </DropdownMenu.Trigger>
        <DropdownMenu.Content align="start" class="w-52">
          <DropdownMenu.Label>Work limit</DropdownMenu.Label>
          <DropdownMenu.RadioGroup
            value={playground.workLimit.label}
            onValueChange={(v) => {
              const limit = WORK_LIMITS.find((l) => l.label === v)
              if (limit) playground.setWorkLimit(limit)
            }}
          >
            {#each WORK_LIMITS as limit (limit.label)}
              <DropdownMenu.RadioItem value={limit.label} closeOnSelect>
                <span class="font-mono font-medium">{limit.label}</span>
                <span class="text-muted-foreground ml-auto tabular-nums">{limit.time}</span>
              </DropdownMenu.RadioItem>
            {/each}
          </DropdownMenu.RadioGroup>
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
