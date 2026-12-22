<script module lang="ts">
  import { getNumberFormat } from '../../lib/intlCache';
  const RET_INT_FMT = getNumberFormat();
</script>

<script lang="ts">
  // History retention (the home workspace's setting, opt-in): keep the newest N requests
  // and/or drop requests older than D days, and the newest N runs per
  // automation. 0 = no limit. Saving applies the limits right away.
  import Modal from '../../lib/components/Modal.svelte';
  import { toastError } from '../../lib/toastError';
  import { apiClient } from '../../lib/stores/apiClient.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { formatBytes } from './storageGauge';

  interface Props { onclose: () => void }
  let { onclose }: Props = $props();

  // svelte-ignore state_referenced_locally
  let rows = $state(String(apiClient.historyRetention.rows));
  // svelte-ignore state_referenced_locally
  let days = $state(String(apiClient.historyRetention.days));
  // svelte-ignore state_referenced_locally
  let runs = $state(String(apiClient.runsKeep));
  let busy = $state(false);

  const parse = (v: string): number | null => {
    const n = Number(v.trim());
    return v.trim() !== '' && Number.isInteger(n) && n >= 0 ? n : null;
  };
  /** 100 years: the daemon rejects/clamps anything larger (a huge age once
   *  overflowed the prune cutoff and panicked every prune — backend-correctness-2-01). */
  const MAX_DAYS = 36_500;
  const r = $derived(parse(rows));
  const daysRaw = $derived(parse(days));
  const daysTooBig = $derived(daysRaw !== null && daysRaw > MAX_DAYS);
  const d = $derived(daysTooBig ? null : daysRaw);
  const k = $derived(parse(runs));
  $effect(() => { void apiClient.loadStorage(); });
  const gauge = $derived(apiClient.storage);

  async function save(): Promise<void> {
    if (r === null || d === null || k === null) return;
    busy = true;
    try {
      await apiClient.setHistoryRetention(r, d);
      if (k !== apiClient.runsKeep) await apiClient.setRunsKeep(k);
      const applied = r || d || k ? await apiClient.applyRetention() : true;
      if (applied) toasts.success('Retention saved', r || d || k ? 'Applied now, and after every request or run.' : 'Everything is kept.');
      onclose();
    } catch (e) {
      toastError('Couldn’t save history retention', e);
    } finally {
      busy = false;
    }
  }
</script>

<Modal title="History retention" width={420} {onclose}>
  <p class="lead">Every request you send is kept in history, including response bodies. Limit how much is kept; older requests are deleted for good.</p>
  {#if gauge}
    <p class="gauge">
      Now: {RET_INT_FMT.format(gauge.history_rows)} requests ({formatBytes(gauge.history_bytes)}) · {RET_INT_FMT.format(gauge.run_rows)} automation runs ({formatBytes(gauge.run_bytes)})
    </p>
  {/if}
  <div class="field">
    <label for="ret-rows">Requests to keep (newest first)</label>
    <input dir="auto" id="ret-rows" class="input" inputmode="numeric" bind:value={rows} />
    <span class="hint" class:bad={r === null}>{r === null ? 'Enter a whole number (0 = no limit).' : r === 0 ? 'No limit on the number of requests (0).' : `Keep ${r} requests.`}</span>
  </div>
  <div class="field">
    <label for="ret-days">Delete requests older than (days)</label>
    <input dir="auto" id="ret-days" class="input" inputmode="numeric" bind:value={days}
      aria-invalid={d === null ? 'true' : undefined} aria-describedby="ret-days-hint" />
    <span class="hint" id="ret-days-hint" class:bad={d === null}>{daysTooBig ? `Enter ${RET_INT_FMT.format(MAX_DAYS)} days (100 years) or fewer.` : d === null ? 'Enter a whole number (0 = never).' : d === 0 ? 'Never delete by age (0).' : `Delete after ${d} days.`}</span>
  </div>
  <div class="field">
    <label for="ret-runs">Automation runs to keep (per automation)</label>
    <input dir="auto" id="ret-runs" class="input" inputmode="numeric" bind:value={runs} />
    <span class="hint" class:bad={k === null}>{k === null ? 'Enter a whole number (0 = no limit).' : k === 0 ? 'Keep every run (0).' : `Keep the newest ${k} finished runs of each automation.`}</span>
  </div>
  {#snippet footer()}
    <button class="btn" onclick={onclose}>Cancel</button>
    <button class="btn primary" onclick={save} disabled={busy || r === null || d === null || k === null}>Save</button>
  {/snippet}
</Modal>

<style>
  .lead {
    margin: 0 0 12px;
    font-size: var(--fs-s);
    line-height: 1.5;
    color: var(--text-dim);
  }
  .gauge {
    margin: 0 0 12px;
    font-size: var(--fs-s);
    color: var(--text);
  }
  .bad {
    color: var(--danger);
  }
</style>
