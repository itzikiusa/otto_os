<script lang="ts">
  // "Remaining" — the top of the Usage page: how much of each subscription
  // limit is left, per provider login, and when it resets (GET /usage/limits).
  // Numbers come from the CLIs themselves (Codex's live answer, else its
  // rollouts); a login Otto has nothing for says so, with why, and so does
  // a stale one. A percent is never shown
  // without its age once it is old (limitsText.ts keeps that rule).
  import { onMount } from 'svelte';
  import { router } from '../../lib/router.svelte';
  import { limits } from '../../lib/stores/usageLimits.svelte';
  import Icon from '../../lib/components/Icon.svelte';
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
    windowText,
  } from './limitsText';

  // One shared poller (lib/stores/usageLimits.svelte.ts) — the Threads sidebar's meter reads it too.
  onMount(() => limits.mount());
  const data = $derived(limits.data);
  const error = $derived(limits.error);
  const loading = $derived(limits.loading);
  const now = $derived(limits.now);

  const staleAfter = $derived.by(() => data?.stale_after_secs ?? 1800);
  function retry(): void {
    limits.refresh();
  }
</script>

<section class="card limits" aria-labelledby="usage-limits-title" data-testid="usage-remaining">
  <div class="limits-head">
    <h3 id="usage-limits-title">Remaining</h3>
    <span class="dim small sub">Plan limits per login, from the CLIs’ own files</span>
    <button
      class="icon-btn refresh-btn"
      aria-label="Refresh remaining limits"
      title="Refresh remaining limits"
      disabled={loading}
      onclick={retry}
    ><Icon name="refresh" size={14} /></button>
  </div>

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
              <span class="acct-name">{a.label}</span>
              <span class="dim small">{providerName(a.provider)}</span>
              {#if a.plan}<Badge tone="neutral" variant="outline" label={planLabel(a.plan)} />{/if}
              <span class="acct-age small">
                <!-- No reading: the line below says why, in words (never an "Unknown" pill). -->
                {#if a.status !== 'unknown' && stale}
                  <Badge tone="warn" label="Stale" testid="limits-stale" title="This reading is older than {Math.round(staleAfter / 60)} min; use since then is not counted" />
                  <span class="dim">read {ageText(a.taken_at, now)}</span>
                {:else if a.status !== 'unknown'}
                  <span class="dim">updated {ageText(a.taken_at, now)}</span>
                {/if}
              </span>
            </div>

            {#if a.status === 'unknown'}
              <!-- A failed check: the check line below says why (once). -->
              {#if !(a.check?.enabled && a.check.error)}<p class="reason small dim" data-testid="limits-unknown">{a.reason ?? 'Otto has no reading for this login.'}</p>{/if}
            {:else}
              {@const summary = limitSummary(a, stale, now)}
              {@const credits = creditsLine(a, stale, now)}
              {@const onCredits = usingCredits(a, now)}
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
                  {@const text = windowText(w, stale, a.taken_at, now)}
                  {@const left = reset ? null : w.left_percent}
                  <div class="win" class:stale class:reset class:inactive={w.active === false} data-testid="limits-window-{w.id}">
                    <span class="win-name">{w.name}</span>
                    <div
                      class="bar {barTone(left)}"
                      role={left === null ? 'img' : 'meter'}
                      aria-valuemin={left === null ? undefined : 0}
                      aria-valuemax={left === null ? undefined : 100}
                      aria-valuenow={left ?? undefined}
                      aria-valuetext={left === null ? undefined : text}
                      aria-label={meterLabel(a, w, text)}
                    >
                      {#if left !== null}<div class="used" style="inline-size: {Math.max(0, Math.min(100, 100 - left))}%"></div>{/if}
                    </div>
                    <span class="win-text small num" class:dim={stale || reset}>{text}</span>
                  </div>
                {/each}
              </div>
              {#if credits && !onCredits}
                <p class="credits small dim" data-testid="limits-credits">{credits}</p>
              {/if}
            {/if}
            {#if a.provider === 'claude' && a.check}
              <ClaudeCheckControls row={a} check={a.check} {now} onresp={(r) => limits.set(r)} />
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
    box-shadow: none;
    background: var(--surface);
    border: 1px solid var(--separator);
    padding: 14px 16px;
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
  /* The subtitle wraps in place, so Refresh stays on the title's row on a phone. */
  .sub {
    flex: 1 1 0;
    min-inline-size: 0;
  }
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
    padding-block: 10px;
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
    margin: 4px 0 0;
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
  .win + .win { border-block-start: 1px solid var(--separator); }
  /* Name · bar · text on one line on desktop; on a phone the text wraps to a
     line of its own under the bar (grid areas, no horizontal scroll). */
  .win {
    display: grid;
    grid-template-columns: minmax(64px, max-content) minmax(80px, 1fr) minmax(0, auto);
    align-items: center;
    gap: 4px 10px;
    padding-block: var(--sp-2);
    min-width: 0;
  }
  .win-name {
    font-size: var(--fs-s);
    color: var(--text);
    white-space: nowrap;
  }
  .win-text {
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .bar {
    block-size: 4px;
    border-radius: var(--radius-s);
    background: var(--separator);
    overflow: hidden;
    min-width: 0;
  }
  .bar .used {
    block-size: 100%;
    background: var(--accent-solid);
  }
  .bar.warning .used {
    background: var(--warning);
  }
  .bar.danger .used {
    background: var(--danger);
  }
  /* An old reading is visibly not live: the fill fades. */
  .win.stale .bar .used {
    opacity: 0.45;
  }
  /* Listed by the provider but not enforced now (Claude `is_active: false`). */
  .win.inactive .bar .used {
    opacity: 0.45;
  }
  .win.inactive .win-name {
    color: var(--text-dim);
  }
  .win.reset .bar {
    background: var(--surface-3);
  }
  .limits { container-type: inline-size; }
  @container (max-width: 360px) {
    .win {
      grid-template-columns: minmax(56px, max-content) minmax(0, 1fr);
    }
    .win-text {
      grid-column: 1 / -1;
    }
    .acct-age {
      margin-inline-start: 0;
      inline-size: 100%;
    }
  }
</style>
