<script lang="ts">
  import { onMount, untrack } from 'svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import SavedElsewhere from '../../lib/components/SavedElsewhere.svelte';
  import { api } from '../../lib/api/client';
  import type { UnattendedBudget, UnattendedStatus, UnattendedUpdate } from '../../lib/api/types/usage';
  import { announce, announceShown } from '../../lib/announce.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { guardUnsaved } from '../../lib/leaveGuard';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import { initialBudget, budgetProblem, budgetTime, readingText, selectedWindow } from './unattendedBudget';

  let { onclose }: { onclose: () => void } = $props();
  const path = '/usage/budgets/unattended';
  let report = $state.raw<UnattendedStatus | null>(null);
  let draft = $state<UnattendedBudget>(initialBudget());
  let original = $state('');
  let loading = $state(false);
  let saving = $state(false);
  let confirming = $state(false);
  let loadError = $state('');
  let saveError = $state('');
  let loadSeq = 0;
  let destroyed = false;
  $effect(() => () => {
    destroyed = true;
    loadSeq++;
  });
  const dirty = $derived(!!report && JSON.stringify(draft) !== original);
  const rows = $derived(report?.windows ?? []);
  const row = $derived(selectedWindow(draft, rows));
  const problem = $derived(budgetProblem(draft, rows));
  const status = $derived(!report?.config ? 'Off' : report.paused_reason ? 'New starts paused' : 'Allowed at last check');
  const scope = 'Applies across all workspaces to scheduled agents, workflow prompts and budget gates, including goals, reviews and product runs. Running turns continue.';
  $effect(() => guardUnsaved(() => dirty, { what: 'your unattended budget', allow: to => to === 'usage' || to.startsWith('usage/') }));

  function reset(next: UnattendedStatus) {
    report = next;
    draft = { ...(next.config ?? initialBudget()) };
    original = JSON.stringify(draft);
    saveError = '';
    newer = false;
  }

  // Saved in another window: the state follows with no loading state, unsaved
  // edits stay and say so. Under a save or its question here, after it.
  let newer = $state(false);
  let owed = $state(false);
  useResourceSync({ kinds: ['usage_settings'], ignoreOwn: true, refetch: () => follow() });
  $effect(() => { if (owed && !loading && !saving && !confirming) untrack(() => void follow()); });
  async function follow(): Promise<void> {
    owed = loading || saving || confirming;
    if (owed || !report || destroyed) return;
    const seq = ++loadSeq;
    try {
      const next = await api.get<UnattendedStatus>(path, undefined, { noDedupe: true });
      if (destroyed || seq !== loadSeq) return;
      if (saving || confirming) { owed = true; return; }
      const changed = JSON.stringify(next.config) !== JSON.stringify(report.config);
      if (changed && !dirty) reset(next);
      else {
        report = next;
        if (changed) newer = true;
      }
    } catch { /* what is on screen stays; Refresh reads it */ }
  }

  async function refresh() {
    if (loading || saving || confirming || dirty || (typeof destroyed === 'boolean' && destroyed)) return;
    const seq = ++loadSeq;
    loading = true;
    loadError = '';
    try {
      const next = await api.get<UnattendedStatus>(path);
      if ((typeof destroyed === 'boolean' && destroyed) || seq !== loadSeq) return;
      reset(next);
    } catch (error) {
      if ((typeof destroyed === 'boolean' && destroyed) || seq !== loadSeq) return;
      loadError = loadErrorText(error);
    } finally {
      if (!(typeof destroyed === 'boolean' && destroyed) && seq === loadSeq) loading = false;
    }
  }
  onMount(() => { void refresh(); });

  async function save(off: boolean) {
    if (saving || loading || (typeof confirming === 'boolean' && confirming) || (typeof destroyed === 'boolean' && destroyed) || (!off && problem)) return;
    const update: UnattendedUpdate = off ? { action: 'disable' } : { action: 'enable', config: $state.snapshot(draft) };
    const title = off ? 'Turn off the unattended budget?' : 'Apply this budget across all workspaces?';
    const summary = off
      ? 'Future starts will no longer check this reserve or stop time. Existing spend caps remain in place.'
      : `${row?.label} · ${readingText(row, draft.timezone)}\n\nPause at ${draft.reserve_percent}% or less, or without a fresh reading. Check each start against a ${draft.interval_minutes} minute interval. ${draft.renew_until ? 'Renew from ' + draft.stop_at + ' until ' + draft.renew_until : 'Stop at ' + draft.stop_at} (${draft.timezone}).\n\n${scope}`;
    if (typeof confirming === 'boolean') confirming = true;
    let ok = false;
    try {
      ok = await confirmer.ask(summary, { title, confirmLabel: off ? 'Turn off' : 'Apply budget' });
    } finally {
      if (typeof confirming === 'boolean') confirming = false;
    }
    if (!ok || saving || loading || (typeof destroyed === 'boolean' && destroyed)) return;
    saving = true;
    saveError = '';
    try {
      const next = await api.put<UnattendedStatus>(path, update);
      if (typeof loadSeq === 'number') loadSeq++;
      loading = false;
      if (typeof destroyed === 'boolean' && destroyed) return;
      reset(next);
      announce('Unattended budget saved. ' + status);
      if (off) onclose();
    } catch (error) {
      if (!(typeof destroyed === 'boolean' && destroyed)) saveError = loadErrorText(error);
    } finally {
      saving = false;
    }
  }
