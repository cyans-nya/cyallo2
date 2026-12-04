<script lang="ts">
  import { onMount } from 'svelte'
  import {
    BookOpen,
    Check,
    ChevronDown,
    Ellipsis,
    LoaderCircle,
    Moon,
    Play,
    RotateCcw,
    Share2,
    Square,
    Sun,
  } from '@lucide/svelte'
  import { Badge } from '$lib/components/ui/badge'
  import { Button, buttonVariants } from '$lib/components/ui/button'
  import * as DropdownMenu from '$lib/components/ui/dropdown-menu'
  import * as ToggleGroup from '$lib/components/ui/toggle-group'
  import { EXAMPLES, type Example } from '$lib/examples'
  import { count } from '$lib/output'
  import { ENTRIES, entryLabel, type Entry } from '$lib/sample'
  import { playground } from '$lib/state.svelte'
  import { cn } from '$lib/utils'

  const THEME_KEY = 'cyallo-playground-theme'
  /** How long the note after Share stays up. */
  const NOTICE_MS = 2000

  /** What Share did: copied the link, or only put it in the address bar
   *  because the clipboard was unavailable. */
  type Notice = 'copied' | 'address-bar'

  let dark = $state(false)
  let notice = $state<Notice | null>(null)
  let noticeTimer: ReturnType<typeof setTimeout> | undefined

  const report = $derived(playground.report)
  const tokenCount = $derived(report ? report.tokens.filter((t) => !t.trivia).length : 0)
  const problemCounts = $derived(playground.problemCounts)
  const runnableExamples = EXAMPLES.filter((e) => e.group === 'runnable')
  const languageExamples = EXAMPLES.filter((e) => e.group === 'language')
  const activeExample = $derived(
    playground.entry === 'file' ? (EXAMPLES.find((e) => e.source === playground.source) ?? null) : null,
  )

  function exampleBadge(example: Example): string {
    if (example.tab === 'run') return 'Run'
    if (example.tab === 'problems') return 'Problems'
    return (example.stage ?? 'ast').toUpperCase()
  }

  function applyTheme(next: boolean) {
    dark = next
    document.documentElement.classList.toggle('dark', next)
    try {
      localStorage.setItem(THEME_KEY, next ? 'dark' : 'light')
    } catch {
      // Ignore: remembering the theme is a convenience only.
    }
  }

  function openExample(example: Example) {
    playground.loadExample(example.source, example.tab, example.stage)
  }

  async function share() {
    const url = playground.shareUrl()
    history.replaceState(null, '', url)
    try {
      await navigator.clipboard.writeText(url)
      show('copied')
    } catch {
      // The address bar has the link even if the clipboard is unavailable.
      show('address-bar')
    }
  }

  function show(next: Notice) {
    notice = next
    clearTimeout(noticeTimer)
    noticeTimer = setTimeout(() => (notice = null), NOTICE_MS)
  }

  onMount(() => {
    let saved: string | null = null
    try {
      saved = localStorage.getItem(THEME_KEY)
    } catch {
      saved = null
    }
    applyTheme(saved ? saved === 'dark' : matchMedia('(prefers-color-scheme: dark)').matches)
    return () => clearTimeout(noticeTimer)
  })
</script>

<!-- Wide screens show every control. Below `lg` the title is shortened and
     labels give way to icons; below `md` the parse kind is a menu,
     and below `sm` Share, the theme and the figures move into the "More" menu. -->
