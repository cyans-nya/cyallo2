<script lang="ts">
  import { Switch } from '$lib/components/ui/switch'
  import { keepInView, rowKeys } from '$lib/keyboard'
  import { count, ROWS_PER_PAGE } from '$lib/output'
  import { contains, playground } from '$lib/state.svelte'
  import EmptyState from './EmptyState.svelte'
  import PaneToolbar from './PaneToolbar.svelte'

  let limit = $state(ROWS_PER_PAGE)

  const rows = $derived(
    (playground.report?.tokens ?? [])
      .map((t, index) => ({ t, index }))
      .filter((r) => playground.showTrivia || !r.t.trivia),
  )

  function text(start: number, end: number): string {
    const s = playground.map.slice(start, end)
    return s.replace(/\n/g, '↵').replace(/\r/g, '␍').replace(/\t/g, '⇥')
  }
</script>

<div class="flex h-full flex-col">
  <PaneToolbar>
    <Switch id="trivia" bind:checked={playground.showTrivia} />
    <label for="trivia" class="whitespace-nowrap">Whitespace and comments</label>
    <span class="ml-auto shrink-0 tabular-nums">{count(rows.length, 'token')}</span>
  </PaneToolbar>
  {#if rows.length === 0}
    <EmptyState title="No tokens"><p>The source is empty.</p></EmptyState>
  {:else}
    <!-- svelte-ignore a11y_no_noninteractive_tabindex (a scrolling pane must take focus, so it can be scrolled and its rows reached with the keyboard) -->
    <div class="cy-pane min-h-0 flex-1 overflow-auto font-mono text-xs" tabindex="0" {@attach rowKeys}>
      <table class="w-full border-collapse" aria-label="Tokens">
        <thead class="bg-surface/95 text-muted-foreground sticky top-0 text-left backdrop-blur-xs">
          <tr class="border-b">
            <th class="px-3 py-1.5 font-normal">#</th>
            <th class="px-3 py-1.5 font-normal">Kind</th>
            <th class="px-3 py-1.5 font-normal">Location</th>
            <th class="px-3 py-1.5 font-normal">Text</th>
          </tr>
        </thead>
        <tbody>
          {#each rows.slice(0, limit) as { t, index } (index)}
            {const active = $derived(contains(t, playground.cursor))}
            {const pos = $derived(playground.map.lineCol(t.start))}
            <tr
              class="cy-row border-b last:border-b-0"
              aria-current={active ? 'true' : undefined}
              tabindex="-1"
              data-row
              {@attach keepInView(active)}
              onmouseenter={() => (playground.hover = t)}
              onmouseleave={() => (playground.hover = null)}
              onfocus={() => (playground.hover = t)}
              onblur={() => (playground.hover = null)}
              onclick={() => playground.selectInEditor(t)}
              onkeydown={(e) => e.key === 'Enter' && playground.selectInEditor(t)}
            >
              <td class="text-muted-foreground px-3 py-1 tabular-nums">{index}</td>
              <td class="px-3 py-1"><span class="tok-{t.class ?? 'None'}">{t.kind}</span></td>
              <td class="text-muted-foreground px-3 py-1 whitespace-nowrap tabular-nums">
                <span>{pos.line}:{pos.col}</span>
                <span class="opacity-60"> · {t.start}..{t.end}</span>
              </td>
              <td class="max-w-80 truncate px-3 py-1 whitespace-pre">{text(t.start, t.end)}</td>
            </tr>
          {/each}
        </tbody>
      </table>
      {#if rows.length > limit}
        <button
          class="text-muted-foreground hover:text-foreground w-full py-2 hover:underline"
          onclick={() => (limit += ROWS_PER_PAGE)}
        >
          Show {Math.min(ROWS_PER_PAGE, rows.length - limit).toLocaleString('en-US')} more of {(
            rows.length - limit
          ).toLocaleString('en-US')}
        </button>
      {/if}
    </div>
  {/if}
</div>
