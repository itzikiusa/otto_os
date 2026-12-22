<script lang="ts">
  // Every flow, the person's own first, with its icon and what it does.
  // "Default" follows the kind (and the workspace's settings).
  import type { FlowPreset } from '../../../lib/api/types';
  import type { IconName } from '../../../lib/components/Icon.svelte';
  import { presetIcon } from '../flows/flowModel';
  import PickerButton from './PickerButton.svelte';
  import PickerPopover from './PickerPopover.svelte';
  import { flowRows, type PickerRow } from './pickerModel';

  interface Props {
    presets: readonly FlowPreset[];
    loading?: boolean;
    error?: string | null;
    onretry?: () => void;
    /** null = the default for the kind. */
    value: string | null;
    /** What null runs, when known. */
    defaultFlow?: { name: string; icon: string } | null;
    /** "Default for Bug". */
    defaultLabel: string;
    label?: string;
    disabled?: boolean;
    onchange: (id: string | null) => void;
    /** Offers "New flow…" at the foot. */
    onnew?: () => void;
    testid?: string;
  }
  let { presets, loading = false, error = null, onretry, value, defaultFlow = null, defaultLabel, label = 'Flow', disabled = false, onchange, onnew, testid = 'factory-flow' }: Props = $props();

  let open = $state(false);
  let q = $state('');
  let button = $state<HTMLButtonElement>();
  const picked = $derived(value ? (presets.find((p) => p.id === value) ?? null) : null);
  const rows = $derived.by((): PickerRow<FlowPreset | null>[] => [
    ...(q.trim() ? [] : [{ id: '', group: 'Default', title: defaultFlow ? defaultFlow.name : 'Otto’s choice', detail: defaultLabel, icon: presetIcon(defaultFlow?.icon), value: null }]),
    ...flowRows(presets, q).map((r) => ({ ...r, icon: presetIcon(r.icon) as string })),
  ]);
  const title = $derived(value ? (picked?.name ?? 'A flow that was deleted') : (defaultFlow?.name ?? 'Otto’s choice'));
  const detail = $derived(value ? (picked?.description ?? 'Choose another flow') : defaultLabel);
  const icon = $derived<IconName>(presetIcon(value ? picked?.icon : defaultFlow?.icon));
</script>

<PickerButton bind:el={button} {label} {title} {detail} {icon} {open} {disabled} {testid} onclick={() => { open = !open; q = ''; }} />
{#if open && button}
  <PickerPopover
    anchor={button}
    label="Flows"
    placeholder="Filter flows"
    {rows}
    query={q}
    selectedId={value ?? ''}
    {loading}
    {error}
    {onretry}
    emptyText="No flow matches."
    onquery={(v) => (q = v)}
    onpick={(r) => { open = false; onchange(r.value?.id ?? null); }}
    onclose={() => (open = false)}
    testid="{testid}-list"
  >
    {#snippet footer()}
      {#if onnew}<button type="button" class="btn small" data-testid="factory-flow-new" onclick={() => { open = false; onnew?.(); }}>New flow…</button>{/if}
    {/snippet}
  </PickerPopover>
{/if}
