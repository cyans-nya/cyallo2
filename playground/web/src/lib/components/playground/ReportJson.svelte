<script lang="ts">
  import { Check, Copy } from '@lucide/svelte'
  import { Button } from '$lib/components/ui/button'
  import { playground } from '$lib/state.svelte'
  import PaneToolbar from './PaneToolbar.svelte'

  /** How long the button shows that it copied. */
  const COPIED_MS = 1500
  const BYTES_PER_KB = 1024

  const json = $derived(JSON.stringify(playground.report, null, 2))
  const kilobytes = $derived(new TextEncoder().encode(json).length / BYTES_PER_KB)
  let copied = $state(false)

  async function copy() {
    try {
      await navigator.clipboard.writeText(json)
      copied = true
      setTimeout(() => (copied = false), COPIED_MS)
    } catch {
      // The text can still be selected by hand.
    }
  }
</script>

<div class="flex h-full flex-col">
  <PaneToolbar>
    <span class="shrink-0">The whole report</span>
    <span class="ml-auto shrink-0 tabular-nums">{kilobytes.toFixed(1)} KB</span>
    <Button variant="ghost" size="xs" onclick={copy}>
      {#if copied}<Check /> Copied{:else}<Copy /> Copy{/if}
    </Button>
  </PaneToolbar>
  <!-- svelte-ignore a11y_no_noninteractive_tabindex (a scrolling pane must take focus, so it can be scrolled and its rows reached with the keyboard) -->
  <pre class="cy-pane min-h-0 flex-1 overflow-auto p-3 font-mono text-xs" tabindex="0">{json}</pre>
</div>
