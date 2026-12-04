<script lang="ts">
  import { onMount } from 'svelte'
  import { createEditor, type EditorHandle, type Mark, type Problem } from '$lib/editor'
  import { STAGE_LABELS } from '$lib/problems'
  import { playground } from '$lib/state.svelte'

  let host: HTMLDivElement
  let editor: EditorHandle | null = null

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
      () => playground.runAndShow(),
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

<div class="h-full w-full overflow-hidden" bind:this={host}></div>
