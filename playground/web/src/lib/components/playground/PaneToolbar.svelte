<script lang="ts">
  import type { Snippet } from 'svelte'

  /** The row of controls at the top of an output pane. Every pane uses it,
   *  so they line up when switching tabs. */
  let { children }: { children: Snippet } = $props()
</script>

<div
  class="bg-surface-subtle text-muted-foreground cy-scroll flex h-9.5 shrink-0 items-center gap-2 overflow-x-auto border-b px-3 text-xs"
>
  {@render children()}
</div>
