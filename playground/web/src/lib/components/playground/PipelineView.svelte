<script lang="ts">
  import { ChevronRight } from '@lucide/svelte'
  import { isStageAvailable, PIPELINE_STAGES, stageUnavailableReason } from '$lib/output'
  import { stageTone } from '$lib/problems'
  import { playground } from '$lib/state.svelte'
  import AirView from './AirView.svelte'
  import AstView from './AstView.svelte'
  import BytecodeView from './BytecodeView.svelte'
  import HirView from './HirView.svelte'
  import MirView from './MirView.svelte'
  import TokenTable from './TokenTable.svelte'
</script>

<div class="flex h-full flex-col">
  <div
    class="bg-surface-subtle cy-scroll flex h-9 shrink-0 items-center gap-0.5 overflow-x-auto border-b px-2 sm:px-3"
    role="tablist"
    aria-label="Compiler pipeline stages"
  >
    {#each PIPELINE_STAGES as s, i (s.value)}
      {const active = $derived(playground.stage === s.value)}
      {const available = $derived(isStageAvailable(s.value, playground.entry))}
      {const tone = $derived(available ? stageTone(playground.problems, s.problemStage) : null)}
      {#if i > 0}
        <ChevronRight class="text-muted-foreground/40 size-3 shrink-0" aria-hidden="true" />
      {/if}
      <button
        type="button"
        role="tab"
        aria-selected={active}
        title={available ? s.label : stageUnavailableReason(s.value)}
        class="cy-tab focus-visible:ring-ring/60 inline-flex h-full shrink-0 cursor-pointer items-center gap-1.5 px-2 text-xs font-medium transition-colors outline-none focus-visible:ring-2 focus-visible:ring-inset {active
          ? 'text-foreground'
          : 'text-muted-foreground hover:text-foreground'} {!available && !active ? 'opacity-40' : ''}"
        onclick={() => playground.setStage(s.value)}
      >
        <span
          class="size-1.5 shrink-0 rounded-full {tone === 'error'
            ? 'bg-destructive'
            : tone === 'warning'
              ? 'bg-warning'
              : available
                ? 'bg-success/75'
                : 'bg-muted-foreground/30'}"
          aria-hidden="true"
        ></span>
        <span class="cy-label">{s.label}</span>
      </button>
    {/each}
  </div>

  <div class="min-h-0 flex-1">
    {#if playground.stage === 'tokens'}
      <TokenTable />
    {:else if playground.stage === 'ast'}
      <AstView />
    {:else if playground.stage === 'hir'}
      <HirView />
    {:else if playground.stage === 'air'}
      <AirView />
    {:else if playground.stage === 'mir'}
      <MirView />
    {:else}
      <BytecodeView />
    {/if}
  </div>
</div>
