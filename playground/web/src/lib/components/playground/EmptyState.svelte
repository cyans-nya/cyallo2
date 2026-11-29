<script lang="ts">
  import type { Snippet } from 'svelte'
  import { LoaderCircle } from '@lucide/svelte'

  /** What a pane shows when it has nothing to show: a short title and a
   *  sentence or two on why. */
  let {
    title,
    loading = false,
    tone = 'muted',
    children,
  }: {
    title: string
    loading?: boolean
    tone?: 'muted' | 'error'
    children?: Snippet
  } = $props()
</script>

<div class="text-muted-foreground max-w-prose space-y-1.5 p-4 text-sm" role={loading ? 'status' : undefined}>
  <p class="flex items-center gap-2 font-medium {tone === 'error' ? 'text-destructive' : 'text-foreground'}">
    {#if loading}<LoaderCircle class="size-4 animate-spin" />{/if}
    {title}
  </p>
  {@render children?.()}
</div>
