<script lang="ts">
  import { playground } from '$lib/state.svelte'
  import EmptyState from './EmptyState.svelte'
  import TreePane from './TreePane.svelte'

  const ast = $derived(playground.report?.ast ?? null)
</script>

{#if !ast}
  <EmptyState title="No AST for Tokens only">
    <p>The source is only lexed. Choose another kind under <em>Parse as</em> to parse it.</p>
  </EmptyState>
{:else}
  <TreePane root={ast.root} text={ast.text} bind:view={playground.astView} label="AST">
    {#snippet toolbar()}
      <span class="shrink-0">Parsed as <span class="text-foreground">{ast.entry}</span></span>
    {/snippet}
  </TreePane>
{/if}
