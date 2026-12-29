<!-- The limits of a run: work, the heap and the stacks, and how often the
     collector runs. -->
<script lang="ts">
  import { ChevronDown, RotateCcw } from '@lucide/svelte'
  import { buttonVariants } from '$lib/components/ui/button'
  import * as DropdownMenu from '$lib/components/ui/dropdown-menu'
  import { formatSize, GC_STRESS, parseSize, SIZE_LIMITS, type GcStress } from '$lib/limits'
  import { customWorkLimit, parseWorkBudget, playground, WORK_LIMITS } from '$lib/state.svelte'
  import { cn } from '$lib/utils'
  import CustomLimit from './CustomLimit.svelte'

  let open = $state(false)

  const work = $derived(playground.workLimit)
  const limits = $derived(playground.limits)
  const stress = $derived(GC_STRESS.find((s) => s.value === limits.stress) ?? GC_STRESS[0])

  /** What the trigger names: each limit that isn't the default. */
  const changed = $derived.by(() => {
    const parts: string[] = []
    if (work.label !== 'Default') parts.push(`work ${work.budget ?? 'unlimited'}`)
    for (const l of SIZE_LIMITS) {
      if (limits[l.key] !== l.fallback) parts.push(`${l.short} ${formatSize(limits[l.key])}`)
    }
    if (limits.stress !== 'off') parts.push(`stress ${limits.stress}`)
    return parts.join(', ')
  })
</script>

{#snippet trigger(title: string, value: string)}
  <DropdownMenu.SubTrigger>
    <span>{title}</span>
    <span class="text-muted-foreground ml-auto pl-3 font-mono text-xs tabular-nums">{value}</span>
  </DropdownMenu.SubTrigger>
{/snippet}

<DropdownMenu.Root bind:open>
  <DropdownMenu.Trigger
    class={cn(buttonVariants({ variant: 'ghost', size: 'xs' }), 'min-w-0 shrink gap-1')}
    title="What a run may use before it stops"
  >
    <span class="cy-label truncate">
      Limits: <span class="text-foreground font-medium">{changed || 'defaults'}</span>
    </span>
    <ChevronDown class="text-muted-foreground size-3.5 shrink-0" />
  </DropdownMenu.Trigger>
  <DropdownMenu.Content align="start" class="w-64">
    <DropdownMenu.Sub>
      {@render trigger('Work budget', work.budget ?? 'none')}
      <DropdownMenu.SubContent class="w-56">
        <DropdownMenu.RadioGroup
          value={work.label}
          onValueChange={(v) => {
            const limit = WORK_LIMITS.find((l) => l.label === v)
            if (limit) playground.setWorkLimit(limit)
          }}
        >
          {#each WORK_LIMITS as limit (limit.label)}
            <DropdownMenu.RadioItem value={limit.label}>
              <span class="font-medium">{limit.label}</span>
              {#if limit.budget}
                <span class="text-muted-foreground ml-auto font-mono tabular-nums">{limit.budget}</span>
              {/if}
            </DropdownMenu.RadioItem>
          {/each}
        </DropdownMenu.RadioGroup>
        <DropdownMenu.Separator />
        <CustomLimit
          id="custom-work-limit"
          label="Custom budget"
          placeholder="e.g. 500M, 1.5G"
          current={work.label === 'Custom' ? (work.budget ?? '') : ''}
          problem="Enter a positive number (optional K, M, G)."
          apply={(raw) => {
            const parsed = parseWorkBudget(raw)
            if (parsed === null) return false
            playground.setWorkLimit(customWorkLimit(parsed))
            open = false
            return true
          }}
        />
      </DropdownMenu.SubContent>
    </DropdownMenu.Sub>

    {#each SIZE_LIMITS as size (size.key)}
      <DropdownMenu.Sub>
        {@render trigger(size.title, formatSize(limits[size.key]))}
        <DropdownMenu.SubContent class="w-52">
          <DropdownMenu.RadioGroup
            value={String(limits[size.key])}
            onValueChange={(v) => playground.setLimits({ [size.key]: Number(v) })}
          >
            {#each size.presets as bytes (bytes)}
              <DropdownMenu.RadioItem value={String(bytes)}>
                <span class="font-mono tabular-nums">{formatSize(bytes)}</span>
                {#if bytes === size.fallback}
                  <span class="text-muted-foreground ml-auto text-xs">default</span>
                {/if}
              </DropdownMenu.RadioItem>
            {/each}
          </DropdownMenu.RadioGroup>
          <DropdownMenu.Separator />
          <CustomLimit
            id="custom-{size.key}-limit"
            label="Custom size"
            placeholder="e.g. 512K, 32M"
            current={size.presets.includes(limits[size.key]) ? '' : formatSize(limits[size.key])}
            problem="Enter 1 KiB to 1 GiB (K, M or G)."
            apply={(raw) => {
              const bytes = parseSize(raw)
              if (bytes === null) return false
              playground.setLimits({ [size.key]: bytes })
              open = false
              return true
            }}
          />
        </DropdownMenu.SubContent>
      </DropdownMenu.Sub>
    {/each}

    <DropdownMenu.Sub>
      {@render trigger('GC stress', stress.label)}
      <DropdownMenu.SubContent class="w-56">
        <DropdownMenu.RadioGroup
          value={limits.stress}
          onValueChange={(v) => playground.setLimits({ stress: v as GcStress })}
        >
          {#each GC_STRESS as option (option.value)}
            <DropdownMenu.RadioItem value={option.value}>
              <span class="font-medium">{option.label}</span>
              <span class="text-muted-foreground ml-auto text-xs">{option.hint}</span>
            </DropdownMenu.RadioItem>
          {/each}
        </DropdownMenu.RadioGroup>
      </DropdownMenu.SubContent>
    </DropdownMenu.Sub>

    <DropdownMenu.Separator />
    <DropdownMenu.Item onSelect={() => playground.resetLimits()}>
      <RotateCcw class="size-3.5" />
      Reset to defaults
    </DropdownMenu.Item>
  </DropdownMenu.Content>
</DropdownMenu.Root>
