<script lang="ts">
  import { announce } from '../../lib/announce.svelte';
  // Settings → Backup & restore → "Database storage" (root only).
  // Shows otto.db's size + reclaimable free space and runs the ONE-TIME
  // compaction (POST /admin/db/compact): auto_vacuum=INCREMENTAL + VACUUM.
  // "Compact now" rewrites the whole file and blocks every database write
  // meanwhile, so it only runs after an explicit confirm. "Compact at next
  // restart" (at: next_restart) copies + swaps the file offline before the
  // daemon opens it — no write stall, the start takes a few seconds longer.
  // Afterwards the daemon's hourly maintenance gives free pages back on its own.
  // Also hosts the opt-in "Run history" window (`data_retention.
  // run_history_days`, default 0 = keep forever): turning it on deletes old
  // finished runs, so it asks first and says exactly what goes.
  import { onDestroy, onMount } from 'svelte';
  import { api } from '../../lib/api/client';
  import type { DbStatsResp, DbCompactReport, DbCompactScheduled } from '../../lib/api/types';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { formatBytes } from '../../lib/metric-format';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import { usePagePoll } from '../../lib/pagePoll.svelte';
  import { RUN_HISTORY_CHOICES, runHistoryDays, runHistoryLabel, withRunHistoryDays } from './runHistory';

  let stats = $state<DbStatsResp | null>(null);
  let loading = $state(true);
  let loadError = $state('');
  let compacting = $state(false);
  let last = $state<DbCompactReport | null>(null);
  const msg = (e: unknown): string => loadErrorText(e);

  // Run-history retention (opt-in). `settings` is the stored map, so a change
  // writes the whole `data_retention` object back with one field changed.
  let settings = $state<Record<string, unknown> | null>(null);
  let historyError = $state('');
  let savingHistory = $state(false);
  const historyDays = $derived(runHistoryDays(settings));
  // A stored custom window (e.g. 45) stays selectable.
  const historyChoices = $derived(
    RUN_HISTORY_CHOICES.includes(historyDays) ? RUN_HISTORY_CHOICES : [...RUN_HISTORY_CHOICES, historyDays].sort((a, b) => a - b),
  );

  let loadSeq = 0;
  let settingsSeq = 0;
  let destroyed = false;
  onDestroy(() => { destroyed = true; ++loadSeq; ++settingsSeq; });

  // `background` (both reads): no loading state, and a failed read keeps
  // what is shown.
  async function loadSettings(background = false) {
    const seq = ++settingsSeq;
    if (!background) historyError = '';
    try {
      const next = await api.get<Record<string, unknown>>('/settings');
      if (destroyed || seq !== settingsSeq) return;
      settings = next;
      historyError = '';
    } catch (e) {
      if (destroyed || seq !== settingsSeq || background) return;
      historyError = loadErrorText(e);
    }
  }

  async function load(background = false): Promise<boolean> {
    const quiet = background && !loading;
    const seq = ++loadSeq;
    if (!quiet) {
      loading = true;
      loadError = '';
      void loadSettings();
    }
    try {
      const next = await api.get<DbStatsResp>('/admin/db/stats');
      if (destroyed || seq !== loadSeq) return true;
      stats = next;
      loadError = '';
      return true;
    } catch (e) {
      if (!destroyed && seq === loadSeq && !quiet) loadError = loadErrorText(e);
      return false;
    } finally {
      if (!destroyed && seq === loadSeq) loading = false;
    }
  }
  onMount(() => void load());
  useResourceSync({ kinds: ['settings'], refetch: () => (savingHistory ? undefined : loadSettings(true)) });
  // The file also grows, and is compacted hourly, with no event of its own.
  // The figures are SQLite header fields, not a scan.
  const follow = () => (compacting || scheduling ? true : load(true));
  useResourceSync({ kinds: ['database_storage'], refetch: follow });
  usePagePoll(follow, 60_000);

  async function setHistory(ev: Event) {
    if (savingHistory) return;
    const select = ev.currentTarget as HTMLSelectElement;
    const days = Number(select.value);
    if (days === historyDays) return;
    if (days > 0) {
      const ok = await confirmer.ask(
        `Delete finished runs older than ${days} days, every hour from now on? This removes all but the last iteration ` +
          'of finished goal loops. Running work is never touched. ' +
          'Deleted history can’t be recovered.',
        { title: 'Prune old run history', confirmLabel: `Keep ${days} days`, danger: true },
      );
      if (!ok || destroyed || savingHistory) {
        if (!destroyed) select.value = String(historyDays);
        return;
      }
    }
    savingHistory = true;
    try {
      const next = await api.put<Record<string, unknown>>('/settings', {
        data_retention: withRunHistoryDays(settings, days),
      });
      if (destroyed) return;
      ++settingsSeq;
      settings = next;
      toasts.success(
        days > 0 ? 'Run history window set' : 'Run history kept forever',
        days > 0 ? `Finished runs older than ${days} days are pruned hourly.` : 'Nothing is pruned from run history.',
      );
    } catch (e) {
      if (!destroyed) {
        select.value = String(historyDays);
        toasts.error('Couldn’t change run history retention', msg(e));
      }
    } finally {
      if (!destroyed) savingHistory = false;
    }
  }

  const compacted = $derived(stats?.auto_vacuum === 2);
  let scheduling = $state(false);
  const secs = (ms: number): string => (ms < 10_000 ? (ms / 1000).toFixed(1) : Math.round(ms / 1000).toString());

  async function schedule(at: 'next_restart' | 'cancel') {
    if (!stats || scheduling || compacting) return;
    if (at === 'next_restart') {
      const ok = await confirmer.ask(
        `Compact otto.db (${formatBytes(stats.size_bytes)}) the next time Otto’s daemon starts? ` +
          `It makes a compacted, verified copy before anything opens the database, so no write waits; that start takes ` +
          `about ${secs(stats.estimated_offline_ms)} s longer. The original file is kept until the new one opens cleanly. ` +
          'Nothing is deleted.',
        { title: 'Compact at next restart', confirmLabel: 'Schedule' },
      );
      if (!ok || destroyed || scheduling || compacting) return;
    }
    scheduling = true;
    try {
      const r = await api.post<DbCompactScheduled>('/admin/db/compact', { confirm: true, at });
      if (destroyed) return;
      if (at === 'next_restart') {
        toasts.success('Compaction scheduled', `Runs at the next daemon start (≈${secs(r.estimated_offline_ms)} s).`);
      } else {
        toasts.success('Scheduled compaction canceled');
      }
      await load();
    } catch (e) {
      if (!destroyed) toasts.error('Couldn’t schedule the compaction', msg(e));
    } finally {
      if (!destroyed) scheduling = false;
    }
  }

  async function compact() {
    if (!stats || compacting || scheduling) return;
    const ok = await confirmer.ask(
      `Rewrite otto.db (${formatBytes(stats.size_bytes)}) to give back about ${formatBytes(stats.free_bytes)} of free space? ` +
        'While it runs — usually under a minute, longer for a large database — every database write waits, so sessions, ' +
        'workflows and the UI may stall or show errors. Nothing is deleted. Run it when no agents are busy.',
      { title: 'Compact database', confirmLabel: 'Compact now', danger: true },
    );
    if (!ok || destroyed || compacting || scheduling) return;
    compacting = true;
    try {
      const res = await api.post<DbCompactReport>('/admin/db/compact', { confirm: true });
      if (destroyed) return;
      last = res;
      toasts.success('Database compacted', `Freed ${formatBytes(res.freed_bytes)} in ${(res.duration_ms / 1000).toFixed(1)} s.`);
      await load();
    } catch (e) {
      if (!destroyed) toasts.error('Couldn’t compact the database', msg(e));
    } finally {
      if (!destroyed) compacting = false;
    }
  }

  // a11y-6-01: announce at the state edge — a status element inserted
  // together with its text is not read by VoiceOver/WebKit.
  $effect(() => {
    if (last) announce(`Compacted: ${formatBytes(last.before_bytes)} → ${formatBytes(last.after_bytes)} in ${(last.duration_ms / 1000).toFixed(1)} s.`);
  });
