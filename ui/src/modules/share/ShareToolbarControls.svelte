<script lang="ts">
  // Compact mobile-ready controls for SharePage header (OT-36.04, OT-36.10, OT-36.18, OT-36.19, OT-36.20).
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { SHARE_LOW_DATA_SCROLLBACK } from './shareHelpers';

  interface Props {
    hostLabel: string;
    canType: boolean;
    lowDataScrollback: boolean;
    lowPower: boolean;
    triageOpen?: boolean;
    pendingTriageCount?: number;
    uploadsOpen?: boolean;
    pendingUploadCount?: number;
    onToggleLowData: () => void;
    onToggleTriage?: () => void;
    onToggleUploads?: () => void;
    onOpenOnMac?: () => void;
  }

  let {
    hostLabel,
    canType,
    lowDataScrollback,
    lowPower,
    triageOpen = false,
    pendingTriageCount = 0,
    uploadsOpen = false,
    pendingUploadCount = 0,
    onToggleLowData,
    onToggleTriage,
    onToggleUploads,
    onOpenOnMac,
  }: Props = $props();
</script>

<div class="share-ctrl">
  {#if canType}
    <span class="share-host-wrap" title={hostLabel}>
      <Badge tone="warn" label={hostLabel} />
    </span>
  {/if}
  {#if lowPower}
    <Badge tone="info" label="Low power" />
  {/if}
  <button
    type="button"
    class="btn small share-data-btn"
    aria-pressed={lowDataScrollback}
    title={lowDataScrollback
      ? `Low-data scrollback active (${SHARE_LOW_DATA_SCROLLBACK} lines) — tap for full scrollback`
      : 'Use low-data terminal scrollback on slow mobile connections'}
    onclick={onToggleLowData}
  >
    <Icon name="gauge" size={12} />
    <span>{lowDataScrollback ? 'Low data' : 'Full log'}</span>
  </button>
  {#if onToggleTriage}
    <button
      type="button"
      class="btn small share-data-btn"
      aria-pressed={triageOpen}
      title="Review pending mobile approvals and compact triage decisions"
      onclick={onToggleTriage}
    >
      <Icon name="shield" size={12} />
      <span>Triage{pendingTriageCount > 0 ? ` (${pendingTriageCount})` : ''}</span>
    </button>
  {/if}
  {#if canType && onToggleUploads}
    <button
      type="button"
      class="btn small share-data-btn"
      aria-pressed={uploadsOpen}
      title="Upload files with offset-safe resume across network switches"
      onclick={onToggleUploads}
    >
      <Icon name="arrowUp" size={12} />
      <span>Uploads{pendingUploadCount > 0 ? ` (${pendingUploadCount})` : ''}</span>
    </button>
  {/if}
  {#if onOpenOnMac}
    <button
      type="button"
      class="btn small share-data-btn"
      title="Open this exact session and workspace on your paired Mac"
      onclick={onOpenOnMac}
    >
      <Icon name="external" size={12} />
      <span>Open on Mac</span>
    </button>
  {/if}
</div>

<style>
  .share-ctrl {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-2);
    flex-wrap: wrap;
    flex-shrink: 1;
    min-inline-size: 0;
    max-inline-size: 100%;
  }
  .share-host-wrap {
    display: inline-flex;
    min-inline-size: 0;
    max-inline-size: min(140px, 42vw);
    overflow: hidden;
  }
  .share-host-wrap :global(*) {
    max-inline-size: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .share-data-btn {
    white-space: nowrap;
    flex-shrink: 0;
  }
  @media (pointer: coarse) {
    .share-data-btn {
      min-block-size: var(--hit-min);
    }
  }
</style>
