<script lang="ts">
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { plural } from '../../lib/plural';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import { toastError } from '../../lib/toastError';
  import { sectionLabel } from './sections';
  import PageBody from '../../lib/components/PageBody.svelte';
  import SectionIntro from './SectionIntro.svelte';
  // Admin active-sessions overview: list every session daemon-wide; terminate
  // (kill the PTY, keep the row) or remove (delete the row + history), one at a
  // time or in bulk. "Remove all exited" prunes the background/ephemeral
  // sessions (insights, analysis, …) that otherwise accumulate without bound.
  import { api } from '../../lib/api/client';
  import type { AdminSessionRow, AdminSessionsResp } from '../../lib/api/types';
  import { auth } from '../../lib/stores/auth.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import StatusBadge from '../../lib/components/StatusBadge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { idleWord, sentenceCase, type Tone } from '../../lib/status';
  import { statusSourceOf } from '../../lib/providerRegistry';
  import type { LiveEvent } from '../../lib/live';
  import { usePageLiveQuery } from '../../lib/pagePoll.svelte';

  let sessions: AdminSessionRow[] = $state.raw([]);
  let loading = $state(true);
  let loadError = $state('');
  let busy: Set<string> = $state.raw(new Set());
  let selected: Set<string> = $state.raw(new Set());
  let bulkBusy = $state(false);
  // backend-performance-6-05: the daemon pages the overview (unarchived by
  // default, newest first); archived history is opt-in.
  let includeArchived = $state(false);
  let nextCursor = $state<string | null>(null);
  let loadingMore = $state(false);

  const exitedCount = $derived(sessions.filter((s) => !s.live).length);
  const liveCount = $derived(sessions.length - exitedCount);
  // Background runs (insights, analysis…) pile up as ended rows; a Live /
  // Ended filter finds the running ones without scrolling past them.
  let show = $state<'all' | 'live' | 'ended'>('all');
  // Only filter while both kinds exist (the control hides otherwise), so a
  // refresh that empties one side can't strand the table on nothing.
  const effShow = $derived(exitedCount > 0 && liveCount > 0 ? show : 'all');
  const visible = $derived(
    effShow === 'all' ? sessions : sessions.filter((s) => (effShow === 'live' ? s.live : !s.live)),
  );
  const allSelected = $derived(visible.length > 0 && visible.every((s) => selected.has(s.id)));
  function setShow(next: 'all' | 'live' | 'ended'): void {
    show = next;
    // Never act on rows the filter hides.
    const ids = new Set(visible.map((s) => s.id));
    const nextSel = new Set<string>();
    for (const id of selected) if (ids.has(id)) nextSel.add(id);
    selected = nextSel;
  }

  $effect(() => {
    // overviewUrl reads includeArchived synchronously, so a toggle triggers exactly one load.
    void load();
  });

  function overviewUrl(cursor?: string, rows = 0): string {
    const q = new URLSearchParams();
    if (rows > PAGE) q.set('limit', String(rows));
    if (includeArchived) q.set('include_archived', 'true');
    if (cursor) q.set('cursor', cursor);
    const qs = q.toString();
    return qs ? `/admin/sessions?${qs}` : '/admin/sessions';
  }

  /** The daemon's default page, and the most one read returns. */
  const PAGE = 200;
  const MAX_PAGE = 1000;
  let refreshing = false;
  /** The list changed under an action or a "Load more" here: read it after. */
  let missed = false;
  let generation = 0;
  let moreSeq = 0;
  let destroyed = false;
  $effect(() => () => {
    destroyed = true;
    generation++;
    moreSeq++;
  });
  /** `background`: the list changed elsewhere. It reads as many rows as are
   *  loaded, with no loading state, and keeps them when it fails. */
  async function load(background = false): Promise<boolean> {
    // Let "Load more" finish: replacing its list would drop the page it adds.
    if (background && loadingMore) { missed = true; return true; }
    missed = false;
    // Overtaking a load that still shows its skeleton means finishing it.
    const quiet = background && !loading;
    const request = ++generation;
    moreSeq++;
    loadingMore = false;
    if (!quiet) loading = true;
    refreshing = true;
    try {
      const shown = quiet ? sessions : [];
      const resp = await api.get<AdminSessionsResp>(overviewUrl(undefined, Math.min(shown.length, MAX_PAGE)));
      if (generation !== request) return true;
      const read = new Set(resp.sessions.map((s) => s.id));
      // Rows past what one read returns stay as they are, and so does the
      // cursor after the last of them.
      const tail = shown.length > MAX_PAGE ? shown.slice(shown.findLastIndex((s) => read.has(s.id)) + 1) : [];
      sessions = [...resp.sessions, ...tail];
      if (!tail.length) nextCursor = resp.next_cursor ?? null;
      // Drop selections for rows that no longer exist.
      const ids = new Set(sessions.map((s) => s.id));
      const nextSel = new Set<string>();
      for (const id of selected) if (ids.has(id)) nextSel.add(id);
      selected = nextSel;
      loadError = '';
      return true;
    } catch (e) {
      if (generation === request && !quiet) loadError = loadErrorText(e);
      return false;
    } finally {
      if (generation === request) loading = refreshing = false;
    }
  }

  async function follow(): Promise<boolean> {
    if (busy.size || bulkBusy) { missed = true; return true; }
    return load(true);
  }

  /** Does this event need the list read again? A status flip is applied to
   *  its row instead: a working agent sends many. */
  function onSessionEvent(ev: LiveEvent): boolean {
    if (ev.type !== 'session_status') return true;
    if (refreshing) return true; // that answer may be older than this event
    const status = ev.status as AdminSessionRow['status'];
    const row = sessions.find((s) => s.id === ev.session_id);
    if (!row) return false;
    if (row.live !== (status !== 'exited' && status !== 'reconnectable')) return true;
    if (row.status !== status) sessions = sessions.map((s) => (s === row ? { ...s, status } : s));
    return false;
  }
  // Session events reach the owner, their workspace's admins and root; for
  // anyone else who may open this page the read every 30 s is what follows.
  usePageLiveQuery({
    run: follow,
    on: ['session_status', 'session_created', 'session_removed', 'session_renamed', 'session_archive_changed'],
    match: onSessionEvent,
    fallbackMs: 30_000,
    safetyMs: auth.isRoot ? 60_000 : 30_000,
    minIntervalMs: 1_000,
  });

  async function loadMore(): Promise<void> {
    if (!nextCursor || loadingMore) return;
    const request = generation;
    const seq = ++moreSeq;
    loadingMore = true;
    try {
      const resp = await api.get<AdminSessionsResp>(overviewUrl(nextCursor));
      if (generation !== request || seq !== moreSeq) return;
      const have = new Set(sessions.map((s) => s.id));
      sessions = [...sessions, ...resp.sessions.filter((s) => !have.has(s.id))];
      nextCursor = resp.next_cursor ?? null;
    } catch (e) {
      if (generation === request && seq === moreSeq) toastError('Couldn’t load more sessions', e);
    } finally {
      if (generation === request && seq === moreSeq) {
        loadingMore = false;
        if (missed) void load(true);
      }
    }
  }

  function setIncludeArchived(on: boolean): void {
    moreSeq++;
    loadingMore = false;
    sessions = [];
    nextCursor = null;
    selected = new Set();
    includeArchived = on;
  }

  function toggle(id: string): void {
    const next = new Set(selected);
    if (next.has(id)) next.delete(id);
    else next.add(id);
    selected = next;
  }
  function toggleAll(): void {
    selected = allSelected ? new Set() : new Set(visible.map((s) => s.id));
  }

  async function act(id: string, kind: 'terminate' | 'remove'): Promise<void> {
    busy = new Set(busy).add(id);
    try {
      await api.post(`/admin/sessions/${encodeURIComponent(id)}/${kind}`, {});
    } finally {
      const nextBusy = new Set(busy);
      nextBusy.delete(id);
      busy = nextBusy;
    }
  }

  function sessionMenu(event: MouseEvent, session: AdminSessionRow): void {
    const { id, title, owner_username, live } = session;
    const items: MenuItem[] = [
      { label: `${title || 'Untitled session'} · @${owner_username}`, disabled: true },
      { separator: true },
    ];
    if (live) items.push({ label: 'Terminate and keep history…', action: () => void terminate(id, title) });
    items.push({ label: 'Delete session and transcript…', icon: 'trash', danger: true, action: () => void remove(id, title) });
    ctxMenu.show(event, items);
  }

  async function terminate(id: string, title: string): Promise<void> {
    if (busy.has(id) || bulkBusy || (typeof destroyed === 'boolean' && destroyed)) return;
    const ok = await confirmer.ask(
      `Terminate “${title || 'Untitled session'}”? Its process is killed and every viewer is disconnected. The session stays in the list (and its history is kept).`,
      { title: 'Terminate session', confirmLabel: 'Terminate', danger: true },
    );
    if (!ok || busy.has(id) || bulkBusy || (typeof destroyed === 'boolean' && destroyed)) return;
    try {
      await act(id, 'terminate');
      if (typeof destroyed === 'boolean' && destroyed) return;
      toasts.success('Session terminated', title);
      await load();
    } catch (e) {
      if (typeof destroyed === 'boolean' && destroyed) return;
      toastError(`Couldn’t terminate “${title}”`, e);
      if (missed) void load(true); // an action that worked reads it anyway
    }
  }

  async function remove(id: string, title: string): Promise<void> {
    if (busy.has(id) || bulkBusy || (typeof destroyed === 'boolean' && destroyed)) return;
    const ok = await confirmer.ask(
      `Delete “${title || 'Untitled session'}”? The session and its transcript are permanently deleted. Usage may retain the title and time.`,
      { title: 'Delete session', confirmLabel: 'Delete', danger: true },
    );
    if (!ok || busy.has(id) || bulkBusy || (typeof destroyed === 'boolean' && destroyed)) return;
    try {
      await act(id, 'remove');
      if (typeof destroyed === 'boolean' && destroyed) return;
      toasts.success('Session deleted', title);
      await load();
    } catch (e) {
      if (typeof destroyed === 'boolean' && destroyed) return;
      toastError(`Couldn’t delete “${title}”`, e);
      if (missed) void load(true);
    }
  }

  // Run `kind` over `ids` with bounded concurrency, after one confirm.
  async function runBulk(ids: string[], kind: 'terminate' | 'remove', label: string): Promise<void> {
    if (ids.length === 0 || bulkBusy || (typeof destroyed === 'boolean' && destroyed)) return;
    const ok = await confirmer.ask(
      `${label} ${plural(ids.length, 'session')}?${
        kind === 'remove' ? ' Their transcripts are permanently deleted. Usage may retain titles and times.' : ' Their processes are killed; the rows and history are kept.'
      }`,
      { title: `${label} sessions`, confirmLabel: label, danger: true },
    );
    if (!ok || bulkBusy || (typeof destroyed === 'boolean' && destroyed)) return;
    bulkBusy = true;
    let done = 0;
    let failed = 0;
    const queue = [...ids];
    const worker = async (): Promise<void> => {
      while (queue.length) {
        const id = queue.shift();
        if (id === undefined) break;
        try {
          await act(id, kind);
          done++;
        } catch {
          failed++;
        }
      }
    };
    await Promise.all(Array.from({ length: 4 }, worker));
    bulkBusy = false;
    if (typeof destroyed === 'boolean' && destroyed) return;
    selected = new Set();
    const past = kind === 'remove' ? 'Deleted' : 'Terminated';
    if (failed === 0) toasts.success(`${past} ${plural(done, 'session')}`);
    else toasts.error(`Couldn’t ${label.toLowerCase()} ${plural(failed, 'session')}`, `${done} succeeded, ${failed} failed. Refresh and try again.`);
    await load();
  }

  const bulkTerminate = (): Promise<void> => runBulk([...selected], 'terminate', 'Terminate');
  const bulkRemove = (): Promise<void> => runBulk([...selected], 'remove', 'Delete');
  const removeExited = (): Promise<void> =>
    runBulk(
      sessions.filter((s) => !s.live).map((s) => s.id),
      'remove',
      'Delete',
    );

  // One word + one tone per state (matches StatusDot's vocabulary): working
  // is the only green; idle is neutral; an exited PTY reads "Ended".
  function statusInfo(s: AdminSessionRow): { tone: Tone; label: string } {
    const st = s.status.toLowerCase();
    if (s.live && st === 'working') return { tone: 'success', label: 'Working' };
    if (s.live && st === 'running') return { tone: 'info', label: 'Running' };
    if (s.live && st === 'idle') return { tone: 'neutral', label: idleWord(statusSourceOf(s, auth.meta)) };
    if (st === 'reconnectable') return { tone: 'neutral', label: 'Suspended' };
    if (st === 'exited' || !s.live) return { tone: 'neutral', label: 'Ended' };
    return { tone: 'neutral', label: sentenceCase(st) };
  }
