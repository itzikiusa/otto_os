<script lang="ts">
  import { onMount } from 'svelte';
  import { authedText } from '../../lib/api/client';
  import { scheduledTasksApi, type DeliveryReceipt } from '../../lib/api/scheduledTasks';
  import { confirmOutward, destWho } from '../../lib/confirmOutward';
  import { scheduledTasks } from '../../lib/stores/scheduledTasks.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { diffTextLines } from '../../lib/lineDiff';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { previousDelivered } from './recovery';

  let { runId, taskId, text }: {runId: string; taskId: string; text: string} = $props();
  let receipts = $state<DeliveryReceipt[]>([]);
  let busy = $state(false);
  let error = $state('');
  let comparing = $state(false);
  let before = $state<string | null>(null);
  let compareError = $state('');
  const previous = $derived(previousDelivered(scheduledTasks.runsByTask[taskId] ?? [], runId));
  const changes = $derived(before === null ? [] : diffTextLines(before, text).filter((line) => line.op !== 'equal'));
  const channels: Record<string, string> = {email:'Email',slack:'Slack',telegram:'Telegram',webhook:'Webhook'};
  const words: Record<string, string> = {
    sent: 'Delivered', failed: 'Failed', pending: 'Queued', sending: 'Sending', unknown: 'Interrupted · receipt unknown',
    body_only: 'Message delivered without attachment', changed: 'Report or task changed', expired: 'Expired',
  };
  async function refresh() {
    busy = true;
    error = '';
    try { receipts = await scheduledTasksApi.receipts(runId); }
    catch (e) { error = loadErrorText(e); }
    finally { busy = false; }
  }
  onMount(() => { void refresh(); });
  async function retry(r: DeliveryReceipt) {
    if (busy || !r.can_retry || !r.target || !await confirmOutward({
      verb: 'Retry delivery', where: `${r.kind} · ${r.target}`, who: destWho(r.kind),
      what: `Only this saved report and its summary. ${r.state === 'unknown' ? 'A previous attempt may have arrived. Check before sending again.' : 'Other recipients keep their original receipts.'}`,
    })) return;
    busy = true;
    let failed = '';
    try { await scheduledTasksApi.retry(runId, r.recipient); }
    catch (e) { failed = loadErrorText(e); }
    await refresh();
    if (failed) error = failed;
    void scheduledTasks.loadRuns(taskId);
  }
  async function compare() {
    if (!previous || comparing) return;
    comparing = true;
    compareError = '';
    try { before = await authedText(scheduledTasksApi.reportPath(previous.id)); }
    catch (e) { compareError = loadErrorText(e); }
    finally { comparing = false; }
  }
</script>

{#if receipts.length || error}
  <details open={!!error || receipts.some((r) => r.state !== 'sent')}>
    <summary>Delivery receipts · {receipts.filter((r) => r.state === 'sent').length} of {receipts.length} delivered</summary>
    {#each receipts as r (r.recipient)}
      <div class="recipient">
        <strong>{channels[r.kind] ?? r.kind} · {r.target ?? r.recipient + 1}</strong>
        <span>{words[r.state] ?? r.state} · {r.attempts} {r.attempts === 1 ? 'attempt' : 'attempts'}</span>
        {#if r.can_retry}
          <button class="btn small" type="button" disabled={busy} onclick={() => void retry(r)}>Send again…</button>
        {/if}
      </div>
    {/each}
    {#if error}<LoadState what="delivery receipts" variant="compact" {error} empty onretry={() => void refresh()} />
    {:else}<button type="button" class="btn small" disabled={busy} onclick={() => void refresh()}>Refresh receipts</button>{/if}
  </details>
{/if}
{#if previous}
  <details ontoggle={(e) => { if (e.currentTarget.open && before === null) void compare(); }}>
    <summary>Compare with the last delivered report</summary>
    {#if comparing || compareError}<LoadState what="previous report" variant="compact" loading={comparing} error={compareError} empty onretry={() => void compare()} />
    {:else if before !== null}
      <p>Compared with {previous.started_at}</p>
      {#if changes.length}
        <pre>{#each changes.slice(0, 500) as line, i (i)}<span class:added={line.op === 'insert'}>{line.op === 'insert' ? '+' : '−'} {line.line}{'\n'}</span>{/each}</pre>
        {#if changes.length > 500}Showing the first 500 changes.{/if}
      {:else}No lines changed.{/if}
    {/if}
  </details>
{/if}
<style>
  details { margin-block-end: var(--sp-2); font-size: var(--fs-s); overflow-wrap: anywhere; }
  summary { cursor: pointer; font-weight: 500; }
  .recipient { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-2); margin-block: var(--sp-2); }
  .recipient strong { flex: 1 1 140px; }
  pre { max-block-size: 32vh; overflow: auto; white-space: pre-wrap; color: var(--danger); }
  .added { color: var(--success); }
</style>
