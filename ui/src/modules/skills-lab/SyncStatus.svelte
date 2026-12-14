<script module lang="ts">
  import Icon, { type IconName } from '../../lib/components/Icon.svelte';
  import type { SyncState } from './skillGroups';

  const states: Record<SyncState, { icon: IconName; label: string }> = {
    in_sync: { icon: 'check', label: 'In sync' },
    drifted: { icon: 'warning', label: 'Drifted' },
    single: { icon: 'file', label: 'One copy' },
    unknown: { icon: 'clock', label: 'Not compared' },
  };
</script>

<script lang="ts">
  // Compact rows carry the longer spoken state after the skill name.
  let { state, compact = false, title }: {
    state: SyncState;
    compact?: boolean;
    title?: string;
  } = $props();
</script>

<span class="sync {state}" data-sync={state} title={title || states[state].label} aria-hidden={compact}>
  <Icon name={states[state].icon} size={13} />
  {#if !compact}{states[state].label}{/if}
</span>

<style>
  .sync {
    display: inline-flex;
    flex: none;
    align-items: center;
    gap: 4px;
    white-space: nowrap;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .in_sync { color: var(--success); }
  .drifted { color: var(--warning); }
</style>
