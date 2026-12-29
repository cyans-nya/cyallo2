<script lang="ts">
  import { onMount } from 'svelte'
  import {
    BookOpen,
    Check,
    ChevronDown,
    CircleAlert,
    Command,
    CornerDownLeft,
    Ellipsis,
    Keyboard,
    LoaderCircle,
    Moon,
    Play,
    RotateCcw,
    Share2,
    Square,
    Sun,
  } from '@lucide/svelte'
  import { Button, buttonVariants } from '$lib/components/ui/button'
  import * as DropdownMenu from '$lib/components/ui/dropdown-menu'
  import { EXAMPLES, type Example } from '$lib/examples'
  import { count } from '$lib/output'
  import { entryLabel } from '$lib/sample'
  import { playground } from '$lib/state.svelte'
  import { syncThemeColor } from '$lib/theme'
  import { cn } from '$lib/utils'

  let { onOpenShortcuts }: { onOpenShortcuts: () => void } = $props()

  const THEME_KEY = 'cyallo-playground-theme'
  const NOTICE_MS = 2000

  type Notice = 'copied' | 'address-bar'

  let dark = $state(false)
  let notice = $state<Notice | null>(null)
  let noticeTimer: ReturnType<typeof setTimeout> | undefined

  const report = $derived(playground.report)
  const problemCounts = $derived(playground.problemCounts)
  const tokenCount = $derived(report ? report.tokens.filter((t) => !t.trivia).length : 0)
  const runnableExamples = EXAMPLES.filter((e) => e.group === 'runnable')
  const gcExamples = EXAMPLES.filter((e) => e.group === 'gc')
  const languageExamples = EXAMPLES.filter((e) => e.group === 'language')
  const activeExample = $derived(
    playground.entry === 'file' ? (EXAMPLES.find((e) => e.source === playground.source) ?? null) : null,
  )

  function exampleBadge(example: Example): string {
    if (example.tab === 'run') return 'Run'
    if (example.tab === 'problems') return 'Problems'
    return (example.stage ?? 'ast').toUpperCase()
  }

  function syncThemeFromStorage() {
    let saved: string | null = null
    try {
      saved = localStorage.getItem(THEME_KEY)
    } catch {
      saved = null
    }
    const osDark = matchMedia('(prefers-color-scheme: dark)').matches
    const nextDark = saved === 'dark' ? true : saved === 'light' ? false : osDark
    dark = nextDark
    document.documentElement.classList.toggle('dark', nextDark)
    const meta = document.querySelector<HTMLMetaElement>('meta[name="color-scheme"]')
    if (meta) meta.content = saved === 'dark' || saved === 'light' ? saved : 'light dark'
    syncThemeColor()
  }

  /** Two-state toggle that removes the override when reverting to the OS scheme. */
  function toggleTheme() {
    const target = dark ? 'light' : 'dark'
    const osScheme = matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light'
    const override = target === osScheme ? null : target
    try {
      if (override) localStorage.setItem(THEME_KEY, override)
      else localStorage.removeItem(THEME_KEY)
    } catch {
      // Ignore storage failures; still apply to document.
    }
    dark = target === 'dark'
    document.documentElement.classList.toggle('dark', dark)
    const meta = document.querySelector<HTMLMetaElement>('meta[name="color-scheme"]')
    if (meta) meta.content = override ?? 'light dark'
    syncThemeColor()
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
      show('address-bar')
    }
  }

  function show(next: Notice) {
    notice = next
    clearTimeout(noticeTimer)
    noticeTimer = setTimeout(() => (notice = null), NOTICE_MS)
  }

  onMount(() => {
    syncThemeFromStorage()
    const mq = matchMedia('(prefers-color-scheme: dark)')
    const onMq = () => syncThemeFromStorage()
    const onStorage = (e: StorageEvent) => {
      if (e.key === THEME_KEY || e.key === null) syncThemeFromStorage()
    }
    mq.addEventListener('change', onMq)
    window.addEventListener('storage', onStorage)
    return () => {
      clearTimeout(noticeTimer)
      mq.removeEventListener('change', onMq)
      window.removeEventListener('storage', onStorage)
    }
  })
