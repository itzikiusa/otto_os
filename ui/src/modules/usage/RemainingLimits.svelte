<script lang="ts">
  // "Remaining" — the top of the Usage page: how much of each subscription
  // limit is left, per provider login, and when it resets (GET /usage/limits).
  // Numbers come from the CLIs themselves (Codex's live answer, else its
  // rollouts); a login Otto has nothing for says so, with why, and so does
  // a stale one. A percent is never shown
  // without its age once it is old (limitsText.ts keeps that rule).
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { router } from '../../lib/router.svelte';
  import { limits } from '../../lib/stores/usageLimits.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import ProviderIcon, { hasProviderIcon } from '../../lib/components/ProviderIcon.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import ClaudeCheckControls from './ClaudeCheckControls.svelte';
  import {
    ageText,
    barTone,
    creditsLine,
    isStale,
    limitSummary,
    meterLabel,
    planLabel,
    providerName,
    usingCredits,
    windowReset,
    windowStale,
    windowText,
  } from './limitsText';

  // One shared poller (lib/stores/usageLimits.svelte.ts) — the Threads sidebar's meter reads it too.
  const data = $derived(limits.data);
  const error = $derived(limits.error);
  const loading = $derived(limits.loading);
  const now = $derived(limits.now);

  const staleAfter = $derived.by(() => data?.stale_after_secs ?? 1800);
  function retry(): void {
    void limits.refresh();
  }
</script>

