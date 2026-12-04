<script lang="ts">
  import { Braces } from '@lucide/svelte'
  import { isStageAvailable, PIPELINE_STAGES, stageUnavailableReason } from '$lib/output'
  import { stageTone } from '$lib/problems'
  import { playground } from '$lib/state.svelte'
  import AirView from './AirView.svelte'
  import AstView from './AstView.svelte'
  import BytecodeView from './BytecodeView.svelte'
  import HirView from './HirView.svelte'
  import MirView from './MirView.svelte'
  import ReportJson from './ReportJson.svelte'
  import TokenTable from './TokenTable.svelte'
</script>

<div class="flex h-full flex-col">
  <div class="flex shrink-0 items-center gap-2 overflow-x-auto border-b px-2 py-1.5 sm:px-3">
    <div
      class="bg-muted/60 inline-flex shrink-0 items-center gap-0.5 rounded-md p-0.5"
      role="tablist"
      aria-label="Compiler pipeline stages"
    >
      {#each PIPELINE_STAGES as s (s.value)}
        {@const active = playground.stage === s.value}
        {@const available = isStageAvailable(s.value, playground.entry)}
        {@const tone = stageTone(playground.problems, s.problemStage)}
        <button
          type="button"
          role="tab"
          aria-selected={active}
          title={available ? s.label : stageUnavailableReason(s.value)}
          class="focus-visible:ring-ring/60 inline-flex items-center gap-1.5 rounded-sm px-2 py-1 text-xs font-medium transition-colors outline-none focus-visible:ring-2 {active
            ? 'bg-background text-foreground shadow-xs'
            : 'text-muted-foreground hover:text-foreground'} {!available && !active ? 'opacity-45' : ''}"
          onclick={() => playground.setStage(s.value)}
        >
          {s.label}
          {#if tone}
            <span
              class="size-1.5 rounded-full {tone === 'error' ? 'bg-destructive' : 'bg-warning'}"
              aria-label={tone === 'error' ? 'Has errors' : 'Has warnings'}
            ></span>
          {/if}
        </button>
      {/each}
    </div>

    <button
      type="button"
      aria-pressed={playground.stage === 'json'}
      title="View raw report JSON"
      class="focus-visible:ring-ring/60 ml-auto inline-flex shrink-0 items-center gap-1 rounded-sm px-2 py-1 text-xs font-medium transition-colors outline-none focus-visible:ring-2 {playground.stage ===
      'json'
        ? 'bg-accent text-accent-foreground'
        : 'text-muted-foreground hover:bg-accent/50 hover:text-foreground'}"
      onclick={() => playground.setStage(playground.stage === 'json' ? 'ast' : 'json')}
    >
      <Braces class="size-3.5" />
      <span>JSON</span>
    </button>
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
    {:else if playground.stage === 'bytecode'}
      <BytecodeView />
    {:else}
      <ReportJson />
    {/if}
  </div>
</div>
