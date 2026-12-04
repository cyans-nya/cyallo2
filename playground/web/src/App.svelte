<script lang="ts">
  import { onMount } from 'svelte'
  import { Braces, CircleAlert } from '@lucide/svelte'
  import * as Resizable from '$lib/components/ui/resizable'
  import * as Tabs from '$lib/components/ui/tabs'
  import Diagnostics from '$lib/components/playground/Diagnostics.svelte'
  import Editor from '$lib/components/playground/Editor.svelte'
  import EmptyState from '$lib/components/playground/EmptyState.svelte'
  import Header from '$lib/components/playground/Header.svelte'
  import PipelineView from '$lib/components/playground/PipelineView.svelte'
  import ReportJson from '$lib/components/playground/ReportJson.svelte'
  import RunView from '$lib/components/playground/RunView.svelte'
  import { loadAnalyzer } from '$lib/analysis'
  import { isOutputTab, OUTPUT_TABS } from '$lib/output'
  import { playground, type PlaygroundError } from '$lib/state.svelte'

  /** Below this width the editor is stacked above the output. */
  const NARROW_QUERY = '(max-width: 767px)'
  /** Each side's share of the split, and the least it can be dragged to. */
  const PANE_SIZE = 50
  const PANE_MIN_SIZE = 20

  /** Narrow screens stack the editor above the output. */
  let narrow = $state(false)

  const report = $derived(playground.report)
  const problemCounts = $derived(playground.problemCounts)

  function describe(error: PlaygroundError): string {
    switch (error.kind) {
      case 'load':
        return `The WebAssembly module could not be loaded: ${error.cause}`
      case 'analyze':
        return `The compiler failed on this source: ${error.cause}`
      case 'run':
        return `The interpreter failed on this source: ${error.cause}`
    }
  }

  onMount(() => {
    const query = matchMedia(NARROW_QUERY)
    narrow = query.matches
    const onChange = (e: MediaQueryListEvent) => (narrow = e.matches)
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key === 'Enter' && playground.entry === 'file') {
        e.preventDefault()
        playground.runAndShow()
      }
    }
    query.addEventListener('change', onChange)
    window.addEventListener('keydown', onKeyDown)
    loadAnalyzer()
      .then((a) => playground.attach(a))
      .catch((e) => playground.failToLoad(e))
    return () => {
      query.removeEventListener('change', onChange)
      window.removeEventListener('keydown', onKeyDown)
    }
  })
</script>

<div class="bg-background text-foreground flex h-dvh flex-col">
  <Header />

  {#if playground.error}
    <p class="text-destructive flex items-start gap-2 border-b px-4 py-2 text-sm" role="alert">
      <CircleAlert class="mt-0.5 size-4 shrink-0" />
      <span class="min-w-0 [overflow-wrap:anywhere]">{describe(playground.error)}</span>
    </p>
  {/if}

  {#key narrow}
    <Resizable.PaneGroup direction={narrow ? 'vertical' : 'horizontal'} class="min-h-0 flex-1">
      <Resizable.Pane defaultSize={PANE_SIZE} minSize={PANE_MIN_SIZE}>
        <Editor />
      </Resizable.Pane>
      <Resizable.Handle withHandle />
      <Resizable.Pane defaultSize={PANE_SIZE} minSize={PANE_MIN_SIZE}>
        <Tabs.Root
          value={playground.tab}
          onValueChange={(v) => isOutputTab(v) && playground.setTab(v)}
          class="flex h-full flex-col gap-0"
        >
          <div class="flex items-center gap-2 border-b px-2 py-1.5 sm:px-3">
            <Tabs.List class="h-8 max-w-full justify-start overflow-x-auto">
              {#each OUTPUT_TABS as t (t.value)}
                <Tabs.Trigger
                  value={t.value}
                  class="flex-none {t.value === 'run' && playground.entry !== 'file' && playground.tab !== 'run'
                    ? 'opacity-50'
                    : ''}"
                >
                  {t.label}
                  {#if t.value === 'problems' && problemCounts.total > 0}
                    <span
                      class="font-mono text-xs tabular-nums {problemCounts.errors > 0
                        ? 'text-destructive'
                        : 'text-warning'}"
                    >
                      {problemCounts.total}
                    </span>
                  {/if}
                </Tabs.Trigger>
              {/each}
            </Tabs.List>

            <button
              type="button"
              aria-pressed={playground.tab === 'json'}
              aria-label="Full report JSON"
              title="Full report JSON"
              class="focus-visible:ring-ring/60 ml-auto inline-flex size-7 shrink-0 cursor-pointer items-center justify-center rounded-md transition-colors outline-none focus-visible:ring-2 {playground.tab ===
              'json'
                ? 'bg-accent text-accent-foreground'
                : 'text-muted-foreground hover:bg-accent/60 hover:text-foreground'}"
              onclick={() => playground.setTab(playground.tab === 'json' ? 'pipeline' : 'json')}
            >
              <Braces class="size-3.5" />
            </button>
          </div>
          {#if report}
            <Tabs.Content value="run" class="min-h-0 flex-1"><RunView /></Tabs.Content>
            <Tabs.Content value="pipeline" class="min-h-0 flex-1"><PipelineView /></Tabs.Content>
            <Tabs.Content value="problems" class="min-h-0 flex-1"><Diagnostics /></Tabs.Content>
            <Tabs.Content value="json" class="min-h-0 flex-1"><ReportJson /></Tabs.Content>
          {:else if playground.error?.kind === 'load'}
            <EmptyState title="Nothing to show" tone="error">
              <p>The compiler did not load, so the source was not analysed. Reload the page to try again.</p>
            </EmptyState>
          {:else}
            <EmptyState title="Loading the compiler" loading>
              <p>The WebAssembly module is being fetched. The source is analysed as soon as it is ready.</p>
            </EmptyState>
          {/if}
        </Tabs.Root>
      </Resizable.Pane>
    </Resizable.PaneGroup>
  {/key}
</div>
