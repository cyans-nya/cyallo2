<script lang="ts">
  import { highlightSexpr, prettySexpr } from '$lib/sexpr'

  /** A one-line S-expression dump, from the parser or the HIR printer. */
  let { text }: { text: string } = $props()

  const segments = $derived(highlightSexpr(prettySexpr(text)))
</script>

<pre class="p-3 font-mono text-xs">{#each segments as s, i (i)}{#if s.cls}<span class={s.cls}
        >{s.text}</span
      >{:else}{s.text}{/if}{/each}</pre>