</script>

<Modal title="Unattended work" width={540} {onclose} {dirty} dismissable={!saving}>
  <LoadState what="the unattended budget" {loading} empty={!report} error={loadError} onretry={() => void refresh()}>
    {#if report}
      <div class="budget-content">
        <div class="summary" class:paused={!!report.paused_reason}>
          <div>
            <strong>{status}</strong>
            {#if report.paused_reason}<p>{report.paused_reason}</p>{/if}
            {#if report.config}
              <p>{readingText(selectedWindow(report.config, rows), report.config.timezone)}</p>
              <p>Checked {budgetTime(report.checked_at, report.config.timezone)}{report.valid_until ? ' · Expires ' + budgetTime(report.valid_until, report.config.timezone) : ''}</p>
            {/if}
          </div>
          <button class="btn small" disabled={loading || saving || dirty} onclick={refresh}>{loading ? 'Checking…' : 'Refresh'}</button>
        </div>
        {#if newer}<SavedElsewhere what="The unattended budget" disabled={loading || saving} onshow={() => { if (report) reset(report); }} />{/if}
        <p>{scope}</p>
        {#if rows.length}
          <fieldset disabled={loading || saving}>
          <label>Subscription window
            <select class="input" value={row ? rows.indexOf(row) : -1} disabled={loading || saving} onchange={e => {
              const selected = rows[Number(e.currentTarget.value)];
              if (selected) draft = { ...draft, login: selected.login, window: selected.window };
            }}>
              <option value={-1} disabled>Choose a window</option>
              {#each rows as w, i}<option value={i}>{w.label}</option>{/each}
            </select>
          </label>
          {#if row && (!report.config || dirty)}<p>{readingText(row, draft.timezone)}</p>{/if}
          <p>One window sets the reserve. Credits, tokens and spend caps are separate.</p>
          <div class="pair">
            <label>Reserve (%)<input class="input" type="number" min="1" max="99" step="1" bind:value={draft.reserve_percent} /></label>
            <label>Check interval
              <select class="input" bind:value={draft.interval_minutes}>
                <option value={15}>15 minutes</option>
                <option value={30}>30 minutes</option>
              </select>
            </label>
          </div>
          <div class="pair">
            <label>{draft.renew_until === null ? 'Stop at' : 'First renewal'}<input class="input" type="datetime-local" bind:value={draft.stop_at} /></label>
            <label>Time zone<input class="input" type="text" dir="ltr" spellcheck="false" bind:value={draft.timezone} /></label>
          </div>
          <label class="extend">
            <input type="checkbox" checked={draft.renew_until !== null} onchange={e => (draft.renew_until = e.currentTarget.checked ? '' : null)} />
            Renew only with a new reading above the reserve
          </label>
          {#if draft.renew_until !== null}
            <label>Final stop<input class="input" type="datetime-local" bind:value={draft.renew_until} /></label>
          {/if}
          <p>Otto checks local readings at each start. Missing or stale data pauses new starts. Only 15 and 30 minute intervals are supported. No scheduled wakeups or provider checks.</p>
          {#if dirty && problem}<p class="error-note" use:announceShown={{ text: problem }}>{problem}</p>{/if}
          </fieldset>
        {:else}
          <p>No eligible windows. Use a Codex or Claude login that reports subscription limits, then refresh.</p>
        {/if}
        {#if saveError}<p class="error-note" use:announceShown={{ text: saveError, assertive: true }}>Couldn’t save. {saveError}</p>{/if}
      </div>
    {/if}
  </LoadState>
  {#snippet footer()}
    {#if report?.config}<button class="btn" disabled={saving || loading} onclick={() => save(true)}>Turn off</button>{/if}
    {#if report && rows.length}
      <button class="btn primary" disabled={loading || saving || !dirty || !!problem || !!loadError} onclick={() => save(false)}>
        {saving ? 'Saving…' : report.config ? 'Save changes' : 'Enable budget'}
      </button>
    {/if}
  {/snippet}
</Modal>

<style>
  fieldset { display: contents; }
  .budget-content { display: grid; grid-template-columns: minmax(0, 1fr); gap: 12px; font-size: var(--fs-m); overflow-wrap: anywhere; }
  p { font-size: var(--fs-s); line-height: 1.5; margin: 0; color: var(--text-dim); }
  .summary { display: flex; align-items: center; justify-content: space-between; gap: 12px; }
  .summary p { margin-block-start: 4px; }
  .paused strong { color: var(--warning); }
  .error-note { color: var(--danger); }
  .pair { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(210px, 100%), 1fr)); gap: 12px; }
  label { display: grid; gap: 4px; min-width: 0; }
  .extend { display: flex; align-items: center; gap: 8px; }
  label :global(.input) { box-sizing: border-box; width: 100%; min-width: 0; }
</style>
