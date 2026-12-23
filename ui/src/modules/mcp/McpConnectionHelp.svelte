<script lang="ts">
  import { COPY_FAILED_BODY, copyText } from '../../lib/clipboard';
  import { toasts } from '../../lib/toast.svelte';
  import { clientTime, connectionGuidance, connectionSummary, duration, symptoms, type CatalogRead, type ClientObservation, type Symptom, type Transport } from './connectionSummary';

  let { read, open = $bindable(false), transport = $bindable('unknown'), symptom = $bindable('unknown'), client = $bindable() }: {
    read: CatalogRead; open: boolean; transport: Transport; symptom: Symptom; client: ClientObservation;
  } = $props();
  const summary = $derived(connectionSummary(read, transport, symptom, client));
  const invalidDuration = $derived(client.elapsedMs !== undefined && duration(client.elapsedMs) === 'Unknown');
  const invalidDate = $derived(!!client.lastConnected && clientTime(client.lastConnected) === 'Unknown');
  const troubleshooting = $derived(symptom !== 'unknown' && symptom !== 'setup');

  function changeSymptom(next: Symptom) {
    // A negotiation timeout is not a measured connection time. Keep each
    // draft with its phase, even if the panel remounts during a retry.
    const times = { ...client.elapsedByPhase, [symptoms[symptom][2]]: client.elapsedMs };
    client = { elapsedByPhase: times, elapsedMs: times[symptoms[next][2]], lastConnected: client.lastConnected };
    symptom = next;
  }

  function recordCheck(value: string) {
    client.toolCheck = value === 'visible' || value === 'missing'
      ? { result: value, at: Date.now() } : undefined;
  }

  async function copySummary() {
    if (await copyText(summary)) toasts.success('Connection summary copied');
    else toasts.error('Couldn’t copy', COPY_FAILED_BODY);
  }
</script>

<details bind:open data-testid="mcp-connection-help">
  <summary>Connection troubleshooting</summary>
  <div class="help">
    <label>Client transport
      <select class="input" bind:value={transport} onchange={() => { client = {}; symptom = 'unknown'; }}>
        <option value="unknown">Unknown</option>
        <option value="direct">Direct HTTP or HTTPS</option>
        <option value="local">Local stdio bridge</option>
        <option value="paired">Paired remote bridge</option>
      </select>
    </label>
    <label>Client symptom
      <select class="input" value={symptom} onchange={event => changeSymptom(event.currentTarget.value as Symptom)}>
        {#each Object.entries(symptoms).filter(([key]) => key !== 'closed' || transport !== 'direct') as [key, item] (key)}
          <option value={key}>{item[0]}</option>
        {/each}
      </select>
    </label>
    <p aria-live="polite">{connectionGuidance(transport, symptom)}</p>
    {#if troubleshooting}
      <label class="check">Otto tools in the affected client
        <select class="input" value={client.toolCheck?.result ?? ''} onchange={event => recordCheck(event.currentTarget.value)}>
          <option value="">Not checked</option>
          <option value="visible">Tools visible</option>
          <option value="missing">Tools missing</option>
        </select>
      </label>
      <p>Check the tool list in the client. Otto can only confirm its own catalog here.
        {#if symptom === 'closed' || symptom === 'reconnecting' || symptom === 'unavailable' || symptom === 'refused' || symptom === 'stale'}
          Before repeating an interrupted action, check Requests and the destination. The action may have finished or still need approval.
        {/if}
      </p>
    {/if}
    <label>Client elapsed time (ms, optional)
      <input class="input" type="number" min="0" step="1" placeholder="Unknown"
        bind:value={client.elapsedMs} aria-invalid={invalidDuration} />
      {#if invalidDuration}<span>Enter zero or a positive whole number of milliseconds.</span>{/if}
    </label>
    <label>Last client success (local time, optional)
      <input class="input" type="datetime-local" bind:value={client.lastConnected} aria-invalid={invalidDate} />
      {#if invalidDate}<span>Use a past date and time on this computer.</span>{/if}
    </label>
    {#if client.toolCheck || client.lastConnected || client.elapsedMs !== undefined || client.elapsedByPhase}
      <p>Changing transport clears your client observations.</p>
    {/if}
    <p class="report" dir="auto" data-testid="mcp-connection-summary">{summary}</p>
    <button type="button" class="btn small" disabled={invalidDate || invalidDuration} onclick={copySummary}>Copy connection summary</button>
  </div>
</details>

<style>
  details { font-size: var(--fs-s); min-inline-size: 0; overflow-wrap: anywhere; padding: var(--sp-2) var(--sp-3); background: var(--surface); border-inline: 1px solid var(--border); }
  summary { font-weight: 500; cursor: pointer; padding-block: var(--sp-2); }
  .help { max-inline-size: 70ch; padding-block: var(--sp-2); display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 220px), 1fr)); gap: var(--sp-3); }
  label { display: grid; min-inline-size: 0; gap: var(--sp-1); }
  select, input { min-inline-size: 0; max-inline-size: 100%; inline-size: 100%; }
  label span { color: var(--danger); }
  p, button, .check { grid-column: 1 / -1; margin: 0; }
  button { justify-self: start; }
  .report { white-space: pre-wrap; font-variant-numeric: tabular-nums; padding: var(--sp-3); background: var(--bg); border: 1px solid var(--border); border-radius: var(--radius-m); }
  @media (pointer: coarse), (max-width: 640px) {
    select, input, summary, button { min-block-size: 44px; }
    select { block-size: 44px; }
  }
</style>
