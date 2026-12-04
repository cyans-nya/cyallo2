<script lang="ts">
  import { ArrowRight, CircleAlert, TriangleAlert } from '@lucide/svelte'
  import { count } from '$lib/output'
  import { STAGE_LABELS, type ProblemStage } from '$lib/problems'
  import { playground } from '$lib/state.svelte'

  let {
    stage,
    errors,
    warnings = 0,
    label,
  }: {
    stage: ProblemStage
    errors: number
    warnings?: number
    label?: string
  } = $props()

  const summary = $derived.by(() => {
    if (label) return label
    const parts: string[] = []
    if (errors > 0) parts.push(`${STAGE_LABELS[stage]} ${count(errors, 'error')}`)
    if (warnings > 0) parts.push(count(warnings, 'warning'))
    return parts.join(' · ')
  })
</script>

{#if errors > 0 || warnings > 0}
  <button
    type="button"
    class="hover:bg-accent/60 focus-visible:ring-ring/60 flex shrink-0 items-center gap-2 border-b px-3 py-1.5 text-left text-xs transition-colors outline-none focus-visible:ring-2 focus-visible:ring-inset {errors >
    0
      ? 'bg-destructive/5'
      : 'bg-warning/5'}"
    onclick={() => playground.openProblems(stage)}
  >
    {#if errors > 0}
      <CircleAlert class="text-destructive size-3.5 shrink-0" />
    {:else}
      <TriangleAlert class="text-warning size-3.5 shrink-0" />
    {/if}
    <span class="min-w-0 flex-1 truncate {errors > 0 ? 'text-destructive' : 'text-warning'}">{summary}</span>
    <span class="cy-link inline-flex shrink-0 items-center gap-1 font-medium">
      View in Problems
      <ArrowRight class="size-3" />
    </span>
  </button>
{/if}