<header class="flex h-12 shrink-0 items-center gap-2 border-b px-3 sm:gap-3 sm:px-4">
  <h1 class="shrink-0 font-semibold">Cyallo <span class="max-lg:sr-only">Playground</span></h1>

  <div class="hidden items-center gap-2 md:flex">
    <span class="text-muted-foreground hidden text-xs xl:inline">Parse as</span>
    <ToggleGroup.Root
      type="single"
      size="sm"
      variant="outline"
      aria-label="Parse as"
      value={playground.entry}
      onValueChange={(v) => v && playground.setEntry(v as Entry)}
    >
      {#each ENTRIES as e (e.value)}
        <ToggleGroup.Item value={e.value} class="px-2.5 text-xs">{e.label}</ToggleGroup.Item>
      {/each}
    </ToggleGroup.Root>
  </div>

  <DropdownMenu.Root>
    <DropdownMenu.Trigger
      class={cn(buttonVariants({ variant: 'outline', size: 'sm' }), 'md:hidden')}
      aria-label="Parse as {entryLabel(playground.entry)}"
    >
      {entryLabel(playground.entry)}
      <ChevronDown class="text-muted-foreground" />
    </DropdownMenu.Trigger>
    <DropdownMenu.Content align="start" class="w-44">
      <DropdownMenu.Label>Parse as</DropdownMenu.Label>
      <DropdownMenu.RadioGroup value={playground.entry} onValueChange={(v) => v && playground.setEntry(v as Entry)}>
        {#each ENTRIES as e (e.value)}
          <DropdownMenu.RadioItem value={e.value} closeOnSelect>{e.label}</DropdownMenu.RadioItem>
        {/each}
      </DropdownMenu.RadioGroup>
    </DropdownMenu.Content>
  </DropdownMenu.Root>

  <div class="ml-auto flex items-center gap-1 sm:gap-2">
    {#if report}
      {#if playground.entry === 'file'}
        {#if playground.runningSlow}
          <Button size="xs" variant="destructive" onclick={() => playground.stopRun()} title="Stop the running program">
            <Square />
            <span>Stop</span>
          </Button>
        {:else}
          <Button size="xs" onclick={() => playground.runAndShow()} title="Run main (⌘/Ctrl+Enter)">
            <Play />
            <span>Run</span>
          </Button>
        {/if}
      {/if}
      <Badge variant="secondary" class="hidden font-mono lg:inline-flex">{count(tokenCount, 'token')}</Badge>
      <button
        type="button"
        class="hidden rounded-4xl outline-none focus-visible:ring-3 focus-visible:ring-ring/50 sm:inline-flex"
        title="Show all compiler problems"
        onclick={() => playground.openProblems(null)}
      >
        {#if problemCounts.errors > 0}
          <Badge variant="destructive" class="font-mono">
            {count(problemCounts.errors, 'error')}{#if problemCounts.warnings > 0} · {problemCounts.warnings} warn{/if}
          </Badge>
        {:else if problemCounts.warnings > 0}
          <Badge variant="outline" class="border-warning/40 text-warning font-mono">
            {count(problemCounts.warnings, 'warning')}
          </Badge>
        {:else}
          <Badge variant="secondary" class="font-mono">0 problems</Badge>
        {/if}
      </button>
      <Badge variant="outline" class="hidden font-mono xl:inline-flex" title="Time to lex, parse and lower">
        {playground.millis.toFixed(2)} ms
      </Badge>
    {:else if !playground.error}
      <span class="text-muted-foreground flex items-center gap-1.5 text-xs" role="status">
        <LoaderCircle class="size-3.5 animate-spin" /> Loading
      </span>
    {/if}

    <DropdownMenu.Root>
      <DropdownMenu.Trigger
        class={cn(buttonVariants({ variant: 'outline', size: 'sm' }), 'gap-1.5')}
        aria-label="Examples"
      >
        <BookOpen class="size-3.5" />
        <span class="hidden max-w-36 truncate lg:inline">{activeExample ? activeExample.title : 'Examples'}</span>
        <ChevronDown class="text-muted-foreground hidden size-3.5 lg:inline" />
      </DropdownMenu.Trigger>
      <DropdownMenu.Content align="end" class="max-h-[min(32rem,75vh)] w-80">
        <DropdownMenu.Item onclick={() => playground.resetToSample()}>
          <RotateCcw class="text-muted-foreground size-3.5" />
          <span>Reset to {entryLabel(playground.entry)} sample</span>
        </DropdownMenu.Item>
        <DropdownMenu.Separator />
        <DropdownMenu.Label>Runnable programs</DropdownMenu.Label>
        {#each runnableExamples as example (example.title)}
          {@const active = activeExample?.title === example.title}
          <DropdownMenu.Item onclick={() => openExample(example)} class="items-start gap-2 py-2">
            <span class="mt-0.5 flex size-4 shrink-0 items-center justify-center">
              {#if active}
                <Check class="text-foreground size-3.5" />
              {:else}
                <Play class="text-muted-foreground size-3" />
              {/if}
            </span>
            <span class="min-w-0 flex-1">
              <span class="block text-sm leading-tight font-medium">{example.title}</span>
              <span class="text-muted-foreground mt-0.5 block truncate font-mono text-xs">{example.blurb}</span>
            </span>
          </DropdownMenu.Item>
        {/each}
        <DropdownMenu.Separator />
        <DropdownMenu.Label>Language &amp; compiler</DropdownMenu.Label>
        {#each languageExamples as example (example.title)}
          {@const active = activeExample?.title === example.title}
          <DropdownMenu.Item onclick={() => openExample(example)} class="items-start gap-2 py-2">
            <span class="mt-0.5 flex size-4 shrink-0 items-center justify-center">
              {#if active}
                <Check class="text-foreground size-3.5" />
              {/if}
            </span>
            <span class="min-w-0 flex-1">
              <span class="flex items-center gap-2">
                <span class="truncate text-sm leading-tight font-medium">{example.title}</span>
                <span class="bg-muted text-muted-foreground ml-auto shrink-0 rounded px-1.5 py-0.5 font-mono text-[10px]">
                  {exampleBadge(example)}
                </span>
              </span>
              <span class="text-muted-foreground mt-0.5 block truncate font-mono text-xs">{example.blurb}</span>
            </span>
          </DropdownMenu.Item>
        {/each}
      </DropdownMenu.Content>
    </DropdownMenu.Root>

    <Button variant="ghost" size="sm" class="hidden sm:inline-flex" onclick={share} title="Copy a link to this code">
      <Share2 /> <span class="hidden lg:inline">Share</span>
    </Button>
    <Button
      variant="ghost"
      size="icon-sm"
      class="hidden sm:inline-flex"
      onclick={() => applyTheme(!dark)}
      aria-label={dark ? 'Light mode' : 'Dark mode'}
      title={dark ? 'Light mode' : 'Dark mode'}
    >
      {#if dark}<Sun />{:else}<Moon />{/if}
    </Button>

    <DropdownMenu.Root>
      <DropdownMenu.Trigger class={cn(buttonVariants({ variant: 'ghost', size: 'icon-sm' }), 'sm:hidden')} aria-label="More">
        <Ellipsis />
      </DropdownMenu.Trigger>
      <DropdownMenu.Content align="end" class="w-52">
        <DropdownMenu.Item onclick={share}><Share2 /> Copy a share link</DropdownMenu.Item>
        <DropdownMenu.Item onclick={() => applyTheme(!dark)}>
          {#if dark}<Sun /> Light mode{:else}<Moon /> Dark mode{/if}
        </DropdownMenu.Item>
        {#if report}
          <DropdownMenu.Separator />
          <DropdownMenu.Label class="font-mono font-normal">
            {count(tokenCount, 'token')} · {playground.millis.toFixed(2)} ms
          </DropdownMenu.Label>
        {/if}
      </DropdownMenu.Content>
    </DropdownMenu.Root>
  </div>
</header>

{#if notice}
  <div
    role="status"
    class="bg-foreground text-background fixed bottom-4 left-1/2 z-50 -translate-x-1/2 rounded-md px-3 py-1.5 text-sm shadow-md"
  >
    {notice === 'copied' ? 'Link copied' : 'The link is in the address bar'}
  </div>
{/if}
