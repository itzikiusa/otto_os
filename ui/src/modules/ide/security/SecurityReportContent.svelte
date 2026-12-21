<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { SecurityScanDetail } from '../../../lib/api/types';
  import { announceShown } from '../../../lib/announce.svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';

  let { detail, error, findingsSection, onretry }: {
    detail: SecurityScanDetail | null;
    error: string;
    findingsSection: Snippet;
    onretry: () => void;
  } = $props();
</script>

{#if !detail && error}
  <EmptyState tone="error" title="Couldn’t load report" body={error} actionLabel="Retry" onaction={onretry} />
{:else if !detail}
  <LoadState what="report" loading empty />
{:else if detail.scan.status === 'failed'}
  <EmptyState tone="error" title="Scan failed" body={detail.scan.error ?? 'Start a new scan to retry.'} />
{:else if detail?.scan.status === 'queued' || detail?.scan.status === 'running'}
  {#if detail.findings.length > 0}
    {@render findingsSection()}
  {/if}
{:else if detail?.scan.status === 'cancelled'}
  <p use:announceShown={'Scan canceled'}>Scan canceled</p>
{:else if detail}
  {@render findingsSection()}
{/if}
