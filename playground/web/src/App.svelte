<script lang="ts">
  import { onMount } from 'svelte'
  import { Moon, Share2, RotateCcw, Sun } from '@lucide/svelte'
  import { Badge } from '$lib/components/ui/badge'
  import { Button } from '$lib/components/ui/button'
  import * as Resizable from '$lib/components/ui/resizable'
  import * as Tabs from '$lib/components/ui/tabs'
  import * as ToggleGroup from '$lib/components/ui/toggle-group'
  import AstView from '$lib/components/playground/AstView.svelte'
  import Diagnostics from '$lib/components/playground/Diagnostics.svelte'
  import Editor from '$lib/components/playground/Editor.svelte'
  import HirView from '$lib/components/playground/HirView.svelte'
  import TokenTable from '$lib/components/playground/TokenTable.svelte'
  import { loadAnalyzer } from '$lib/analysis'
  import { ENTRIES, type Entry } from '$lib/sample'
  import { playground } from '$lib/state.svelte'

  const THEME_KEY = 'cyallo-playground-theme'

  let dark = $state(false)
  let tab = $state('tokens')
  let copied = $state(false)
  /** Narrow screens stack the editor above the output. */
  let narrow = $state(false)

  const report = $derived(playground.report)
  const tokenCount = $derived(report ? report.tokens.filter((t) => !t.trivia).length : 0)
  const problemCount = $derived(report?.diagnostics.length ?? 0)

  function applyTheme(next: boolean) {
    dark = next
    document.documentElement.classList.toggle('dark', next)
    try {
      localStorage.setItem(THEME_KEY, next ? 'dark' : 'light')
    } catch {
      // Ignore: remembering the theme is a convenience only.
    }
  }

  async function share() {
    const url = playground.shareUrl()
    history.replaceState(null, '', url)
    try {
      await navigator.clipboard.writeText(url)
      copied = true
      setTimeout(() => (copied = false), 1500)
    } catch {
      // The address bar has the link even if the clipboard is unavailable.
    }
  }

  onMount(() => {
    let saved: string | null = null
    try {
      saved = localStorage.getItem(THEME_KEY)
    } catch {
      saved = null
    }
    applyTheme(saved ? saved === 'dark' : matchMedia('(prefers-color-scheme: dark)').matches)
    const query = matchMedia('(max-width: 767px)')
    narrow = query.matches
    query.addEventListener('change', (e) => (narrow = e.matches))
    loadAnalyzer()
      .then((a) => playground.attach(a))
      .catch((e) => (playground.loadError = `Could not load the WebAssembly module: ${e}`))
  })
</script>

<div class="bg-background text-foreground flex h-screen flex-col">
  <header class="flex flex-wrap items-center gap-x-3 gap-y-2 border-b px-4 py-2">
    <h1 class="font-semibold">Cyallo Playground</h1>
    <span class="text-muted-foreground hidden text-xs lg:inline">Parse as</span>
    <ToggleGroup.Root
      type="single"
      size="sm"
      variant="outline"
      value={playground.entry}
      onValueChange={(v) => v && playground.setEntry(v as Entry)}
    >
      {#each ENTRIES as e (e.value)}
        <ToggleGroup.Item value={e.value} class="px-2.5 text-xs">{e.label}</ToggleGroup.Item>
      {/each}
    </ToggleGroup.Root>
    <div class="ml-auto flex items-center gap-2">
      {#if report}
        <Badge variant="secondary" class="font-mono">{tokenCount} tokens</Badge>
        <Badge variant={problemCount ? 'destructive' : 'secondary'} class="font-mono">
          {problemCount} {problemCount === 1 ? 'problem' : 'problems'}
        </Badge>
        <Badge variant="outline" class="hidden font-mono sm:inline-flex">{playground.millis.toFixed(2)} ms</Badge>
      {/if}
      <Button variant="ghost" size="sm" onclick={() => playground.resetToSample()} title="Load the sample">
        <RotateCcw /> <span class="hidden sm:inline">Sample</span>
      </Button>
      <Button variant="ghost" size="sm" onclick={share} title="Copy a link to this code">
        <Share2 /> <span class="hidden sm:inline">{copied ? 'Copied' : 'Share'}</span>
      </Button>
      <Button variant="ghost" size="icon-sm" onclick={() => applyTheme(!dark)} aria-label="Toggle dark mode">
        {#if dark}<Sun />{:else}<Moon />{/if}
      </Button>
    </div>
  </header>

  {#if playground.loadError}
    <p class="text-destructive border-b px-4 py-2 text-sm">{playground.loadError}</p>
  {/if}

  {#key narrow}
  <Resizable.PaneGroup direction={narrow ? 'vertical' : 'horizontal'} class="min-h-0 flex-1">
    <Resizable.Pane defaultSize={50} minSize={20}>
      <Editor />
    </Resizable.Pane>
    <Resizable.Handle withHandle />
    <Resizable.Pane defaultSize={50} minSize={20}>
      <Tabs.Root bind:value={tab} class="flex h-full flex-col gap-0">
        <div class="border-b px-3 py-1.5">
          <Tabs.List class="h-8">
            <Tabs.Trigger value="tokens">Tokens</Tabs.Trigger>
            <Tabs.Trigger value="ast">AST</Tabs.Trigger>
            <Tabs.Trigger value="hir">HIR</Tabs.Trigger>
            <Tabs.Trigger value="diagnostics">
              Diagnostics
              {#if problemCount}<span class="text-destructive ml-1 font-mono">{problemCount}</span>{/if}
            </Tabs.Trigger>
            <Tabs.Trigger value="json">JSON</Tabs.Trigger>
          </Tabs.List>
        </div>
        <Tabs.Content value="tokens" class="min-h-0 flex-1"><TokenTable /></Tabs.Content>
        <Tabs.Content value="ast" class="min-h-0 flex-1"><AstView /></Tabs.Content>
        <Tabs.Content value="hir" class="min-h-0 flex-1"><HirView /></Tabs.Content>
        <Tabs.Content value="diagnostics" class="min-h-0 flex-1"><Diagnostics /></Tabs.Content>
        <Tabs.Content value="json" class="min-h-0 flex-1 overflow-auto">
          <pre class="p-3 font-mono text-xs">{JSON.stringify(report, null, 2)}</pre>
        </Tabs.Content>
      </Tabs.Root>
    </Resizable.Pane>
  </Resizable.PaneGroup>
  {/key}
</div>
