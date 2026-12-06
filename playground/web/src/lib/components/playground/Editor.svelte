<script lang="ts">
  import { onMount } from 'svelte'
  import { Check, ChevronDown, Copy, FileCode2, RotateCcw } from '@lucide/svelte'
  import { Button, buttonVariants } from '$lib/components/ui/button'
  import * as DropdownMenu from '$lib/components/ui/dropdown-menu'
  import { createEditor, type EditorHandle, type Mark, type Problem } from '$lib/editor'
  import { STAGE_LABELS } from '$lib/problems'
  import { ENTRIES, entryLabel, type Entry } from '$lib/sample'
  import { playground } from '$lib/state.svelte'
  import { cn } from '$lib/utils'

  const COPIED_MS = 1500

  let host: HTMLDivElement
  let editor: EditorHandle | null = null
  let copied = $state(false)

  const bufferName = $derived(playground.entry === 'file' ? 'main.ya' : `${entryLabel(playground.entry).toLowerCase()}.ya`)

  async function copySource() {
    try {
      await navigator.clipboard.writeText(playground.source)
      copied = true
      setTimeout(() => (copied = false), COPIED_MS)
    } catch {
      // Clipboard unavailable.
    }
  }

  onMount(() => {
    const map = () => playground.map
    editor = createEditor(
      host,
      playground.source,
      (text) => playground.setSource(text),
      (pos) => {
        // The editor reports UTF-16 positions; the report uses bytes.
        playground.cursor = new TextEncoder().encode(map().text.slice(0, pos)).length
      },
      () => {
        if (playground.problemCounts.errors > 0) playground.openProblems(null)
        else playground.runAndShow()
      },
    )
    playground.selectInEditor = (r) => editor?.select(map().utf16(r.start), map().utf16(r.end))
    // Replacing the whole text goes through the editor, which then reports
    // the change back like any edit.
    playground.replaceEditorText = (text) => editor?.replace(text)
    return () => editor?.destroy()
  })

  // Token colours and diagnostic underlines, rebuilt for each report.
  $effect(() => {
    const report = playground.report
    const map = playground.map
    if (!editor || !report) return
    const marks: Mark[] = []
    const problems: Problem[] = []
    for (const t of report.tokens) {
      if (t.class) marks.push({ from: map.utf16(t.start), to: map.utf16(t.end), class: `tok-${t.class}` })
    }
    for (const d of playground.problems) {
      if (d.start === null || d.end === null) continue
      const from = map.utf16(d.start)
      // An empty span (such as at the end of input) still gets one character.
      const to = Math.max(map.utf16(d.end), from + 1)
      marks.push({ from, to, class: d.severity === 'warning' ? 'cy-warning' : 'cy-diagnostic' })
      problems.push({
        from,
        to,
        stage: STAGE_LABELS[d.stage],
        severity: d.severity,
        code: d.code,
        message: d.message,
      })
    }
    editor.setMarks(marks)
    editor.setProblems(problems)
  })

  $effect(() => {
    const h = playground.hover
    const map = playground.map
    editor?.setHover(h ? { from: map.utf16(h.start), to: map.utf16(h.end) } : null)
  })
</script>

<div class="flex h-full flex-col">
  <div class="bg-surface flex h-9.5 shrink-0 items-center gap-2 border-b px-3 text-xs">
    <div class="flex min-w-0 items-center gap-1.5">
      <FileCode2 class="text-brand size-3.5 shrink-0" />
      <span class="cy-label text-foreground -my-0.5 truncate py-0.5 font-mono text-xs font-medium">{bufferName}</span>
    </div>

    <span class="bg-border h-3.5 w-px shrink-0" aria-hidden="true"></span>

    <DropdownMenu.Root>
      <DropdownMenu.Trigger
        class={cn(
          buttonVariants({ variant: 'ghost', size: 'xs' }),
          'text-muted-foreground hover:text-foreground h-6 gap-1 px-1.5 text-xs font-normal',
        )}
        aria-label="Parse as {entryLabel(playground.entry)}"
        title="Choose compiler entry point"
      >
        <span class="cy-label hidden sm:inline">Parse as</span>
        <span class="cy-label text-foreground font-medium">{entryLabel(playground.entry)}</span>
        <ChevronDown class="size-3 opacity-70" />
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

    <div class="ml-auto flex shrink-0 items-center gap-0.5">
      <Button variant="ghost" size="icon-xs" onclick={copySource} title={copied ? 'Copied' : 'Copy source'}>
        {#if copied}
          <Check class="text-success size-3.5" />
        {:else}
          <Copy class="size-3.5" />
        {/if}
      </Button>
      <Button
        variant="ghost"
        size="icon-xs"
        onclick={() => playground.resetToSample()}
        title="Reset to {entryLabel(playground.entry)} sample"
      >
        <RotateCcw class="size-3.5" />
      </Button>
    </div>
  </div>

  <div class="min-h-0 flex-1 overflow-hidden" bind:this={host}></div>
</div>
