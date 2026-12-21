<script lang="ts">
  import { formatDateTime } from '../../lib/intlCache';
  import { auth } from '../../lib/stores/auth.svelte';
  import { lightMode, lightRouteAllowed } from '../../lib/lightMode.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { describe, verbs, outcomes, unsettled, type Receipt } from '../../lib/receipts/model';
  import { receiptScope } from '../../lib/receipts/send';
  import { changed, receipts, confirmResult } from '../../lib/receipts/store';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { today } from './today.svelte';

  import { outcomesObserved, readObservations, saveObservation } from './preferences';
  function record(row: Receipt, value: string) {
    if (!scope || !allowed(row) || unsettled(row)) return;
    const ok = saveObservation(scope, row.id, value, rows.map(r => r.id));
    error = ok ? '' : 'Couldn’t save your observation. Check device storage.';
    revision++;
  }
  let rows = $state.raw<Receipt[]>([]);
  let busy = $state('');
  let unavailable = $state(false);
  let temporary = $state(false);
  let error = $state('');
  let revision = $state(0);
  const scope = $derived(receiptScope());
  const observed = $derived.by(() => { void revision; return readObservations(scope); });
  const isPageActive = usePageActive();
  function allowed(row: Receipt) {
    const kind = row.target.kind;
    const feature = kind === 'build' ? 'ci' : kind === 'jira' ? 'product' : kind === 'workflow' ? 'workflows' : 'git';
    return auth.can(feature, 'view') && (!lightMode.active || lightRouteAllowed(feature));
  }
  const visible = $derived(rows.filter(allowed));
  const unknown = $derived(visible.filter(unsettled).length);
  $effect(() => { today.unconfirmed = unknown; return () => { today.unconfirmed = 0; }; });
  $effect(() => { void scope; rows = []; error = busy = ''; unavailable = false; });
  $effect(() => {
    void revision;
    if (!scope || !isPageActive()) return;
    let stale = false;
    function refresh() {
      void receipts(scope).then(data => {
        if (!stale) { rows = data.rows; unavailable = data.unavailable; temporary = data.temporary; }
      }, () => { if (!stale) unavailable = true; });
    }
    refresh();
    window.addEventListener(changed, refresh);
    window.addEventListener('focus', refresh);
    return () => {
      stale = true;
      window.removeEventListener(changed, refresh);
      window.removeEventListener('focus', refresh);
    };
  });

  async function open(row: Receipt) {
    const owner = scope;
    const current = () => owner === receiptScope() && allowed(row);
    busy = row.id;
    error = '';
    try {
      const { openReceipt } = await import('../../lib/receipts/open');
      if (current() && await openReceipt(row, current)) return;
    } catch { /* preserve the receipt and offer the same read-only link */ }
    finally { if (scope === owner) busy = ''; }
    if (scope === owner) error = 'Couldn’t open this destination. Check your access and try again.';
  }

  async function reconcile(row: Receipt) {
    const owner = scope;
    busy = row.id;
    error = '';
    try { await confirmResult(owner, row, () => owner === scope && allowed(row)); }
    catch { if (owner === scope) error = 'Couldn’t record this result. The request may still be sending. Try again shortly.'; }
    finally { if (owner === scope) busy = ''; }
  }
</script>

{#if visible.length}
  <details class="receipts">
    <summary>Action receipts ({visible.length}){#if unknown} · {unknown} to check{/if}</summary>
    {#if unavailable}
      <LoadState variant="compact" what="saved receipts" error="Device storage unavailable." empty onretry={() => revision++} />
    {/if}
    {#if temporary}<span>Unstored actions stay in this window until it reloads.</span>{/if}
    {#if error}<p use:announceShown={error}>{error}</p>{/if}
    {#each visible as row (row.id)}
      <div class="entry">
        <div class="subject">
          <strong>{verbs[row.target.kind]}</strong>
          <span dir="auto">{describe(row)}</span>
          <span class:uncertain={unsettled(row)}>{outcomes[row.state]} · {formatDateTime(row.at)}</span>
        </div>
        <div class="actions">
          <button class="btn small" disabled={!!busy} onclick={() => open(row)}>Open destination</button>
          {#if unsettled(row)}
            <button class="btn small" disabled={!!busy} onclick={() => reconcile(row)}>Record result…</button>
          {:else if !unavailable && !temporary}
            <label>Observed outcome
              <select class="input" value={observed[row.id] ?? ''} onchange={e => record(row, e.currentTarget.value)}>
                <option value="">Not recorded</option>
                {#each outcomesObserved as label (label)}<option value={label}>{label}</option>{/each}
              </select>
            </label>
          {/if}
        </div>
      </div>
    {/each}
  </details>
{/if}

<style>
  label { font-size: var(--fs-s); display: grid; gap: var(--sp-1); }
  .receipts { background: var(--surface); border-radius: var(--radius-l); padding: var(--sp-4); }
  summary { cursor: pointer; font-weight: 600; font-size: var(--fs-m); }
  .entry, .actions { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-3); }
  .entry { padding-block-start: var(--sp-4); }
  .subject { flex: 1 1 200px; min-inline-size: 0; overflow-wrap: anywhere; display: grid; gap: var(--sp-1); }
  span { font-size: var(--fs-s); color: var(--text-dim); }
  .uncertain { color: var(--warning); }
  p { color: var(--danger); }
  @media (max-width: 640px), (pointer: coarse) {
    button, summary { min-block-size: 44px; }
  }
</style>
