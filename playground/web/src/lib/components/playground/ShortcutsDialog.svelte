<script lang="ts">
  import { onMount } from 'svelte'
  import {
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    ArrowUp,
    Command,
    CornerDownLeft,
    Keyboard,
    X,
  } from '@lucide/svelte'

  let { open = $bindable(false) }: { open?: boolean } = $props()

  let dialogEl: HTMLDialogElement | null = null

  type KeyIcon = 'command' | 'enter' | 'up' | 'down' | 'left' | 'right'
  type KeyToken =
    | { kind: 'icon'; icon: KeyIcon; label: string }
    | { kind: 'text'; text: string }
    | { kind: 'sep'; text: '+' | '/' }

  interface ShortcutItem {
    label: string
    tokens: readonly KeyToken[]
  }

  const GROUPS: readonly { title: string; items: readonly ShortcutItem[] }[] = [
    {
      title: 'Execution & Workspace',
      items: [
        {
          label: 'Run main (File mode)',
          tokens: [
            { kind: 'icon', icon: 'command', label: 'Command' },
            { kind: 'sep', text: '/' },
            { kind: 'text', text: 'Ctrl' },
            { kind: 'sep', text: '+' },
            { kind: 'icon', icon: 'enter', label: 'Enter' },
          ],
        },
        {
          label: 'Open keyboard shortcuts',
          tokens: [{ kind: 'text', text: '?' }],
        },
      ],
    },
    {
      title: 'Editor',
      items: [
        {
          label: 'Jump to next problem',
          tokens: [{ kind: 'text', text: 'F8' }],
        },
        {
          label: 'Jump to previous problem',
          tokens: [
            { kind: 'text', text: 'Shift' },
            { kind: 'sep', text: '+' },
            { kind: 'text', text: 'F8' },
          ],
        },
        {
          label: 'Indent selection',
          tokens: [{ kind: 'text', text: 'Tab' }],
        },
      ],
    },
    {
      title: 'Inspector Panes',
      items: [
        {
          label: 'Move between rows',
          tokens: [
            { kind: 'icon', icon: 'up', label: 'Up arrow' },
            { kind: 'sep', text: '/' },
            { kind: 'icon', icon: 'down', label: 'Down arrow' },
          ],
        },
        {
          label: 'First / last row',
          tokens: [
            { kind: 'text', text: 'Home' },
            { kind: 'sep', text: '/' },
            { kind: 'text', text: 'End' },
          ],
        },
        {
          label: 'Select row range in editor',
          tokens: [{ kind: 'icon', icon: 'enter', label: 'Enter' }],
        },
        {
          label: 'Fold / unfold tree node (or jump to AIR def)',
          tokens: [
            { kind: 'icon', icon: 'left', label: 'Left arrow' },
            { kind: 'sep', text: '/' },
            { kind: 'icon', icon: 'right', label: 'Right arrow' },
          ],
        },
      ],
    },
  ]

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
    <h1 id="shortcuts-dialog-title" class="cy-label text-sm font-semibold tracking-tight">Keyboard shortcuts</h1>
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
        <h2 class="text-muted-foreground mb-2.5 text-[11px] font-medium tracking-wider uppercase">{group.title}</h2>
        <ul class="space-y-2.5">
          {#each group.items as item (item.label)}
            <li class="flex items-center justify-between gap-4 text-xs">
              <span class="cy-label text-foreground">{item.label}</span>
              <span class="flex shrink-0 items-center gap-1">
                {#each item.tokens as tok, i (i)}
                  {#if tok.kind === 'sep'}
                    <span class="cy-label text-muted-foreground px-0.5 text-[11px]">{tok.text}</span>
                  {:else if tok.kind === 'icon'}
                    <kbd class="cy-kbd cy-kbd-icon" aria-label={tok.label} title={tok.label}>
                      {#if tok.icon === 'command'}
                        <Command class="size-3 shrink-0 stroke-[2]" />
                      {:else if tok.icon === 'enter'}
                        <CornerDownLeft class="size-3 shrink-0 stroke-[2]" />
                      {:else if tok.icon === 'up'}
                        <ArrowUp class="size-3 shrink-0 stroke-[2]" />
                      {:else if tok.icon === 'down'}
                        <ArrowDown class="size-3 shrink-0 stroke-[2]" />
                      {:else if tok.icon === 'left'}
                        <ArrowLeft class="size-3 shrink-0 stroke-[2]" />
                      {:else}
                        <ArrowRight class="size-3 shrink-0 stroke-[2]" />
                      {/if}
                    </kbd>
                  {:else}
                    <kbd class="cy-kbd"><span class="cy-label">{tok.text}</span></kbd>
                  {/if}
                {/each}
              </span>
            </li>
          {/each}
        </ul>
      </section>
    {/each}
  </div>
</dialog>
