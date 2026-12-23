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
  import type { IconName } from '../../lib/components/Icon.svelte';
  import HomeFold from './HomeFold.svelte';
  import HomeRow from './HomeRow.svelte';
  import { today } from './today.svelte';

  let rows = $state.raw<Receipt[]>([]);
  let busy = $state('');
  let unavailable = $state(false);
  let temporary = $state(false);
  let error = $state('');
  let revision = $state(0);
  const scope = $derived(receiptScope());
  const isPageActive = usePageActive();
  function allowed(row: Receipt) {
    const kind = row.target.kind;
    const feature = kind === 'build' ? 'ci' : kind === 'jira' ? 'product' : kind === 'workflow' ? 'workflows' : 'git';
    return auth.can(feature, 'view') && (!lightMode.active || lightRouteAllowed(feature));
  }
  const iconOf = (row: Receipt): IconName => row.target.kind === 'build' ? 'pipeline' : row.target.kind === 'jira' ? 'ticket' : row.target.kind === 'workflow' ? 'split' : 'pr';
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
  <HomeFold title={`Action receipts (${visible.length})${unknown ? ` · ${unknown} to check` : ''}`} class="receipts" open={!!today.expanded.receipts} ontoggle={(open) => (today.expanded.receipts = open)}>
    {#if unavailable}
      <LoadState variant="compact" what="saved receipts" error="Device storage unavailable." empty onretry={() => revision++} />
    {/if}
    {#if temporary}<p>Unstored actions stay in this window until it reloads.</p>{/if}
    {#if error}<p class="failure" use:announceShown={error}>{error}</p>{/if}
    {#each visible as row (row.id)}
      <HomeRow icon={iconOf(row)} tone={unsettled(row) ? 'warning' : ''} title={verbs[row.target.kind]} tip={describe(row)}>
        {#snippet sub()}
          <span class="what" dir="auto">{describe(row)}</span>
          <span class:uncertain={unsettled(row)}>{outcomes[row.state]} · {formatDateTime(row.at)}</span>
        {/snippet}
        {#snippet actions()}
          <button type="button" class="btn small" disabled={!!busy} onclick={() => open(row)}>Open destination</button>
          {#if unsettled(row)}
            <button type="button" class="btn small" disabled={!!busy} onclick={() => reconcile(row)}>Record result…</button>
          {/if}
        {/snippet}
      </HomeRow>
    {/each}
  </HomeFold>
{/if}

<style>
  p { margin: 0; padding-block: var(--sp-3); font-size: var(--fs-s); color: var(--text-dim); }
  .failure { color: var(--danger); }
  .what { overflow-wrap: anywhere; }
  .uncertain { color: var(--warning); }
</style>
