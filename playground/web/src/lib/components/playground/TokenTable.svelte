<script lang="ts">
  import { Switch } from '$lib/components/ui/switch'
  import { contains, playground } from '$lib/state.svelte'

  /** Rows are rendered in pages, so a large file stays responsive. */
  const PAGE = 1000

  let showTrivia = $state(false)
  let limit = $state(PAGE)

  const rows = $derived(
    (playground.report?.tokens ?? [])
      .map((t, index) => ({ t, index }))
      .filter((r) => showTrivia || !r.t.trivia),
  )

  function text(start: number, end: number): string {
    const s = playground.map.slice(start, end)
    return s.replace(/\n/g, '↵').replace(/\r/g, '␍').replace(/\t/g, '⇥')
  }

  function scrollIntoView(node: HTMLElement, active: boolean) {
    if (active) node.scrollIntoView({ block: 'nearest' })
    return {
      update(next: boolean) {
        if (next) node.scrollIntoView({ block: 'nearest' })
      },
    }
  }
</script>

<div class="flex h-full flex-col">
  <div class="text-muted-foreground flex items-center gap-2 border-b px-3 py-2 text-xs">
    <Switch id="trivia" bind:checked={showTrivia} />
    <label for="trivia">Show whitespace and comments</label>
    <span class="ml-auto">{rows.length} tokens</span>
  </div>
  <div class="min-h-0 flex-1 overflow-auto font-mono text-xs">
    <table class="w-full border-collapse">
      <thead class="bg-background text-muted-foreground sticky top-0 text-left">
        <tr>
          <th class="px-3 py-1 font-normal">#</th>
          <th class="px-3 py-1 font-normal">Kind</th>
          <th class="px-3 py-1 font-normal">Range</th>
          <th class="px-3 py-1 font-normal">Text</th>
        </tr>
      </thead>
      <tbody>
        {#each rows.slice(0, limit) as { t, index } (index)}
          {@const active = contains(t, playground.cursor)}
          <tr
            class="hover:bg-accent cursor-pointer border-t {active ? 'bg-accent/60' : ''}"
            use:scrollIntoView={active}
            onmouseenter={() => (playground.hover = t)}
            onmouseleave={() => (playground.hover = null)}
            onclick={() => playground.selectInEditor(t)}
          >
            <td class="text-muted-foreground px-3 py-0.5">{index}</td>
            <td class="px-3 py-0.5"><span class="tok-{t.class ?? 'None'}">{t.kind}</span></td>
            <td class="text-muted-foreground px-3 py-0.5 whitespace-nowrap">{t.start}..{t.end}</td>
            <td class="max-w-80 truncate px-3 py-0.5 whitespace-pre">{text(t.start, t.end)}</td>
          </tr>
        {/each}
      </tbody>
    </table>
    {#if rows.length > limit}
      <button class="text-muted-foreground w-full py-2 hover:underline" onclick={() => (limit += PAGE)}>
        Show {Math.min(PAGE, rows.length - limit)} more of {rows.length - limit}
      </button>
    {/if}
  </div>
</div>
