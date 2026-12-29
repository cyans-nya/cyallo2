<!-- A field for a limit that no preset gives, inside a menu. -->
<script lang="ts">
  import { Button } from '$lib/components/ui/button'

  interface Props {
    id: string
    label: string
    placeholder: string
    /** What the field starts with: the custom limit now set, if one is. */
    current: string
    problem: string
    /** Sets the limit `raw` names, or says it names none. */
    apply: (raw: string) => boolean
  }

  let { id, label, placeholder, current, problem, apply }: Props = $props()

  // Only what it starts with: what is typed is the field's own.
  // svelte-ignore state_referenced_locally
  let text = $state(current)
  let invalid = $state(false)

  function submit(e: SubmitEvent) {
    e.preventDefault()
    invalid = !apply(text)
  }
</script>

<form class="space-y-1.5 px-2 py-1.5" onsubmit={submit}>
  <label for={id} class="text-muted-foreground block text-[11px] font-medium">{label}</label>
  <div class="flex items-center gap-1.5">
    <input
      {id}
      type="text"
      {placeholder}
      bind:value={text}
      oninput={() => (invalid = false)}
      onkeydown={(e) => {
        // The menu would take the letters as a search for an item.
        if (e.key !== 'Escape') e.stopPropagation()
      }}
      class="bg-background border-input placeholder:text-muted-foreground/70 focus-visible:ring-ring/60 h-7 w-28 min-w-0 flex-1 rounded-md border px-2 font-mono text-xs outline-none focus-visible:ring-2 {invalid
        ? 'border-destructive'
        : ''}"
    />
    <Button type="submit" size="xs" variant="secondary">Set</Button>
  </div>
  {#if invalid}
    <p class="text-destructive max-w-48 text-[11px]" aria-live="polite">{problem}</p>
  {/if}
</form>
