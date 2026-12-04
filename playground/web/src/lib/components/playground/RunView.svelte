<script lang="ts">
  import { CircleAlert, Play } from '@lucide/svelte'
  import { Button } from '$lib/components/ui/button'
  import { count } from '$lib/output'
  import { entryLabel } from '$lib/sample'
  import { playground } from '$lib/state.svelte'
  import EmptyState from './EmptyState.svelte'
  import PaneToolbar from './PaneToolbar.svelte'

  const run = $derived(playground.lastRun)
  const outcome = $derived(run?.outcome ?? null)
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
      <Button size="xs" onclick={() => playground.runMain()}>
        <Play />
        Run
      </Button>
      <span class="shrink-0">
        <code class="text-foreground">main</code> on the interpreter
      </span>
      {#if run}
        <span class="ml-auto shrink-0 tabular-nums">
          {#if stale}<span>edited since ·</span>{/if}
          <span>{run.millis.toFixed(1)} ms</span>
          {#if outcome?.interrupts !== null && outcome?.interrupts !== undefined}
            <span>· {count(outcome.interrupts, 'interrupt')}</span>
          {/if}
        </span>
      {/if}
    </PaneToolbar>

    {#if !outcome}
      <EmptyState title="Not run yet">
        <p>
          Run checks the source and calls <code>main</code>, a <code>proc</code> with no parameters, on the interpreter. It
          shows what <code>main</code> returns, since there is no output to print to yet. A run that goes on too long is
          stopped.
        </p>
      </EmptyState>
    {:else}
      <div class="min-h-0 flex-1 space-y-2 overflow-auto p-3 text-sm {stale ? 'opacity-60' : ''}">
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
      </div>
    {/if}
  </div>
{/if}
