<script lang="ts">
  import type { AwsAccount, SqsMove } from '../../lib/api/types';
  import { awsApi } from '../../lib/api/aws';
  import { confirmProd } from '../../lib/confirmProd';
  import { toastError } from '../../lib/toastError';
  import { toasts } from '../../lib/toast.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { expiryWarning, moveProgress, targetLabel } from './operations';
  import { awsLoadText } from './loadText';

  let { account, region, source, destination = $bindable(), depth, onsettled }: {
    account: AwsAccount; region: string; source: string; destination: string; depth: number; onsettled: () => void;
  } = $props();
  let tasks = $state.raw<SqsMove[]>([]);
  let error = $state(''), loading = $state(true), stopping = $state(false);
  let reload = $state(0);
  let started = $state(''), rate = $state(1), starting = $state(false);
  const validRate = $derived(Number.isInteger(rate) && rate >= 1 && rate <= 500);
  const warning = $derived(validRate ? expiryWarning(account, depth / rate / 60) : '');
  let previousActive = false;
  const current = $derived(tasks.find(m => m.status === 'RUNNING' || m.status === 'CANCELLING') ?? tasks[0]);

  const active = $derived(!!current && ['RUNNING','CANCELLING'].includes(current.status));

  $effect(() => {
    const ctrl = new AbortController();
    let timer: ReturnType<typeof setTimeout>;
    const id = account.id, rg = region, arn = source, justStarted = started;
    void reload;
    let attempts = 0;
    async function poll() {
      try {
        const rows = await awsApi.sqsMoves(id, arn, rg, ctrl.signal);
        if (ctrl.signal.aborted) return;
        tasks = rows;
        error = '';
        const active = rows.some(m => ['RUNNING','CANCELLING'].includes(m.status));
        if (previousActive && !active) onsettled();
        previousActive = active;
        if (active || (justStarted && ++attempts < 4)) timer = setTimeout(poll, 2500);
      } catch (e) {
        if (!ctrl.signal.aborted) error = awsLoadText(e);
      } finally { if (!ctrl.signal.aborted) loading = false; }
    }
    void poll();
    return () => { ctrl.abort(); clearTimeout(timer); };
  });

  async function start() {
    if (starting || !validRate) return;
    const speed = rate, dest = destination.trim(), arn = source, rg = region;
    const { id, environment, target_revision } = account;
    const queue = arn.split(':').pop();
    if (!await confirmProd({
      env: environment, verb: 'Start redrive',
      where: `${targetLabel(account)} · ${rg} · ${arn}`,
      what: `Move up to ${speed}/s until the queue drains or you stop. Destination is ${dest || 'the original queues'}. ${warning}`,
      typed: environment === 'prod' ? queue : undefined,
    })) return;
    starting = true;
    try {
      const r = await awsApi.sqsRedrive(id, { source_arn: arn, rate: speed, destination_arn: dest || undefined, confirm_name: queue }, rg, target_revision);
      started = r.task_handle;
      toasts.success('Redrive started', `${queue} · up to ${speed}/s`);
    } catch (e) { toastError('Couldn’t redrive', e); }
    finally { starting = false; }
  }

  async function stop(handle: string) {
    const { id, environment, target_revision } = account;
    const arn = source, rg = region;
    if (!await confirmProd({
      env: environment, verb: 'Stop redrive', where: `${targetLabel(account)} · ${rg} · ${arn}`,
      what: 'Already moved messages stay at their destinations. In-flight deliveries may finish.',
      typed: environment === 'prod' ? arn.split(':').pop() : undefined,
    })) return;
    stopping = true;
    try {
      const moved = await awsApi.sqsStop(id, arn, handle, rg, target_revision);
      toasts.success('Stop requested', moved == null ? 'Refresh to check the final count.' : `About ${moved} moved so far.`);
      onsettled();
    } catch (e) { toastError('Couldn’t stop redrive', e); }
    finally { stopping = false; reload++; }
  }
</script>

{#if !active}
<div class="monitor">
  <label>Messages per second (1–500)<input type="number" min="1" max="500" step="1" bind:value={rate} aria-invalid={!validRate} /></label>
  <label>Destination ARN (blank for original queues)<input dir="ltr" bind:value={destination} placeholder="arn:aws:sqs:…" /></label>
  {#if warning}<p>{warning}</p>{/if}
  <button class="btn primary small" disabled={!validRate || starting || loading || !!error} onclick={() => void start()}>{starting ? 'Starting…' : 'Start redrive…'}</button>
</div>
{/if}
<div class="monitor">
  <div role="status">
    {#if current}
      <strong class:active>{current.status}</strong> · {moveProgress(current)}
      <div class="destination">Destination · {current.destination || 'Original queues'}</div>
      {#if current.failure}<p>{current.failure}</p>{/if}
    {:else if loading}Checking recent redrives…
    {:else if !error}No recent redrive reported by SQS.{/if}
  </div>
  {#if error}
    <LoadState what="redrive status" variant="compact" {error} empty onretry={() => reload++} />
  {/if}
  {#if current?.status === 'RUNNING' && current.task_handle}
    {@const handle = current.task_handle}
    <button class="btn small" disabled={stopping} onclick={() => void stop(handle)}>Stop redrive…</button>
  {/if}
  <button class="btn small" disabled={loading} onclick={() => reload++}>Refresh status</button>
</div>

<style>
  .monitor { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; border-block-start: 1px solid var(--border); padding-block-start: 10px; overflow-wrap: anywhere; }
  label { display: grid; gap: 4px; flex: 1 1 180px; min-width: 0; }
  input { min-width: 0; padding: 4px 8px; font: inherit; color: var(--text); border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--bg); }
  .destination { margin-block-start: 4px; color: var(--text-dim); }
  .active { color: var(--accent-text); }
  .monitor + .monitor { margin-block-start: 10px; }
  .monitor > div { flex: 1 1 240px; }
</style>
