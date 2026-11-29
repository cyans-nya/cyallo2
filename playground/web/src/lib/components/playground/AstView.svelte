<script lang="ts">
  import type { AstNode } from '$lib/analysis'
  import * as Tabs from '$lib/components/ui/tabs'
  import { prettySexpr } from '$lib/sexpr'
  import { pathTo, playground } from '$lib/state.svelte'
  import AstNodeView from './AstNodeView.svelte'

  const ast = $derived(playground.report?.ast ?? null)
  const path = $derived(ast?.root ? pathTo(ast.root, playground.cursor) : new Set<AstNode>())
  let view = $state('tree')
</script>

{#if !ast}
  <div class="text-muted-foreground p-4 text-sm">
    <p>Only tokens are shown. Choose another kind above to parse the source.</p>
  </div>
{:else}
  <Tabs.Root bind:value={view} class="flex h-full flex-col gap-0">
    <div class="flex items-center gap-2 border-b px-3 py-1.5">
      <span class="text-muted-foreground text-xs">Parsed as {ast.entry}</span>
      <Tabs.List class="ml-auto h-7">
        <Tabs.Trigger value="tree" class="text-xs">Tree</Tabs.Trigger>
        <Tabs.Trigger value="text" class="text-xs" disabled={!ast.text}>Text</Tabs.Trigger>
        <Tabs.Trigger value="json" class="text-xs">JSON</Tabs.Trigger>
      </Tabs.List>
    </div>
    <Tabs.Content value="tree" class="min-h-0 flex-1 overflow-auto p-2" role="tree">
      {#if ast.root}
        <AstNodeView node={ast.root} {path} />
      {:else}
        <p class="text-muted-foreground p-2 text-sm">Nothing was parsed.</p>
      {/if}
    </Tabs.Content>
    <Tabs.Content value="text" class="min-h-0 flex-1 overflow-auto">
      <pre class="p-3 font-mono text-xs">{prettySexpr(ast.text ?? '')}</pre>
    </Tabs.Content>
    <Tabs.Content value="json" class="min-h-0 flex-1 overflow-auto">
      <pre class="p-3 font-mono text-xs">{JSON.stringify(ast.root, null, 2)}</pre>
    </Tabs.Content>
  </Tabs.Root>
{/if}