</script>

{#snippet runnable(label: string, examples: Example[])}
    <DropdownMenu.Label>{label}</DropdownMenu.Label>
    {#each examples as example (example.title)}
      {const active = $derived(activeExample?.title === example.title)}
      <DropdownMenu.Item onclick={() => openExample(example)} class="items-start gap-2 py-2">
        <span class="mt-0.5 flex size-4 shrink-0 items-center justify-center">
          {#if active}
            <Check class="text-brand size-3.5" />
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
{/snippet}

<header class="bg-surface flex h-12 shrink-0 items-center gap-2.5 px-3 sm:gap-3 sm:px-4">
  <!-- Wordmark (no placeholder logo) -->
  <h1 class="cy-label shrink-0 text-sm font-semibold tracking-tight">
    Cyallo <span class="text-muted-foreground font-normal max-md:sr-only">Playground</span>
  </h1>

  <span class="text-border hidden text-sm select-none sm:inline" aria-hidden="true">/</span>

  <!-- Workspace / Examples Switcher -->
  <DropdownMenu.Root>
    <DropdownMenu.Trigger
      class={cn(
        buttonVariants({ variant: 'outline', size: 'sm' }),
        'bg-background hover:bg-surface h-8 gap-1.5 rounded-lg pl-2.5 pr-2 text-xs font-medium shadow-2xs',
      )}
      aria-label="Examples"
    >
      <BookOpen class="text-muted-foreground size-3.5 shrink-0" />
      <span class="cy-label -my-0.5 max-w-32 truncate py-0.5 sm:max-w-44">
        {activeExample ? activeExample.title : 'Examples'}
      </span>
      <ChevronDown class="text-muted-foreground size-3.5 shrink-0" />
    </DropdownMenu.Trigger>
    <DropdownMenu.Content align="start" class="max-h-[min(32rem,75vh)] w-80">
      <DropdownMenu.Item onclick={() => playground.resetToSample()}>
        <RotateCcw class="text-muted-foreground size-3.5" />
        <span>Reset to {entryLabel(playground.entry)} sample</span>
      </DropdownMenu.Item>
      <DropdownMenu.Separator />
      {@render runnable('Runnable programs', runnableExamples)}
      {@render runnable('Garbage collection', gcExamples)}
      <DropdownMenu.Label>Language &amp; compiler</DropdownMenu.Label>
      {#each languageExamples as example (example.title)}
        {const active = $derived(activeExample?.title === example.title)}
        <DropdownMenu.Item onclick={() => openExample(example)} class="items-start gap-2 py-2">
          <span class="mt-0.5 flex size-4 shrink-0 items-center justify-center">
            {#if active}
              <Check class="text-brand size-3.5" />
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

  <!-- Right controls -->
  <div class="ml-auto flex items-center gap-1.5">
    {#if report}
      {#if playground.entry === 'file'}
        {#if playground.runningSlow}
          <Button
            size="sm"
            variant="destructive"
            class="h-8 gap-1.5 rounded-lg px-3 text-xs font-medium"
            onclick={() => playground.stopRun()}
            title="Stop the running program"
          >
            <Square class="size-3 fill-current" />
            <span class="cy-label">Stop</span>
          </Button>
        {:else if problemCounts.errors > 0}
          <button
            type="button"
            class="bg-destructive/12 text-destructive border-destructive/25 hover:bg-destructive/18 focus-visible:ring-ring inline-flex h-8 cursor-pointer items-center gap-1.5 rounded-lg border px-3 text-xs font-medium transition-colors outline-none focus-visible:ring-2"
            onclick={() => playground.openProblems(null)}
            title="Fix compiler errors before running (⌘/Ctrl+Enter)"
          >
            <CircleAlert class="size-3.5 shrink-0" />
            <span class="cy-label tabular-nums">{count(problemCounts.errors, 'error')}</span>
          </button>
        {:else}
          <button
            type="button"
            class="bg-brand text-brand-foreground hover:bg-brand/90 focus-visible:ring-ring inline-flex h-8 cursor-pointer items-center gap-2 rounded-lg pl-3 pr-3 text-xs font-medium shadow-xs transition-colors outline-none focus-visible:ring-2 sm:pr-1.5"
            onclick={() => playground.runAndShow()}
            title="Run main (⌘/Ctrl+Enter)"
          >
            <Play class="size-3 shrink-0 fill-current" />
            <span class="cy-label">Run</span>
            <kbd
              class="border-brand-foreground/25 bg-brand-foreground/10 text-brand-foreground hidden h-5 items-center justify-center gap-1 rounded-[5px] border px-1.5 sm:inline-flex"
              aria-hidden="true"
            >
              <Command class="size-3 shrink-0 stroke-[2]" />
              <CornerDownLeft class="size-3 shrink-0 stroke-[2]" />
            </kbd>
          </button>
        {/if}
      {/if}
    {:else if !playground.error}
      <span class="text-muted-foreground flex items-center gap-1.5 text-xs" role="status">
        <LoaderCircle class="size-3.5 animate-spin" />
        <span class="hidden sm:inline">Loading</span>
      </span>
    {/if}

    <span class="bg-border mx-0.5 hidden h-4 w-px sm:inline-block" aria-hidden="true"></span>

    <Button
      variant="ghost"
      size="sm"
      class="hidden h-8 gap-1.5 px-2.5 text-xs sm:inline-flex"
      onclick={share}
      title="Copy a link to this code"
    >
      <Share2 class="size-3.5" />
      <span class="cy-label hidden md:inline">Share</span>
    </Button>

    <Button
      variant="ghost"
      size="icon-sm"
      class="hidden size-7.5 sm:inline-flex"
      onclick={onOpenShortcuts}
      aria-label="Keyboard shortcuts"
      title="Keyboard shortcuts (?)"
    >
      <Keyboard class="size-3.5" />
    </Button>

    <Button
      variant="ghost"
      size="icon-sm"
      class="hidden size-7.5 sm:inline-flex"
      onclick={toggleTheme}
      aria-label={dark ? 'Switch to light theme' : 'Switch to dark theme'}
      title={dark ? 'Switch to light theme' : 'Switch to dark theme'}
    >
      {#if dark}<Sun class="size-3.5" />{:else}<Moon class="size-3.5" />{/if}
    </Button>

    <DropdownMenu.Root>
      <DropdownMenu.Trigger
        class={cn(buttonVariants({ variant: 'ghost', size: 'icon-sm' }), 'size-7.5 sm:hidden')}
        aria-label="More"
      >
        <Ellipsis class="size-4" />
      </DropdownMenu.Trigger>
      <DropdownMenu.Content align="end" class="w-52">
        <DropdownMenu.Item onclick={share}><Share2 class="size-3.5" /> Copy a share link</DropdownMenu.Item>
        <DropdownMenu.Item onclick={onOpenShortcuts}><Keyboard class="size-3.5" /> Keyboard shortcuts</DropdownMenu.Item>
        <DropdownMenu.Item onclick={toggleTheme}>
          {#if dark}<Sun class="size-3.5" /> Light mode{:else}<Moon class="size-3.5" /> Dark mode{/if}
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
    class="bg-foreground text-background fixed bottom-10 left-1/2 z-50 -translate-x-1/2 rounded-md px-3 py-1.5 text-xs font-medium shadow-lg"
  >
    {notice === 'copied' ? 'Share link copied to clipboard' : 'Share link updated in address bar'}
  </div>
{/if}
