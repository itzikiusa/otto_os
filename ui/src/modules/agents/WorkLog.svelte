<script module lang="ts">
  import { getDateTimeFormat } from '../../lib/intlCache';
  const WORKLOG_FULL_FMT = getDateTimeFormat(undefined, { dateStyle: 'short', timeStyle: 'medium' });
</script>

<script lang="ts">
  import { getNumberFormat } from '../../lib/intlCache';
  import { onDestroy, onMount, tick } from 'svelte';
  import type { RuntimeSession, Session } from '../../lib/api/types';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { loadedEdits } from '../../lib/stores/loadedEdits.svelte';
  import { nowMinute, rel } from '../../lib/stores/now.svelte';
  import { sessionUsage } from '../../lib/stores/sessionUsage.svelte';
  import { transcript } from '../../lib/stores/transcript.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { checkpoint, stillCurrent, workEvidence, workState, workTarget, workWord, workerCounts, type WorkRow, type WorkRuntime } from './workEvidence';
  import type { EditReference } from './editReference';

  let { rows, runtime, usageAt, usageWs, refresh, refreshing, onback, onbusy, onopen, onclose }: {
    rows: WorkRow[];
    runtime: WorkRuntime | null;
    usageWs: string;
    usageAt: number | null | undefined;
    refresh: () => Promise<void>;
    refreshing: boolean;
    onback: () => void;
    onclose: () => void;
    onbusy: (busy: boolean) => void;
    onopen: (s: Session) => void;
  } = $props();

  let back: HTMLButtonElement;
  let selected = $state('');
  const buttons = $state<Record<string, HTMLButtonElement>>({});
  let checked = $state<string[]>([]);
  let busy = $state(false);
  let result = $state('');
  let disposed = false;
  onMount(() => { back.focus(); });
  onDestroy(() => { disposed = true; });

  function canManage(row: WorkRow, thread?: RuntimeSession | null) {
    return !!thread && !!auth.me?.id && !row.stale && !row.session.archived &&
      row.session.live !== false && !['exited', 'reconnectable'].includes(row.session.status) && thread.id === row.session.id &&
      thread.created_by === auth.me?.id && thread.workspace_id === ws.currentId &&
      row.session.workspace_id === ws.currentId && ws.myRole !== 'viewer' &&
      !auth.isImpersonating && auth.can('agents', 'edit');
  }
  const entries = $derived(rows.map(row => {
    const s = row.session;
    const thread = s.meta?.runtime === 'structured' ? runtime?.get(s.id) : null;
    const state = workState(row, thread);
    const mayAct = canManage(row, thread);
    const stop = mayAct && (state === 'Active' || state === 'Waiting') && (thread?.status === 'working' || thread?.status === 'awaiting_permission');
    const key = JSON.stringify([s.workspace_id, s.id, thread?.meta?.last_turn_started_at ?? thread?.last_sequence]);
    return { row, s, thread, state, stop, key, revive: mayAct && state === 'Stopped' && thread?.status === 'dormant',
      next: checkpoint(state, row, thread, state === 'Scheduled' ? nowMinute() : undefined) } as const;
  }));
  type Entry = typeof entries[number];
  const entryStats = $derived.by(() => {
    let w = 0, f = 0;
    const byId = new Map<string, Entry>();
    for (let i = 0; i < entries.length; i++) {
      const e = entries[i];
      if (e.state === 'Waiting') w++;
      else if (e.state === 'Failed') f++;
      if (!byId.has(e.s.id)) byId.set(e.s.id, e);
    }
    return { waiting: w, failed: f, byId };
  });
  const waiting = $derived(entryStats.waiting);
  const failed = $derived(entryStats.failed);
  const workers = $derived(workerCounts(entries));
  function workerLine(id: string) {
    const group = workers.get(id);
    if (!group) return '';
    return [`${group.total} ${group.total === 1 ? 'worker' : 'workers'}`, `${group.active} active`,
      `${group.waiting} waiting`, `${group.failed} failed`, group.stopped && `${group.stopped} stopped`,
      group.scheduled && `${group.scheduled} scheduled`, group.idle && `${group.idle} idle`,
      group.complete && `${group.complete} with completed turns`, group.unknown && `${group.unknown} unknown`,
    ].filter(Boolean).join(' · ');
  }
  const picked = $derived(selected ? entryStats.byId.get(selected) : undefined);
  const Checkpoints = lazyComponent(() => import('./AgentCheckpoints.svelte'));
  let target = $state.raw<EditReference>();
  let origin: HTMLButtonElement | undefined;
  const canReview = $derived(picked && picked.s.workspace_id === ws.currentId && picked.s.kind === 'agent' &&
    !picked.s.archived && !picked.s.connection_id && picked.s.live !== false && !picked.row.stale &&
    ws.myRole !== 'viewer' && !auth.isImpersonating && auth.can('agents', 'edit'));
  function returnToSummary() {
    target = undefined;
    void tick().then(() => (origin?.isConnected ? origin : back).focus());
  }
  $effect(() => {
    if (target && (!canReview || target.session !== selected || target.workspace !== ws.currentId)) returnToSummary();
  });
  const checkedSet = $derived(new Set(checked));
  const marked = $derived(entries.filter(e => e.stop && checkedSet.has(e.key)));
  const evidence = $derived.by(() => {
    const s = picked?.s;
    if (!s || !picked || picked.row.stale) return null;
    if (s.meta?.runtime === 'structured') {
      const projection = loadedEdits.events?.(s.id);
      if (!projection || !picked.thread || projection.lastSequence < picked.thread.last_sequence) return null;
      return workEvidence({ projection }, picked.state);
    }
    const c = transcript.peek(s.id);
    return c && !c.missed && !c.error && !c.unavailable && c.transcript
      ? workEvidence({ turns: c.turns }, picked.state) : null;
  });
  const totals = $derived(usageAt && picked?.s.workspace_id === usageWs ? sessionUsage.byWorkspace[usageWs]?.[picked.s.id] : null);
  const money = getNumberFormat('en-US', { style: 'currency', currency: 'USD', maximumFractionDigits: 3 });
  function view(id: string) {
    const previous = selected;
    selected = id;
    result = '';
    void tick().then(() => (buttons[previous] ?? back).focus());
  }

  // A selection is a list of exact threads, never a mutable family or every
  // session currently visible. Recheck each owner and turn after confirmation.
  async function act(chosen: Entry[], revive = false) {
    if (busy || !runtime || !chosen.length) return;
    const intent = revive ? 'Reopen thread' : chosen.length === 1 ? 'Stop turn' : 'Stop selected turns';
    const action = revive
      ? 'Restart this agent without sending a message. If the provider cannot resume, the conversation may start fresh.'
      : 'Interrupt the current turn and cancel pending requests in each selected thread. Background tasks and other threads will keep running.';
    const source = runtime;
    const requests = chosen.flatMap(e => e.thread && (revive ? e.revive : e.stop)
      ? [{ id: e.s.id, target: workTarget(e.thread), name: e.row.workspace + ' · ' + e.s.title }] : []);
    if (!requests.length || requests.length !== chosen.length) return;
    const names = requests.map(r => r.name);
    busy = true;
    onbusy(true);
    result = '';
    try {
      const ok = await confirmer.ask([action, '', ...names].join('\n'), {
        title: intent + '?', confirmLabel: intent, danger: !revive,
      });
      if (!ok || disposed) return;
      let accepted = 0;
      for (const { id, target } of requests) {
        if (disposed || runtime !== source) break;
        try {
          const current = await source.loadOne(id);
          const row = rows.find(r => r.session.id === id);
          if (disposed || runtime !== source || !row || !canManage(row, current) ||
              current.title !== row.session.title || !stillCurrent(target, current)) continue;
          if (revive) { await source.reopen(id); accepted++; }
          else if ((await source.interrupt(id))?.interrupted) accepted++;
        } catch { /* An unreadable or changed thread cannot be assumed stopped. */ }
      }
      checked = [];
      result = accepted + ' of ' + chosen.length + ' requests accepted.' +
        (accepted < chosen.length ? ' Some threads changed or could not be updated. Check each before retrying.' : ' Check the latest status below.');
      await refresh().catch(() => { result += ' Refresh sessions to check the result.'; });
    } finally { busy = false; onbusy(false); }
  }

  function when(at: string | null) {
    const ms = at ? Date.parse(at) : Number.NaN;
    if (!Number.isFinite(ms)) return 'Time unavailable';
    const d = new Date(ms);
    return Number.isNaN(d.getTime()) ? 'Time unavailable' : WORKLOG_FULL_FMT.format(d);
  }
