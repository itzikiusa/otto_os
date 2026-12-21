<script lang="ts">
  import { SvelteSet } from 'svelte/reactivity';
  import type { SftpTransfer } from '../../lib/api/types';
  import { toastError } from '../../lib/toastError';
  import { sftp } from '../../lib/stores/sftp.svelte';
  import { groupTransfers } from './sftpReview';
  import { humanSize, TRANSFER_STATUS } from './sftpBrowserHelpers';

  interface Props {
    connectionId: string;
    items: SftpTransfer[];
    waiting: number;
    canWrite: boolean;
    targetCurrent: () => boolean;
    resume: (transfer: SftpTransfer) => Promise<void>;
  }
  let { connectionId, items, waiting, resume, canWrite, targetCurrent }: Props = $props();

  const dismissedTransfers = new SvelteSet<string>();

  const visibleTransfers = $derived(items.filter((t) => !dismissedTransfers.has(t.id)));
  const hasFinishedTransfers = $derived(
    visibleTransfers.some((t) => !t.resumable && t.status !== 'running' && t.status !== 'finalizing'),
  );
  function clearFinishedTransfers(): void {
    for (const t of items) {
      if (!t.resumable && t.status !== 'running' && t.status !== 'finalizing') dismissedTransfers.add(t.id);
    }
  }

</script>
    {#if visibleTransfers.length > 0}
      <div class="transfers" aria-label="File transfers">
        <div class="transfers-head">
          <span class="num">Transfers ({visibleTransfers.length})</span>
          {#if hasFinishedTransfers}
            <button type="button" class="btn small ghost" onclick={clearFinishedTransfers}>Clear finished</button>
          {/if}
        </div>
        {#if waiting}<span class="dim">{waiting} queued</span>{/if}
        {#each groupTransfers(visibleTransfers) as [cause, group] (cause)}
          {#if cause}<strong class="cause">{cause} ({group.length})</strong>{/if}
          {#each group as transfer (transfer.id)}
          <div class="transfer num">
            <span class="ellipsis" dir="ltr" title={transfer.remote_path}>{transfer.direction === 'upload' ? 'Upload' : 'Download'} {transfer.remote_path}</span>
            <span>{transfer.verified ? 'Verified · SHA-256' : transfer.phase ?? TRANSFER_STATUS[transfer.status] ?? transfer.status} · {humanSize(transfer.bytes)}{transfer.total_bytes !== null ? ` / ${humanSize(transfer.total_bytes)}` : ''} · {transfer.elapsed_secs}s</span>
            {#if transfer.status === 'running'}
              <progress max={transfer.total_bytes ?? undefined} value={transfer.total_bytes ? transfer.bytes : undefined} aria-label="Transferred bytes"></progress>
              <button class="btn small" onclick={() => void sftp.cancelTransfer(connectionId, transfer.id).catch(e => toastError('Couldn’t cancel', e))}>Cancel</button>
            {/if}
            {#if transfer.resumable}
              <button class="btn small" disabled={!targetCurrent() || (transfer.direction === 'upload' && !canWrite)} onclick={() => void resume(transfer)}>Resume</button>
            {/if}
            {#if transfer.error}<span class="err">{transfer.error}</span>{/if}
          </div>
          {/each}
        {/each}
      </div>
    {/if}

<style>
  .cause { display: block; margin-block-start: var(--sp-2); color: var(--warning); font-size: var(--fs-s); }
  .transfers { overflow-wrap: anywhere; max-height: 180px; overflow: auto; padding: 8px 12px; border-bottom: 1px solid var(--border); }
  .transfers-head { display: flex; align-items: center; justify-content: space-between; gap: var(--sp-2); margin-block-end: var(--sp-1); font-size: var(--fs-xs); font-weight: 600; color: var(--text-dim); }
  .transfer { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; padding: 4px 0; font-size: var(--fs-s); }
  .transfer > .ellipsis { max-width: 45%; }
  .transfer progress { width: 100px; }
  .ellipsis { min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .err { color: var(--danger); }
  @media (max-width: 640px) {
    .transfer > .ellipsis { flex-basis: 100%; max-width: none; white-space: normal; overflow-wrap: anywhere; }
  }
</style>
