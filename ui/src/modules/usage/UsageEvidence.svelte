<script lang="ts">
  import { api } from '../../lib/api/client';
  import { usage } from '../../lib/api/usage.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { displayPrice } from './pricing';
  import { INT_FMT } from '../../lib/dateFmt';
  import { formatUsd } from '../../lib/metric-format';
  import type { AttributionQuery } from './types';
  import { coverageAccounts, detailPath, importCoverage, inspectCoverage, type Coverage, type TracePage } from './reconciliation';

  let { query, group, estimate }: { query: AttributionQuery; group: string | null; estimate: boolean } = $props();
  let coverage = $state.raw<Coverage | null>(null);
  let trace = $state.raw<TracePage | null>(null);
  let account = $state('');
  let offset = $state(0);
  let reload = $state(0);
  let error = $state('');
  let limit = $state(20);

  $effect(() => {
    const path = detailPath(query, group, offset);
    void usage.summaryRevision;
    void reload;
    let active = true;
    error = '';
    coverage = null;
    trace = null;
    api.get<TracePage | Coverage>(path, undefined, { noDedupe: true }).then(result => {
      if (!active) return;
      if ('observations' in result && Array.isArray(result.observations)) coverage = result;
      else if ('events' in result && Array.isArray(result.events)) trace = result;
      else error = 'This daemon does not support usage details yet.';
    }).catch(e => { if (active) error = loadErrorText(e); });
    return () => { active = false; };
  });

  const accounts = $derived(coverageAccounts(coverage));
  const imported = $derived(coverage && importCoverage(coverage, account));
  const checked = $derived(coverage && inspectCoverage(coverage, account));
</script>

<div class="evidence" aria-label="Usage evidence" role="region">
  <LoadState what="usage details" variant="compact" {error} empty={!coverage && !trace}
    loading={!error && !coverage && !trace} onretry={() => reload++}>
  {#if coverage && checked}
    <label for="usage-closed-account">Account</label>
    <select id="usage-closed-account" class="input" bind:value={account}>
      <option value="">All accounts</option>
      {#each accounts as [id, label]}
        <option value={id}>{label}</option>
      {/each}
    </select>
    {#if imported?.ranges.length}
      <p><strong>Imported history · {INT_FMT.format(imported.tokens)} tokens without turn details</strong></p>
      <p>Running totals already count these tokens. The login shown supplied the total. Individual turns may belong to another login.</p>
      <ul>
        {#each imported.ranges.slice(0, limit) as gap}
          <li>
            <b>{INT_FMT.format(gap.end - gap.start)} tokens · Positions {INT_FMT.format(gap.start + 1)}–{INT_FMT.format(gap.end)}</b>
            <span>{gap.provider} · {gap.account_id || 'Login unknown'} · {new Date(gap.observed).toLocaleString()}</span>
            <span>Session <bdi>{gap.session_id}</bdi></span>
          </li>
        {/each}
      </ul>
      {#if imported.ranges.length > limit}<button class="btn" onclick={() => limit += 20}>Show more imports</button>{/if}
    {/if}
    {#if coverage.imports?.truncated}<p>Older import gaps may be omitted. Otto retains up to 256 ranges across all accounts.</p>{/if}
    <p>{INT_FMT.format(checked.checked)} closed Otto {checked.checked === 1 ? 'session' : 'sessions'} checked · {INT_FMT.format(checked.zero)} confirmed zero final {checked.zero === 1 ? 'count' : 'counts'} · {INT_FMT.format(checked.gaps.length)} with gaps</p>
    {#if !account && coverage.observations.some(o => o.account_totals)}
      <p>Some sessions used several logins. The account filter shows each login’s recorded tokens. Final counts without a clear login appear under All accounts.</p>
    {/if}
    {#if checked.checked}
      <p>{checked.known == null ? 'No recorded totals for these sessions' : INT_FMT.format(checked.known) + ' measured tokens in the checked sessions'}</p>
    {/if}
    {#if coverage.truncated}<p>Only the most recent {coverage.observations.length} closed sessions are included, before filtering.</p>{/if}
    {#if checked.gaps.length}
      <p>Totals include earlier measurements. Missing tokens have no known upper bound. For terminals, Otto can only flag sessions without any recorded counts in this window.</p>
      <ul>
        {#each checked.gaps.slice(0, limit) as o}
          <li>
            <b>{o.state === 'missing_final' ? 'Incomplete final count' : o.state === 'pending' ? 'Usage not delivered' : 'No recorded counts'}</b>
            <span>{o.provider} · {o.account_id || 'Login unknown'}</span>
            <span>{o.started ? new Date(o.started).toLocaleString() + ' – ' : ''}{new Date(o.ended).toLocaleString()}</span>
            <span>{o.surface === 'thread' ? 'Thread' : 'Terminal'} <bdi>{o.session_id}</bdi>{o.turn_id ? ' · Turn ' + o.turn_id : ''}</span>
            {#if o.known_tokens != null}<span>{INT_FMT.format(o.known_tokens)} known tokens</span>{/if}
          </li>
        {/each}
      </ul>
      {#if checked.gaps.length > limit}<button class="btn" onclick={() => limit += 20}>Show more gaps</button>{/if}
    {/if}
  {:else if trace}
    {#if trace.events.length}
      <p>Records {offset + 1}–{offset + trace.events.length} for {group || 'Unassigned'}</p>
      <ul>
        {#each trace.events as event}
          <li>
            <b>{INT_FMT.format(event.tokens)} tokens{estimate ? ' · ' + displayPrice(event.cost_usd, [event.price_basis || 'unknown'], formatUsd) + ' · ' + (event.price_basis || 'unknown') + (event.priced_as_of ? ' ' + event.priced_as_of : '') : ''}</b>
            <span>{event.provider} · {event.account_id || 'Login unknown'} · {event.model || 'Model unknown'} · {event.recorded}</span>
            <span>{event.kind} · Session <bdi>{event.session_id}</bdi> · Workspace <bdi>{event.workspace_id}</bdi></span>
            {#if event.record_id}<span>Record <bdi>{event.record_id}</bdi></span>{/if}
            {#if event.retry}<span>Retry · Attempt {event.retry.attempt} of step {event.retry.node} · Run {event.retry.run_id}</span>{/if}
          </li>
        {/each}
      </ul>
    {:else}<p>No retained records on this page.</p>{/if}
    {#if offset || trace.more}
      <button class="btn" disabled={!offset} onclick={() => offset -= 100}>Previous</button>
      <button class="btn" disabled={!trace.more} onclick={() => offset += 100}>Next</button>
    {/if}
  {/if}
  </LoadState>
</div>

<style>
  .evidence { padding: 8px; font-size: var(--fs-s); overflow-wrap: anywhere; }
  p { margin-block: 6px; color: var(--text-dim); }
  ul { padding: 0; max-block-size: min(40vh, 400px); overflow: auto; list-style: none; margin-block: 8px; }
  li { display: grid; gap: 4px; padding-block: 8px; border-block-start: 1px solid var(--separator); }
  li span { color: var(--text-dim); }
  select { max-inline-size: 100%; }
</style>