</script>

{#if target && canReview}
  <LazyMount lazy={Checkpoints} what="file checkpoint" onerror={returnToSummary}
    props={{ rows, target, onclose, onbusy, onback: returnToSummary }} />
{/if}
<section aria-label="Work log" hidden={!!target && !!canReview}>
  <div class="actions">
    <button type="button" class="btn ghost small" bind:this={back} disabled={busy} onclick={() => selected ? view('') : onback()}>{selected ? 'Back to work log' : 'Back to overview'}</button>
    <strong>{waiting} waiting · {failed} failed</strong>
    <button type="button" class="btn small" disabled={refreshing || busy} onclick={() => void refresh()}>Refresh sessions</button>
  </div>
  <div role="status">{result}</div>
  {#if !selected}
    <h3>Work log</h3>
    <p>Open a session summary to review recorded edits and test commands.</p>
    {#if marked.length}
      <div class="actions">
        <button type="button" class="btn small" disabled={busy} onclick={() => void act(marked)}>Stop selected turns ({marked.length})…</button>
        <button type="button" class="btn small ghost" disabled={busy} onclick={() => (checked = [])}>Clear selection</button>
      </div>
    {/if}
    {#each entries as entry (entry.s.id)}
      {@const group = workerLine(entry.s.id)}
      <div class="worker">
        {#if entry.stop}
          <input type="checkbox" aria-label={'Select ' + entry.s.title + ' for stop'} value={entry.key} bind:group={checked} disabled={busy} />
        {/if}
        <button type="button" class="summary" bind:this={buttons[entry.s.id]} disabled={busy} onclick={() => view(entry.s.id)}>
          <span><strong dir="auto">{entry.s.title}</strong>
            <span>{entry.row.workspace} · {entry.s.provider} · {rel(entry.s.last_active_at, { long: true })}</span>
            {#if entry.row.parentTitle}<span>Delegated by {entry.row.parentTitle}</span>{/if}
            {#if group}<span>{group}</span>{/if}
          </span>
          <span class="state"><strong class:waiting={entry.state === 'Waiting'} class:failed={entry.state === 'Failed'}>{workWord(entry.state, entry.row)}</strong>
            <span>{entry.next}</span>
          </span>
        </button>
      </div>
    {:else}
      <p>No sessions in the current view.</p>
    {/each}
  {:else if !picked}
    <p>This session is no longer in the current view. Return to the work log to check the remaining sessions.</p>
  {:else}
    {@const e = picked}
    {@const group = workerLine(e.s.id)}
    <h3 dir="auto">{e.s.title}</h3>
    <p>{e.row.workspace} · {e.s.provider} · {workWord(e.state, e.row)} · {e.next}</p>
    {#if group}<p>{group}</p>{/if}
    <p>Last activity {when(e.s.last_active_at)}</p>
    <p>{totals && totals.events > 0 && Number.isFinite(totals.cost_usd) ? 'Session cost ' + money.format(totals.cost_usd) + ' · Last 30 days · Read ' + rel(usageAt!, { long: true }) : 'Session cost unavailable'}</p>
    <div class="actions">
      <button type="button" class="btn small" disabled={busy || e.row.stale || e.s.archived} onclick={() => onopen(e.s)}>Continue in session</button>
      {#if e.stop}
        <button type="button" class="btn small" disabled={busy} onclick={() => void act([e])}>Stop turn…</button>
      {:else if e.revive}
        <button type="button" class="btn small" disabled={busy} onclick={() => void act([e], true)}>Reopen thread…</button>
      {/if}
    </div>
    {#if e.stop || e.revive}
      <p>Stopping ends a turn. Reopening a thread does not replay the turn.</p>
    {/if}
    {#if !evidence}
      <p>{e.row.stale ? 'Status is out of date. Refresh sessions before reviewing.' : 'Evidence unavailable. Open the conversation to load its recorded work.'}</p>
    {:else}
      {@const lastExit = evidence.tests.findLast(run => run.exit != null)}
      {#if lastExit}
        <p>Latest verified test command exit {lastExit.exit} · Turn {lastExit.turn} · Command {lastExit.index} · {when(lastExit.at)}</p>
      {:else}
        <p>No verified test command exit in the loaded events.</p>
      {/if}
      <h4>Recorded changes</h4>
      {#if evidence.edits.length}
        <p>{evidence.files} known {evidence.files === 1 ? 'file' : 'files'} · +{evidence.added} −{evidence.removed} lines in recorded patches{evidence.incomplete || evidence.unknownFile ? ' · Partial' : ''}</p>
        <details>
          <summary>Review changes ({evidence.edits.length})</summary>
          {#each evidence.edits as edit}
            <div class="event">
              <strong>{edit.file ? 'File ' + edit.file : 'Unknown file'} · {edit.delta ? '+' + edit.delta.added + ' −' + edit.delta.removed : 'Patch unavailable'}</strong>
              <span>Turn {edit.turn} · Edit {edit.index} · {when(edit.at)}</span>
              {#if canReview && edit.delta && edit.file}
                <button type="button" class="btn small" onclick={event => {
                  origin = event.currentTarget;
                  target = { workspace: e.s.workspace_id, session: e.s.id, source: edit.source };
                }}>Review checkpoint</button>
              {/if}
            </div>
          {/each}
        </details>
      {:else}<p>No successful edits recorded here.</p>{/if}
      <h4>Test commands</h4>
      {#each evidence.tests as run}
        <details>
          <summary>Verify {run.runner} · {run.outcome}{run.counts ? ' · ' + run.counts.run + ' run, ' + run.counts.skipped + ' skipped, ' + run.counts.failed + ' failed' : ''}</summary>
          <div class="event">
            <strong>Turn {run.turn} · Command {run.index} · {when(run.at)}</strong>
            <span>{run.outcome === 'Stopped' ? 'Stopped before the turn finished.' : run.exit != null ? 'Verified command exit ' + run.exit + '.' : 'Exit code unavailable.'} {run.counts ? 'Counts reported by the test runner.' : 'Test counts unavailable.'}</span>
          </div>
        </details>
      {:else}<p>No supported test command recorded here.</p>{/each}
      <p>Only loaded events{evidence.limited ? ' (latest 500)' : ''}. Edits may overlap or have changed since. A command exit alone cannot verify individual tests.</p>
    {/if}
  {/if}
</section>

<style>
  section { overflow-wrap: anywhere; color: var(--text-dim); font-size: var(--fs-s); }
  h3, h4, strong { color: var(--text); }
  h3, h4 { margin-block: var(--sp-3) var(--sp-1); font-size: var(--fs-m); }
  p { margin-block: var(--sp-2); }
  .actions { display: flex; flex-wrap: wrap; gap: var(--sp-2); align-items: center; }
  .actions strong { margin-inline-end: auto; }
  .worker { display: flex; align-items: center; border-block-start: 1px solid var(--separator); }
  .summary { display: flex; justify-content: space-between; gap: var(--sp-3); padding: var(--sp-3) var(--sp-2); flex: 1; min-inline-size: 0; font: inherit; color: inherit; background: transparent; border: 0; text-align: start; cursor: pointer; }
  .summary:hover { background: var(--hover); }
  .summary:focus-visible, summary:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .summary > span, .event { display: grid; gap: var(--sp-1); min-inline-size: 0; }
  .state { text-align: end; max-inline-size: 44%; }
  .event { margin-block: var(--sp-1); padding: var(--sp-2); background: var(--bg); }
  .event button { justify-self: start; }
  summary { padding-block: var(--sp-2); cursor: pointer; color: var(--accent-text); }
  .waiting { color: var(--warning); }
  .failed { color: var(--danger); }
</style>
