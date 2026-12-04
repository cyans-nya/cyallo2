<script lang="ts">
  import { ArrowRight, ChevronDown, CircleAlert, LoaderCircle, Play, Square } from '@lucide/svelte'
  import { Button, buttonVariants } from '$lib/components/ui/button'
  import * as DropdownMenu from '$lib/components/ui/dropdown-menu'
  import { count } from '$lib/output'
  import { entryLabel } from '$lib/sample'
  import { playground, WORK_LIMITS } from '$lib/state.svelte'
  import { cn } from '$lib/utils'
  import EmptyState from './EmptyState.svelte'
  import PaneToolbar from './PaneToolbar.svelte'

  const run = $derived(playground.lastRun)
  const outcome = $derived(run?.outcome ?? null)
  const running = $derived(playground.running)
  /** The source changed since the last run. */
  const stale = $derived(run !== null && run.source !== playground.source)
  const kindLabel = $derived(entryLabel(playground.entry))

  const STATUS = {
    returned: 'Returned',
    stopped: 'Stopped',
    not_run: 'Not run',
  } as const
</script>

{#if playground.entry !== 'file'}
  <EmptyState title="Nothing to run for {kindLabel}">
    <p>A whole File is run from its <code>main</code>.</p>
  </EmptyState>
{:else}
  <div class="flex h-full flex-col">
    <PaneToolbar>
      {#if running}
        <Button size="xs" variant="destructive" onclick={() => playground.stopRun()}>
          <Square />
          Stop
        </Button>
      {:else}
        <Button size="xs" onclick={() => playground.runMain()}>
          <Play />
          Run
        </Button>
      {/if}
      <span class="shrink-0">
        <code class="text-foreground">main</code> on the interpreter
      </span>
      <DropdownMenu.Root>
        <DropdownMenu.Trigger
          class={cn(buttonVariants({ variant: 'ghost', size: 'xs' }), 'shrink-0')}
          title="The most work a run may do before it stops"
          aria-label="Work limit: {playground.workLimit.label}"
        >
          Limit {playground.workLimit.label}
          <ChevronDown class="text-muted-foreground" />
        </DropdownMenu.Trigger>
        <DropdownMenu.Content align="start" class="w-64">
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
                <span class="font-mono">{limit.label}</span>
                <span class="text-muted-foreground ml-auto text-xs">{limit.time}</span>
              </DropdownMenu.RadioItem>
            {/each}
          </DropdownMenu.RadioGroup>
        </DropdownMenu.Content>
      </DropdownMenu.Root>
      {#if run}
        <span class="ml-auto shrink-0 tabular-nums">
          {#if stale}<span>edited since ·</span>{/if}
          {#if running}
            <span>running…</span>
          {:else}
            <span>{run.millis.toFixed(1)} ms</span>
          {/if}
          {#if outcome?.interrupts !== null && outcome?.interrupts !== undefined}
            <span>· {count(outcome.interrupts, 'interrupt')}</span>
          {/if}
        </span>
      {/if}
    </PaneToolbar>

    {#if !run}
      <EmptyState title="Not run yet">
        <p>
          Run checks the source and calls <code>main</code>, a <code>proc</code> with no parameters, on the interpreter. It
          shows what the program prints with <code>debug::print</code> and <code>debug::println</code> as it runs, and what
          <code>main</code> returns. A run can be stopped, and one that goes on too long stops by itself.
        </p>
      </EmptyState>
    {:else}
      <div class="min-h-0 flex-1 space-y-2 overflow-auto p-3 text-sm {stale ? 'opacity-60' : ''}">
        {#if run.printed}
          <p class="text-muted-foreground text-xs font-medium tracking-wide uppercase">Printed</p>
          <pre
            class="bg-muted overflow-x-auto rounded px-3 py-2 font-mono whitespace-pre-wrap [overflow-wrap:anywhere]">{run.printed}</pre>
          {#if run.cut}
            <p class="text-muted-foreground text-xs">It printed more than is shown here.</p>
          {/if}
        {/if}
        {#if !outcome}
          <p class="text-muted-foreground flex items-center gap-2 text-xs font-medium tracking-wide uppercase">
            <LoaderCircle class="size-3.5 animate-spin" />
            Running
          </p>
        {:else}
          <p
            class="text-xs font-medium tracking-wide uppercase {outcome.status === 'returned'
              ? 'text-muted-foreground'
              : 'text-destructive'}"
          >
            {STATUS[outcome.status]}
          </p>
          {#if outcome.value !== null}
            <pre class="bg-muted overflow-x-auto rounded px-3 py-2 font-mono">{outcome.value}</pre>
          {:else if outcome.type !== null}
            <p class="text-muted-foreground">
              <code>main</code> returned a <code class="text-foreground">{outcome.type}</code>, which isn't shown yet.
            </p>
          {/if}
          {#if outcome.message !== null}
            <p class="flex gap-2">
              <CircleAlert class="text-destructive mt-0.5 size-4 shrink-0" />
              <span class="min-w-0 font-mono text-xs whitespace-pre-wrap [overflow-wrap:anywhere]">{outcome.message}</span>
            </p>
          {/if}
          {#if outcome.status === 'not_run' && playground.problemCounts.errors > 0}
            <button
              type="button"
              class="cy-link inline-flex items-center gap-1 text-xs font-medium"
              onclick={() => playground.openProblems(null)}
            >
              View {count(playground.problemCounts.errors, 'error')} in Problems
              <ArrowRight class="size-3" />
            </button>
          {/if}
        {/if}
      </div>
    {/if}
  </div>
{/if}
