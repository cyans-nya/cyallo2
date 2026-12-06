<script lang="ts">
  import type { Snippet } from 'svelte'
  import { CheckCircle2, CircleAlert, Info, LoaderCircle } from '@lucide/svelte'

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
    tone?: 'muted' | 'error' | 'success'
    children?: Snippet
  } = $props()
</script>

<div
  class="flex h-full min-h-48 flex-col items-center justify-center p-6 text-center"
  role={loading ? 'status' : undefined}
>
  <div class="max-w-sm space-y-2">
    <div
      class="mx-auto mb-3 flex size-9 items-center justify-center rounded-lg border {tone === 'error'
        ? 'border-destructive/25 bg-destructive/10 text-destructive'
        : tone === 'success'
          ? 'border-success/25 bg-success/10 text-success'
          : 'border-border bg-surface text-muted-foreground'}"
      aria-hidden="true"
    >
      {#if loading}
        <LoaderCircle class="size-4 animate-spin" />
      {:else if tone === 'error'}
        <CircleAlert class="size-4" />
      {:else if tone === 'success'}
        <CheckCircle2 class="size-4" />
      {:else}
        <Info class="size-4" />
      {/if}
    </div>
    <p class="text-sm font-medium tracking-tight {tone === 'error' ? 'text-destructive' : 'text-foreground'}">
      {title}
    </p>
    {#if children}
      <div class="text-muted-foreground space-y-1.5 text-xs leading-relaxed">
        {@render children()}
      </div>
    {/if}
  </div>
</div>
