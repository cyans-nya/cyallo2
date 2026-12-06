<script lang="ts">
  import { onMount } from 'svelte'
  import { Keyboard, X } from '@lucide/svelte'

  let { open = $bindable(false) }: { open?: boolean } = $props()

  let dialogEl: HTMLDialogElement | null = null

  const GROUPS = [
    {
      title: 'Execution & Workspace',
      items: [
        { keys: ['⌘ / Ctrl', 'Enter'], label: 'Run main (File mode)' },
        { keys: ['?'], label: 'Open keyboard shortcuts' },
      ],
    },
    {
      title: 'Editor',
      items: [
        { keys: ['F8'], label: 'Jump to next problem' },
        { keys: ['Shift', 'F8'], label: 'Jump to previous problem' },
        { keys: ['Tab'], label: 'Indent selection' },
      ],
    },
    {
      title: 'Inspector Panes',
      items: [
        { keys: ['↑', '↓'], label: 'Move between rows' },
        { keys: ['Home', 'End'], label: 'First / last row' },
        { keys: ['Enter'], label: 'Select row range in editor' },
        { keys: ['←', '→'], label: 'Fold / unfold tree node (or jump to AIR def)' },
      ],
    },
  ] as const

  $effect(() => {
    if (!dialogEl) return
    if (open && !dialogEl.open) {
      dialogEl.showModal()
    } else if (!open && dialogEl.open) {
      dialogEl.close()
    }
  })

  onMount(() => {
    const dialog = dialogEl
    if (!dialog) return

    const onClose = () => {
      dialog.returnValue = ''
      open = false
    }
    dialog.addEventListener('close', onClose)

    // Fallback for click-outside dismissal where `closedby="any"` is unsupported.
    let cleanupOutside: (() => void) | undefined
    if (!('closedBy' in HTMLDialogElement.prototype)) {
      const outside = (e: PointerEvent) => {
        const r = dialog.getBoundingClientRect()
        return e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom
      }
      let pressedOutside = false
      const onDown = (e: PointerEvent) => {
        pressedOutside = outside(e)
      }
      const onUp = (e: PointerEvent) => {
        if (pressedOutside && outside(e)) dialog.close()
      }
      dialog.addEventListener('pointerdown', onDown)
      dialog.addEventListener('pointerup', onUp)
      cleanupOutside = () => {
        dialog.removeEventListener('pointerdown', onDown)
        dialog.removeEventListener('pointerup', onUp)
      }
    }

    return () => {
      dialog.removeEventListener('close', onClose)
      cleanupOutside?.()
    }
  })
</script>

<!-- svelte-ignore a11y_autofocus -->
<dialog
  bind:this={dialogEl}
  {...{ closedby: 'any' } as Record<string, string>}
  aria-labelledby="shortcuts-dialog-title"
  class="cy-dialog bg-popover text-popover-foreground m-auto w-[min(28rem,calc(100vw-2rem))] rounded-xl border p-0 shadow-2xl"
>
  <div class="bg-surface flex items-center gap-2 border-b px-4 py-3">
    <Keyboard class="text-muted-foreground size-4 shrink-0" />
    <h1 id="shortcuts-dialog-title" class="text-sm font-semibold tracking-tight">Keyboard shortcuts</h1>
    <form method="dialog" class="ml-auto">
      <button
        type="submit"
        autofocus
        aria-label="Close shortcuts"
        class="text-muted-foreground hover:bg-accent hover:text-foreground focus-visible:ring-ring/60 inline-flex size-7 cursor-pointer items-center justify-center rounded-md transition-colors outline-none focus-visible:ring-2"
      >
        <X class="size-4" />
      </button>
    </form>
  </div>

  <div class="divide-y px-4 py-1">
    {#each GROUPS as group (group.title)}
      <section class="py-3">
        <h2 class="text-muted-foreground mb-2 text-[11px] font-medium tracking-wider uppercase">{group.title}</h2>
        <ul class="space-y-2">
          {#each group.items as item (item.label)}
            <li class="flex items-center justify-between gap-4 text-xs">
              <span class="text-foreground">{item.label}</span>
              <span class="flex shrink-0 items-center gap-1">
                {#each item.keys as k, i (k)}
                  {#if i > 0}<span class="text-muted-foreground text-[10px]">+</span>{/if}
                  <kbd class="cy-kbd">{k}</kbd>
                {/each}
              </span>
            </li>
          {/each}
        </ul>
      </section>
    {/each}
  </div>
</dialog>
