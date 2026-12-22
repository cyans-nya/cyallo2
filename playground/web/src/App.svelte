<script lang="ts">
  import { onMount } from 'svelte'
  import { Braces, CircleAlert } from '@lucide/svelte'
  import * as Resizable from '$lib/components/ui/resizable'
  import Diagnostics from '$lib/components/playground/Diagnostics.svelte'
  import Editor from '$lib/components/playground/Editor.svelte'
  import EmptyState from '$lib/components/playground/EmptyState.svelte'
  import Header from '$lib/components/playground/Header.svelte'
  import PipelineView from '$lib/components/playground/PipelineView.svelte'
  import ReportJson from '$lib/components/playground/ReportJson.svelte'
  import RunView from '$lib/components/playground/RunView.svelte'
  import ShortcutsDialog from '$lib/components/playground/ShortcutsDialog.svelte'
  import StatusBar from '$lib/components/playground/StatusBar.svelte'
  import { loadAnalyzer } from '$lib/analysis'
  import { OUTPUT_TABS } from '$lib/output'
  import { playground, type PlaygroundError } from '$lib/state.svelte'

  /** Below this width the editor is stacked above the output. */
  const NARROW_QUERY = '(max-width: 767px)'
  const PANE_SIZE = 50
  const PANE_MIN_SIZE = 20

  let narrow = $state(false)
  let shortcutsOpen = $state(false)

  const report = $derived(playground.report)
  const problemCounts = $derived(playground.problemCounts)
  const lastRun = $derived(playground.lastRun)
  const runStale = $derived(lastRun !== null && lastRun.source !== playground.source)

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

  function isEditableTarget(target: EventTarget | null): boolean {
    if (!(target instanceof HTMLElement)) return false
    return target.isContentEditable || target.tagName === 'INPUT' || target.tagName === 'TEXTAREA' || target.tagName === 'SELECT'
  }

  onMount(() => {
    const query = matchMedia(NARROW_QUERY)
    narrow = query.matches
    const onChange = (e: MediaQueryListEvent) => (narrow = e.matches)
    const onKeyDown = (e: KeyboardEvent) => {
      if ((e.metaKey || e.ctrlKey) && e.key === 'Enter' && playground.entry === 'file') {
        e.preventDefault()
        if (playground.problemCounts.errors > 0) playground.openProblems(null)
        else playground.runAndShow()
      } else if (e.key === '?' && !e.metaKey && !e.ctrlKey && !e.altKey && !isEditableTarget(e.target)) {
        e.preventDefault()
        shortcutsOpen = !shortcutsOpen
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
  <Header onOpenShortcuts={() => (shortcutsOpen = true)} />

  {#if playground.error}
    <p class="bg-destructive/8 text-destructive flex items-start gap-2 border-b px-4 py-2 text-xs" role="alert">
      <CircleAlert class="mt-0.5 size-3.5 shrink-0" />
      <span class="min-w-0 [overflow-wrap:anywhere]">{describe(playground.error)}</span>
    </p>
  {/if}

  {#key narrow}
    <Resizable.PaneGroup direction={narrow ? 'vertical' : 'horizontal'} class="min-h-0 flex-1">
      <Resizable.Pane defaultSize={PANE_SIZE} minSize={PANE_MIN_SIZE}>
        <Editor />
      </Resizable.Pane>
      <Resizable.Handle class="hover:bg-brand/40 data-[resize-handle-state=drag]:bg-brand transition-colors" />
      <Resizable.Pane defaultSize={PANE_SIZE} minSize={PANE_MIN_SIZE}>
        <div class="flex h-full flex-col">
          <div class="bg-surface flex h-9.5 shrink-0 items-center gap-1 border-b px-2.5 sm:px-3">
            <div class="flex h-full items-center gap-1" role="tablist" aria-label="Output views">
              {#each OUTPUT_TABS as t (t.value)}
                {const active = $derived(playground.tab === t.value)}
                <button
                  type="button"
                  role="tab"
                  aria-selected={active}
                  class="cy-tab focus-visible:ring-ring/60 inline-flex h-full shrink-0 cursor-pointer items-center gap-1.5 px-2.5 text-xs font-medium transition-colors outline-none focus-visible:ring-2 focus-visible:ring-inset {active
                    ? 'text-foreground'
                    : 'text-muted-foreground hover:text-foreground'} {t.value === 'run' &&
                  playground.entry !== 'file' &&
                  !active
                    ? 'opacity-45'
                    : ''}"
                  onclick={() => playground.setTab(t.value)}
                >
                  {#if t.value === 'run' && playground.entry === 'file'}
                    {#if playground.runningSlow}
                      <span class="bg-warning size-1.5 animate-pulse rounded-full" aria-hidden="true"></span>
                    {:else if lastRun?.outcome?.status === 'returned'}
                      <span
                        class="size-1.5 rounded-full {runStale ? 'bg-muted-foreground/50' : 'bg-success'}"
                        aria-hidden="true"
                      ></span>
                    {:else if lastRun?.outcome}
                      <span
                        class="size-1.5 rounded-full {runStale ? 'bg-muted-foreground/50' : 'bg-destructive'}"
                        aria-hidden="true"
                      ></span>
                    {/if}
                  {/if}
                  <span class="cy-label">{t.label}</span>
                  {#if t.value === 'problems' && problemCounts.total > 0}
                    <span
                      class="rounded-full px-1.5 py-0.5 font-mono text-[10px] leading-none font-medium tabular-nums {problemCounts.errors >
                      0
                        ? 'bg-destructive/15 text-destructive'
                        : 'bg-warning/15 text-warning'}"
                    >
                      {problemCounts.total}
                    </span>
                  {/if}
                </button>
              {/each}
            </div>

            <button
              type="button"
              aria-pressed={playground.tab === 'json'}
              aria-label="Full report JSON"
              title="Full report JSON"
              class="focus-visible:ring-ring/60 ml-auto inline-flex size-6.5 shrink-0 cursor-pointer items-center justify-center rounded-md transition-colors outline-none focus-visible:ring-2 {playground.tab ===
              'json'
                ? 'bg-brand/15 text-brand'
                : 'text-muted-foreground hover:bg-accent hover:text-foreground'}"
              onclick={() => playground.setTab(playground.tab === 'json' ? 'pipeline' : 'json')}
            >
              <Braces class="size-3.5" />
            </button>
          </div>

          <div class="min-h-0 flex-1">
            {#if report}
              {#if playground.tab === 'run'}
                <RunView />
              {:else if playground.tab === 'pipeline'}
                <PipelineView />
              {:else if playground.tab === 'problems'}
                <Diagnostics />
              {:else}
                <ReportJson />
              {/if}
            {:else if playground.error?.kind === 'load'}
              <EmptyState title="Nothing to show" tone="error">
                <p>The compiler did not load, so the source was not analysed. Reload the page to try again.</p>
              </EmptyState>
            {:else}
              <EmptyState title="Loading compiler" loading>
                <p>Fetching the WebAssembly module. Your source will be analysed as soon as it is ready.</p>
              </EmptyState>
            {/if}
          </div>
        </div>
      </Resizable.Pane>
    </Resizable.PaneGroup>
  {/key}

  <StatusBar onOpenShortcuts={() => (shortcutsOpen = true)} />
  <ShortcutsDialog bind:open={shortcutsOpen} />
</div>
