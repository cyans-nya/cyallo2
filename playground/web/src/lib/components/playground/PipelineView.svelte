<script lang="ts">
  import { isStageAvailable, PIPELINE_STAGES, stageUnavailableReason } from '$lib/output'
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
    class="flex shrink-0 items-center gap-1 overflow-x-auto border-b px-2 sm:px-3"
    role="tablist"
    aria-label="Compiler pipeline stages"
  >
    {#each PIPELINE_STAGES as s (s.value)}
      {@const active = playground.stage === s.value}
      {@const available = isStageAvailable(s.value, playground.entry)}
      <button
        type="button"
        role="tab"
        aria-selected={active}
        title={available ? s.label : stageUnavailableReason(s.value)}
        class="focus-visible:ring-ring/60 relative inline-flex shrink-0 cursor-pointer items-center px-2.5 py-2 text-xs font-medium transition-colors outline-none focus-visible:ring-2 focus-visible:ring-inset {active
          ? 'text-foreground'
          : 'text-muted-foreground hover:text-foreground'} {!available && !active ? 'opacity-45' : ''}"
        onclick={() => playground.setStage(s.value)}
      >
        {s.label}
        {#if active}
          <span class="bg-foreground absolute right-1.5 bottom-0 left-1.5 h-0.5 rounded-full"></span>
        {/if}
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