<section class="limits" aria-labelledby="usage-limits-title" data-testid="usage-remaining">
  <div class="limits-head">
    <h3 id="usage-limits-title">Remaining plan limits</h3>

    {#if loading && data}<span use:announceShown={'Refreshing limits'} class="small dim">Refreshing limits…</span>{/if}
    <button
      class="icon-btn refresh-btn"
      aria-label="Refresh remaining limits"
      title="Refresh remaining limits"
      disabled={loading}
      onclick={retry}
    ><Icon name="refresh" size={14} /></button>
  </div>

  {#if data?.save_pending}
    <p class="pending small" use:announceShown={'Latest limits aren’t saved. Otto will retry on the next refresh.'}>Latest limits aren’t saved. Otto will retry on the next refresh.</p>
  {/if}
  <!-- A failed refresh keeps the last answer under LoadState's "Couldn’t refresh" bar. -->
  <LoadState what="remaining limits" variant="compact" rows={2} {loading} {error} empty={!data || data.accounts.length === 0} onretry={retry}>
    {#snippet emptyView()}
      <EmptyState
        variant="panel"
        icon="gauge"
        headingLevel={4}
        title="No provider logins yet"
        body="Run a Codex session, or add a subscription account in Settings ▸ Providers. Its remaining limits show here."
        actionLabel="Open Providers"
        actionKind="secondary"
        onaction={() => router.go('settings/providers')}
      />
    {/snippet}
    {#if data}
      <ul class="acct-list">
        {#each data.accounts as a (a.key)}
          {@const stale = isStale(a, staleAfter, now)}
          <li class="acct" data-testid="limits-row-{a.key}" data-status={stale ? 'stale' : a.status}>
            <div class="acct-head">
              {#if hasProviderIcon(a.provider)}<ProviderIcon provider={a.provider} size={14} />{/if}
              <bdi class="acct-name">{a.label}</bdi>
              {#if !a.label.toLowerCase().includes(providerName(a.provider).toLowerCase())}
                <span class="dim small">{providerName(a.provider)}</span>
              {/if}
              {#if a.plan && planLabel(a.plan).toLowerCase() !== a.label.toLowerCase()}<Badge tone="neutral" variant="outline" label={planLabel(a.plan)} />{/if}
              <span class="acct-age small">
                <!-- No reading: the line below says why, in words (never an "Unknown" pill). -->
                {#if a.status !== 'unknown' && stale}
                  <Badge tone="warn" label="Stale" testid="limits-stale" title="This is a saved reading. Usage since then may have changed." />
                  <span class="dim">read {ageText(a.taken_at, now)}</span>
                {:else if a.status !== 'unknown'}
                  {#if a.taken_at}<span class="dim">updated {ageText(a.taken_at, now)}</span>{/if}
                {/if}
              </span>
            </div>

            {#if a.status === 'unknown'}
              <!-- A failed check: the check line below says why (once). -->
              {#if !(a.check?.enabled && a.check.error)}
                <details class="explanation" open={!viewport.navDrawer}>
                  <summary class="small">No reading yet · Why?</summary>
                  <p class="reason small dim" data-testid="limits-unknown">{a.reason ?? 'Otto has no reading for this login.'}</p>
                </details>
              {/if}
            {:else}
              {@const summary = limitSummary(a, stale, now)}
              {@const credits = creditsLine(a, stale, now)}
              {@const onCredits = !stale && usingCredits(a, now)}
              <!-- Old numbers say why (the daemon's words), so they never read as the state now. -->
              {#if stale && a.reason}<p class="reason small dim" data-testid="limits-stale-reason">{a.reason}</p>{/if}
              {#if onCredits}
                <!-- Used up, but turns go on and draw on credits: a warning, not "wait for the reset". -->
                <p class="reached small partial" data-testid="limits-credits" data-kind="credits">
                  <Icon name="warning" size={12} /> {credits}
                </p>
              {:else if summary.kind !== 'none'}
                <!-- Partial: some model groups wait while others still run (warning, not danger). -->
                <p class="reached small" class:partial={summary.kind === 'partial'} data-testid="limits-reached" data-kind={summary.kind}>
                  <Icon name="warning" size={12} /> {summary.text}
                </p>
              {/if}
              <div class="wins">
                {#each a.windows as w (w.id)}
                  {@const reset = windowReset(w, now)}
                  {@const old = stale || windowStale(w, staleAfter, now)}
                  {@const text = windowText(w, old, w.observed_at ?? a.taken_at, now)}
                  {@const left = reset ? null : w.left_percent}
                  <div class="win" class:stale={old} class:inactive={w.active === false} data-testid="limits-window-{w.id}">
                    <span class="win-name">{w.name}</span>
                    {#if left === null}
                      <!-- A blank meter looks like zero allowance. -->
                      <span class="win-text dim" role="img" aria-label={meterLabel(a, w, text)}>{text}</span>
                    {:else}
                      <span class="win-text num" class:dim={old || w.active === false}>{text}</span>
                      <div class="bar {barTone(left)}" role="meter" aria-valuemin="0" aria-valuemax="100"
                        aria-valuenow={left} aria-valuetext={text} aria-label={meterLabel(a, w, text)}>
                        <div class="left" style:inline-size="{Math.max(0, Math.min(100, left))}%"></div>
                      </div>
                    {/if}
                  </div>
                {/each}
              </div>
              {#if credits && !onCredits}
                <p class="credits small dim" data-testid="limits-credits">{credits}</p>
              {/if}
            {/if}
            {#if a.provider === 'claude' && a.check}
              <ClaudeCheckControls row={a} check={a.check} {now} lastReadAt={limits.lastReadAt} onresp={(r) => limits.set(r)} />
            {/if}
          </li>
        {/each}
      </ul>
    {/if}
  </LoadState>
</section>

<style>
  .limits {
    font-variant-numeric: tabular-nums;
    min-width: 0;
  }
  .limits-head {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 4px 10px;
    margin-bottom: 10px;
  }
  .limits-head h3 {
    font-size: var(--fs-xl);
    font-weight: 600;
    margin: 0;
    color: var(--text);
  }
  .pending { color: var(--warning); margin: 0 0 var(--sp-3); }
  .explanation summary { color: var(--accent-text); cursor: pointer; }
  @media (pointer: coarse) {
    .explanation summary { min-block-size: 44px; align-content: center; }
  }
  @media (max-width: 640px) {
    .limits .acct { padding-block: var(--sp-3); }
    .limits .win { gap: var(--sp-1) var(--sp-2); padding-block: var(--sp-2); }
  }
  .refresh-btn { margin-inline-start: auto; }
  @media (pointer: coarse) {
    .refresh-btn {
      min-block-size: 44px;
      min-inline-size: 44px;
    }
  }
  .small {
    font-size: var(--fs-s);
  }
  .dim {
    color: var(--text-dim);
  }
  .acct-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
  }
  .acct {
    padding-block: var(--sp-5);
    border-block-start: 1px solid var(--separator);
    min-width: 0;
  }
  .acct:first-child {
    border-block-start: none;
    padding-block-start: 0;
  }
  .acct-head {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 4px 8px;
    margin-bottom: 6px;
    min-width: 0;
  }
  .acct-name {
    font-weight: 600;
    color: var(--text);
    overflow-wrap: anywhere;
  }
  .acct-age {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    margin-inline-start: auto;
  }
  .reason,
  .credits,
  .reached {
    margin: var(--sp-2) 0 0;
    overflow-wrap: anywhere;
  }
  .reached {
    color: var(--danger);
    display: flex;
    align-items: flex-start;
    gap: 6px;
  }
  .reached :global(svg) {
    flex-shrink: 0;
    margin-block-start: 2px;
  }
  .reached.partial {
    color: var(--warning);
  }
  .wins {
    display: flex;
    flex-direction: column;
  }
  .win {
    display: grid;
    grid-template-columns: minmax(6em, 1fr) minmax(0, auto);
    align-items: baseline;
    gap: var(--sp-2) var(--sp-4);
    padding-block: var(--sp-3);
    min-inline-size: 0;
  }
  .win-name, .win-text {
    font-size: var(--fs-s);
    min-inline-size: 0;
    overflow-wrap: anywhere;
  }
  .win-name { color: var(--text-dim); }
  .win-text { text-align: end; }
  .bar {
    grid-row: 2;
    grid-column: 1 / -1;
    block-size: 5px;
    border-radius: var(--radius-s);
    background: var(--separator);
    overflow: hidden;
    min-width: 0;
  }
  .bar .left {
    block-size: 100%;
    background: var(--accent-solid);
  }
  .bar.warning .left {
    background: var(--warning);
  }
  .bar.danger .left {
    background: var(--danger);
  }
  /* An old reading is visibly not live: the fill fades. */
  .win.stale .bar .left {
    opacity: 0.45;
  }
  /* Listed by the provider but not enforced now (Claude `is_active: false`). */
  .win.inactive .bar .left {
    opacity: 0.45;
  }
  .win.inactive .win-name {
    color: var(--text-dim);
  }
  .limits { container-type: inline-size; }
  @container (max-width: 340px) {
    .win { grid-template-columns: minmax(0, 1fr); }
    .win-text { text-align: start; }
    .bar { grid-row: auto; }
    .acct-age { margin-inline-start: 0; }
  }
</style>