</script>

<section class="db-card" aria-label="Database storage">
  <h2 class="card-title">Database storage</h2>
  <p>Old audit and event logs, review retry data and expired sign-ins are pruned automatically, and the database is
    tidied every hour. Run history is kept unless you choose a window below. Space freed by pruning is reused but the
    file only shrinks after a one-time compaction.</p>
  <div class="history">
    <label for="run-history-days">Run history</label>
    {#if settings}
      <select
        id="run-history-days"
        class="input"
        value={String(historyDays)}
        disabled={savingHistory}
        aria-describedby="run-history-hint"
        onchange={setHistory}
      >
        {#each historyChoices as d (d)}
          <option value={String(d)}>{runHistoryLabel(d)}</option>
        {/each}
      </select>
    {:else if historyError}
      <LoadState what="the retention setting" variant="compact" error={historyError} empty={true} onretry={loadSettings} />
    {:else}
      <span class="dim">Reading…</span>
    {/if}
  </div>
  <p id="run-history-hint" class="dim">
    Old goal-loop iterations. Off by default; at least 14 days.
  </p>
  {#if !stats}
    <LoadState what="the database size" {loading} error={loadError} empty={true} onretry={load} />
  {:else}
    <dl class="facts">
      <div><dt>Size</dt><dd>{formatBytes(stats.size_bytes)}</dd></div>
      <div><dt>Reclaimable</dt><dd>{formatBytes(stats.free_bytes)}</dd></div>
      <div>
        <dt>Compaction</dt>
        <dd>
          {#if stats.compaction_scheduled}
            Scheduled for the next restart (≈{secs(stats.estimated_offline_ms)} s)
          {:else}
            {compacted ? 'Done — free space is returned hourly' : 'Not yet'}
          {/if}
        </dd>
      </div>
    </dl>
    <div class="controls">
      {#if stats.compaction_scheduled}
        <button class="btn" disabled={scheduling} onclick={() => schedule('cancel')}>Cancel scheduled compaction</button>
      {:else}
        <button class="btn" disabled={scheduling || compacting || stats.compacting} onclick={() => schedule('next_restart')}>
          <Icon name="db" size={13} />
          Compact at next restart…
        </button>
      {/if}
      <button class="btn" disabled={compacting || stats.compacting} onclick={compact}>
        {compacting || stats.compacting ? 'Compacting…' : compacted ? 'Compact again now…' : 'Compact now…'}
      </button>
    </div>
    {#if last}
      <p class="notice">{formatBytes(last.before_bytes)} → {formatBytes(last.after_bytes)} in {(last.duration_ms / 1000).toFixed(1)} s.</p>
    {/if}
  {/if}
</section>

<style>
  .db-card { background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius-m); box-shadow: var(--shadow-card); padding: 16px 18px; margin: 0 0 16px; max-width: var(--settings-col); }
  .card-title { margin: 0 0 6px; font-size: var(--fs-m); font-weight: 600; }
  p { margin: 0 0 8px; font-size: var(--fs-s); line-height: 1.5; }
  .dim { color: var(--text-dim); }
  .facts { display: flex; flex-wrap: wrap; gap: 8px 24px; margin: 10px 0 0; font-size: var(--fs-s); }
  .facts dt { color: var(--text-dim); }
  .facts dd { margin: 2px 0 0; font-weight: 500; font-variant-numeric: tabular-nums; }
  .controls { display: flex; flex-wrap: wrap; gap: 8px; margin: 12px 0 0; }
  .notice { margin: 10px 0 0; color: var(--success); }
  .history { display: flex; flex-wrap: wrap; align-items: center; gap: 8px 12px; margin: 10px 0 4px; font-size: var(--fs-s); }
  .history label { font-weight: 500; }
  .history select { min-inline-size: 12rem; max-inline-size: 100%; }
</style>