</script>

<div class="settings-section">
  <PageHeader title={sectionLabel('sessions')} subtitle="All sessions across all users">
    {#snippet actions()}
      {#if exitedCount > 0}
        <button class="btn small" data-overflow="-1" data-icon="trash" onclick={removeExited} disabled={bulkBusy || loading}>
          Delete all ended ({exitedCount})…
        </button>
      {/if}
      {#if !loadError}
        <button class="btn small" data-icon="refresh" onclick={() => void load()} disabled={loading || bulkBusy}>
          <Icon name="refresh" size={12} /> {loading && sessions.length ? 'Refreshing…' : 'Refresh'}
        </button>
      {/if}
    {/snippet}
  </PageHeader>
  <PageBody width="readable" onrefresh={loading || bulkBusy || loadingMore ? undefined : () => load()}>
  <SectionIntro>
    Use <strong>Terminate</strong> to stop a live process and keep its session and history, or
    <strong>Delete</strong> to remove the session and its transcript permanently. Usage may retain its title and time.
  </SectionIntro>

  {#if sessions.length > 0 && exitedCount > 0 && liveCount > 0}
    <div class="segmented show" role="group" aria-label="Show sessions">
      <button class:active={show === 'all'} aria-pressed={show === 'all'} onclick={() => setShow('all')}>All <span class="n">{sessions.length}</span></button>
      <button class:active={show === 'live'} aria-pressed={show === 'live'} onclick={() => setShow('live')}>Live <span class="n">{liveCount}</span></button>
      <button class:active={show === 'ended'} aria-pressed={show === 'ended'} onclick={() => setShow('ended')}>Ended <span class="n">{exitedCount}</span></button>
    </div>
  {/if}

  <label class="archived-toggle">
    <input type="checkbox" checked={includeArchived} onchange={(e) => setIncludeArchived(e.currentTarget.checked)} disabled={loading} />
    Include archived sessions
  </label>

  {#if selected.size > 0}
    <div class="bulk-bar" role="toolbar" aria-label="Selected sessions">
      <span class="bulk-count">{selected.size} selected</span>
      <button class="btn small ghost" onclick={() => (selected = new Set())} disabled={bulkBusy}>Clear selection</button>
      <button class="btn small" onclick={bulkTerminate} disabled={bulkBusy}>Terminate…</button>
      <button class="btn small danger" onclick={bulkRemove} disabled={bulkBusy}>Delete…</button>
    </div>
  {/if}

  <p class="dim" role="status">{includeArchived ? 'Current and archived sessions' : 'Current sessions only'} · {loading ? 'Loading sessions…' : loadError ? 'Unavailable' : `${sessions.length} loaded`}</p>
  <LoadState what="sessions"  {loading} error={loadError} empty={sessions.length === 0} rows={4} onretry={() => void load()}>
    {#snippet emptyView()}
      <EmptyState variant="page" icon="terminal" title="No sessions" body="No user has an agent or connection session right now. New sessions appear here for every user." />
    {/snippet}
    <div class="card session-table">
      <div class="table-inner">
        <div class="session-head">
          <span class="col-sel">
            <input type="checkbox" checked={allSelected} onchange={toggleAll} aria-label="Select all sessions" />
          </span>
          <span class="col-owner">Owner</span>
          <span class="col-kind">Kind / provider</span>
          <span class="col-title">Title</span>
          <span class="col-status">Status</span>
          <span class="col-viewers">Viewers</span>
          <span class="col-action"><span class="sr-only">Actions</span></span>
        </div>
        {#each visible as s (s.id)}
          {@const info = statusInfo(s)}
          <div class="session-row" class:row-sel={selected.has(s.id)}>
            <span class="col-sel">
              <input
                type="checkbox"
                checked={selected.has(s.id)}
                onchange={() => toggle(s.id)}
                aria-label={`Select ${s.title || 'untitled session'}`}
              />
            </span>
            <span class="col-owner ellip" title={s.owner_username}>
              <span class="owner-name">{s.owner_username}</span>
            </span>
            <span class="col-kind ellip" title={`${s.kind} · ${s.provider}`}>
              <span class="chip kind-chip">{sentenceCase(s.kind)}</span>
              <span class="dim provider-name">{s.provider}</span>
            </span>
            <span class="col-title ellip" title={s.title}>{s.title || '—'}</span>
            <span class="col-status">
              <StatusBadge variant="text" tone={info.tone} label={info.label} title={`Stored status: ${sentenceCase(s.status)}`} />
            </span>
            <span class="col-viewers dim">{s.viewers > 0 ? s.viewers : '—'}</span>
            <span class="col-action">
              <button
                class="icon-btn"
                disabled={busy.has(s.id) || bulkBusy}
                aria-haspopup="menu"
                aria-label={`Actions for ${s.title || 'untitled session'} by @${s.owner_username}`}
                title={`Actions for ${s.title || 'untitled session'}`}
                onclick={(e) => sessionMenu(e, s)}
              >
                <Icon name="more" size={14} />
              </button>
            </span>
          </div>
        {/each}
      </div>
    </div>
    {#if nextCursor}
      <div class="more">
        <button class="btn small" onclick={() => void loadMore()} disabled={loadingMore} aria-busy={loadingMore}>
          {loadingMore ? 'Loading more sessions…' : 'Load more'}
        </button>
      </div>
    {/if}
  </LoadState>
  </PageBody>
</div>

<style>
  .archived-toggle {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    margin-block-end: 8px;
    font-size: var(--fs-s);
  }
  .more {
    display: flex;
    justify-content: center;
    padding-block: 8px;
  }
  /* Section chrome: shared PageHeader bar + scrolling PageBody. */
  .settings-section {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .sr-only {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip: rect(0 0 0 0);
    white-space: nowrap;
  }
  .show {
    margin: 0 0 10px;
  }
  .show .n {
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
  }
  .bulk-bar {
    flex-wrap: wrap;
    max-width: var(--settings-col);
    box-sizing: border-box;
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 0 0 10px;
    padding-block: 6px; padding-inline: 12px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface-2);
  }
  .bulk-count {
    font-size: var(--fs-s);
    color: var(--text-dim);
    margin-inline-end: auto;
  }
  /* Wide table scrolls inside its card, never the page. */
  .session-table {
    container-type: inline-size;
    max-width: var(--settings-col);
    overflow-x: auto;
  }
  .table-inner {
    min-width: 0;
  }
  .session-head,
  .session-row {
    display: grid;
    grid-template-columns: 28px 120px 150px minmax(0, 1fr) 100px 60px 40px;
    align-items: center;
    gap: 8px;
    padding: 6px 12px;
    min-height: 36px;
    font-size: var(--fs-s);
  }
  .session-head {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.06em;
    color: var(--text-dim);
    border-bottom: 1px solid var(--border);
  }
  .session-row + .session-row {
    border-top: 1px solid var(--border);
  }
  .session-row:hover {
    background: var(--hover);
  }
  .session-row.row-sel {
    background: var(--accent-soft);
  }
  .col-sel {
    display: flex;
    align-items: center;
  }
  .owner-name {
    font-weight: 500;
  }
  .ellip {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .col-kind {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .provider-name {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: var(--fs-xs);
  }
  .kind-chip {
    flex-shrink: 0;
  }
  .dim {
    color: var(--text-dim);
  }
  .col-viewers {
    text-align: end;
    font-variant-numeric: tabular-nums;
  }
  .col-action {
    display: flex;
    justify-content: flex-end;
    align-items: center;
    gap: 4px;
  }
  @container (max-width: 704px) {
    .session-head { display: flex; }
    .session-head .col-kind, .session-head .col-title,
    .session-head .col-status, .session-head .col-viewers { display: none; }
    .session-head .col-owner { display: none; }
    .session-head::after { content: 'Select all'; font-size: var(--fs-xs); }
    .session-row {
      grid-template-columns: 24px minmax(0, 1fr) auto 36px;
      grid-template-areas: 'pick title title menu' '. owner status status' '. kind viewers viewers';
      row-gap: 2px;
    }
    .col-sel { grid-area: pick; }
    .col-owner { grid-area: owner; }
    .col-kind { grid-area: kind; }
    .col-title { grid-area: title; white-space: normal; overflow-wrap: anywhere; font-weight: 500; }
    .col-status { grid-area: status; justify-self: end; }
    .col-viewers { grid-area: viewers; }
    .col-viewers::before { content: 'Viewers · '; }
    .col-action { grid-area: menu; }
  }
</style>
