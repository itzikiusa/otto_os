// Notification center: persisted notices + unread count + settings.
//
// Fed by REST (`/notifications`) on load and by the events WS (`notification`
// event, routed from events.svelte.ts). Warn/error notices optionally raise a
// native OS notification via the Rune notification plugin.

import { untrack } from 'svelte';
import { api } from '../api/client';
import type { BulkNoticeResult, Notice, NoticeAction, NoticeSeverity, NotificationSettings, Session } from '../api/types';
import { toasts } from '../toast.svelte';
import { openExternal } from '../external';
import { ws } from './workspace.svelte';
import { router } from '../router.svelte';
import { parseNoticeRoute } from '../noticeRoute';
import { isEmbedded } from '../desktop';
import { toastError } from '../toastError';
import { loadErrorText } from '../loadError';
import { confirmer } from '../confirm.svelte';

const BULK_MAX = 500;
const isDesktopApp = typeof window !== 'undefined' && '__OTTO_DESKTOP__' in window;
export type SessionNoticeState = 'waiting' | 'idle' | 'exited' | 'tasks_done' | 'other';

export interface NoticeRow {
  key: string;
  notices: Notice[];
  latest: Notice;
  unread: boolean;
  severity: NoticeSeverity;
  title: string;
  text: string;
  sessionId: string | null;
  provider: string | null;
  state: SessionNoticeState | null;
  bucket: 0 | 1 | 2;
}

const SEV_RANK: Record<NoticeSeverity, number> = { info: 0, warn: 1, error: 2 };

// Cache parsed notice timestamps so sorting doesn't construct two Date objects per comparison.
const noticeTsCache = new WeakMap<Notice, number>();
function noticeTimeMs(n: Notice): number {
  let t = noticeTsCache.get(n);
  if (t === undefined) {
    t = Date.parse(n.created_at);
    if (Number.isNaN(t)) t = 0;
    noticeTsCache.set(n, t);
  }
  return t;
}

function newestFirst(a: Notice, b: Notice): number {
  return noticeTimeMs(b) - noticeTimeMs(a);
}

/** `session:{id}:{suffix}` → `{ id, state }`; null for any other key. */
export function parseSessionKey(key: string | null | undefined): { id: string; state: SessionNoticeState } | null {
  if (!key?.startsWith('session:')) return null;
  const parts = key.split(':');
  if (parts.length < 3) return null;
  const suffix = parts[parts.length - 1];
  const id = parts.slice(1, -1).join(':');
  if (!id) return null;
  const known: SessionNoticeState[] = ['waiting', 'idle', 'exited', 'tasks_done'];
  return { id, state: (known as string[]).includes(suffix) ? (suffix as SessionNoticeState) : 'other' };
}

/** Recover the session title/provider from a notice body when the session is
 *  no longer in the workspace list: monitor.rs writes "«title» (provider) is
 *  idle… / has ended…", activity.rs writes "«title» · detail". */
function parseSessionBody(body: string): { title: string | null; provider: string | null; detail: string | null } {
  const m = body.match(/^(.+?) \(([^()]+)\) (?:is idle|has ended)/);
  const dot = body.indexOf(' · ');
  const detail = dot >= 0 ? body.slice(dot + 3).trim() || null : null;
  if (m) return { title: m[1], provider: m[2], detail };
  if (dot > 0) return { title: body.slice(0, dot), provider: null, detail };
  return { title: null, provider: null, detail: null };
}

function sessionStateLabel(state: SessionNoticeState, latest: Notice, source?: Session['status_source']): string {
  switch (state) {
    case 'waiting':
      return latest.severity === 'info' ? 'Waiting for your input' : 'Needs your attention';
    case 'idle':
      return source === 'screen' ? 'Quiet' : 'Idle'; // the word its row shows (lib/status.ts)
    case 'exited':
      return 'Ended';
    case 'tasks_done':
      return 'Finished its tasks';
    default:
      return latest.title;
  }
}

/** Fold the flat notice list into center rows (see `NoticeRow`). Pure except
 *  for the session lookup, so the store can `$derived` it. */
export function buildRows(
  notices: Notice[],
  findSession: (id: string) => Pick<Session, 'title' | 'provider' | 'status_source'> | undefined,
): NoticeRow[] {
  const groups = new Map<string, Notice[]>();
  const rows: NoticeRow[] = [];
  for (const n of notices) {
    const sk = parseSessionKey(n.source_key);
    if (n.kind === 'session' && sk) {
      const key = `session:${sk.id}`;
      const g = groups.get(key);
      if (g) g.push(n);
      else groups.set(key, [n]);
      continue;
    }
    rows.push({
      key: n.id,
      notices: [n],
      latest: n,
      unread: !n.read,
      severity: n.severity,
      title: n.title,
      text: n.body,
      sessionId: null,
      provider: null,
      state: null,
      bucket: n.severity === 'info' ? 2 : 1,
    });
  }
  for (const [key, group] of groups) {
    group.sort(newestFirst);
    const latest = group[0];
    const sk = parseSessionKey(latest.source_key)!;
    const live = findSession(sk.id);
    const parsed = parseSessionBody(latest.body);
    const label = sessionStateLabel(sk.state, latest, live?.status_source);
    const severity = group.reduce<NoticeSeverity>(
      (hi, n) => (SEV_RANK[n.severity] > SEV_RANK[hi] ? n.severity : hi),
      'info',
    );
    rows.push({
      key,
      notices: group,
      latest,
      unread: group.some((n) => !n.read),
      severity,
      title: live?.title || parsed.title || 'Session',
      text: parsed.detail ? `${label} · ${parsed.detail}` : label,
      sessionId: sk.id,
      provider: live?.provider ?? parsed.provider,
      state: sk.state,
      bucket: sk.state === 'waiting' ? 0 : latest.severity === 'info' ? 2 : 1,
    });
  }
  return rows.sort((a, b) => a.bucket - b.bucket || newestFirst(a.latest, b.latest));
}

const DEFAULT_SETTINGS: NotificationSettings = {
  expiry_threshold_days: 7,
  native_enabled: true,
  session_events: true,
  native_on_waiting: true,
};

/** Client-side ceiling on held notices: the server list is capped at 200, but
 *  live `ingest` only prepends, so a long day would otherwise grow forever. */
export const NOTICE_CAP = 300;

/** Trim `list` (newest first) to `cap`, dropping the oldest READ notices
 *  first; unread ones go only when they alone exceed the cap. */
export function capNotices(list: Notice[], cap = NOTICE_CAP): Notice[] {
  let excess = list.length - cap;
  if (excess <= 0) return list;
  const drop = new Set<Notice>();
  for (let i = list.length - 1; i >= 0 && excess > 0; i--) {
    if (list[i].read) {
      drop.add(list[i]);
      excess--;
    }
  }
  const kept = drop.size ? list.filter((n) => !drop.has(n)) : list;
  return kept.length > cap ? kept.slice(0, cap) : kept;
}

/** Merge notices the event stream delivered while a `/notifications` GET was
 *  in flight (`ingested`, oldest first) into its snapshot (`fetched`, newest
 *  first). The snapshot may predate them: an ingested notice the snapshot
 *  lacks — or carries an OLDER copy of (a re-fired `:waiting` keeps its id
 *  with a newer `created_at`) — goes back on top; a snapshot copy at least as
 *  new is the server's truth (read state included) and wins. */
export function mergeInFlight(fetched: Notice[], ingested: Notice[]): Notice[] {
  if (!ingested.length) return capNotices(fetched);
  const byId = new Map<string, Notice>(), promoted = new Map<string, Notice>();
  for (const x of fetched) if (!byId.has(x.id)) byId.set(x.id, x);
  for (const n of ingested) {
    const have = byId.get(n.id);
    if (have && have.created_at >= n.created_at) continue;
    byId.set(n.id, n); promoted.delete(n.id); promoted.set(n.id, n);
  }
  if (!promoted.size) return capNotices(fetched);
  return capNotices([...[...promoted.values()].reverse(), ...fetched.filter((x) => !promoted.has(x.id))]);
}

/** Internal marker: a load answered for a previous identity (dropped). */
const STALE = Symbol('stale-identity');

class NotificationStore {
  /** Raw: every write replaces the array (and edited notices) wholesale. */
  notices: Notice[] = $state.raw([]);
  settings: NotificationSettings = $state({ ...DEFAULT_SETTINGS });
  /** True once GET /notifications/settings has succeeded for the current identity;
   *  guards against saving fallback defaults over unknown server preferences. */
  prefsLoaded = $state(false);
  prefsLoading = $state(false);
  prefsLoadError: string | null = $state(null);
  private prefsInflight: Promise<void> | null = null;
  private prefsSeq = 0;
  private confirmedSettings: NotificationSettings = { ...DEFAULT_SETTINGS };
  private settingsQueue: Promise<void> = Promise.resolve();
  private fieldGen: Record<string, number> = {};
  loading = $state(false);
  loaded = $state(false);
  /** Last load failure (null once a load succeeds) — the bell shows it with a
   *  Retry instead of an empty "all caught up" that would be a lie. */
  error: string | null = $state(null);
  /** A load has FINISHED for this identity — succeeded or failed. The bell's
   *  spinner keys on this, not `loaded`: a failed first load while the event
   *  stream ingested rows left `loaded` false with rows present and no error
   *  pane, so the panel spun forever (S12-305). */
  settled = $state(false);

  project = $state.raw<(() => Notice[]) | null>(null);
  workCount = $state.raw<(() => number) | null>(null);
  displayed = $derived(this.project?.() ?? this.notices);
  /** Number of unread notices. */
  unread: number = $derived(this.displayed.filter((n) => !n.read).length);

  /** What rows read from the session list — only tracked for sessions referenced
   *  by current session notices so unrelated session churn leaves rows untouched. */
  private sessionLabels: string = $derived.by(() => {
    const byId = ws.sessionById;
    let out = '';
    for (let i = 0; i < this.notices.length; i++) {
      const n = this.notices[i];
      if (n.kind !== 'session') continue;
      const sk = parseSessionKey(n.source_key);
      if (!sk) continue;
      const s = byId ? byId.get(sk.id) : (ws.getSession?.(sk.id) ?? undefined);
      if (s) out += `${s.id}\u0001${s.title}\u0001${s.provider}\u0001${s.status_source}\u0002`;
    }
    return out;
  });

  /** Center rows: session notices grouped per session (see `buildRows`). */
  rows: NoticeRow[] = $derived.by(() => {
    void this.sessionLabels;
    const byId = untrack(() => ws.sessionById);
    return buildRows(this.displayed, (id) => (byId ? byId.get(id) : (untrack(() => ws.getSession?.(id)) ?? undefined)));
  });

  /** Unread ROWS — drives the bell badge, so it matches what the panel lists. */
  unreadRows: number = $derived(this.rows.filter((r) => r.unread).length);

  /** Highest severity among unread notices (null when all read) — colours the
   *  badge, so an info-only backlog doesn't shout in red. */
  unreadSeverity: NoticeSeverity | null = $derived(
    this.displayed.reduce<NoticeSeverity | null>(
      (hi, n) => (n.read ? hi : !hi || SEV_RANK[n.severity] > SEV_RANK[hi] ? n.severity : hi),
      null,
    ),
  );

  /** The first load in flight, for {@link ensureLoaded} to join. */
  private inflight: Promise<void> | null = null;

  /** Make sure notices are loaded at least once: joins a load already in flight. */
  ensureLoaded(): Promise<void> {
    if (untrack(() => this.loaded)) return Promise.resolve();
    return untrack(() => this.inflight) ?? this.load();
  }

  /** Single preferences loader shared by `load()` and Settings → Notifications. */
  loadSettings(opts: { force?: boolean } = {}): Promise<void> {
    const force = opts.force === true;
    if (!force && untrack(() => this.prefsLoaded)) return Promise.resolve();
    const running = untrack(() => this.prefsInflight);
    if (running && !force) return running;
    const p = this.loadSettingsOnce();
    this.prefsInflight = p;
    void p.finally(() => { if (this.prefsInflight === p) this.prefsInflight = null; });
    return p;
  }

  private async loadSettingsOnce(): Promise<void> {
    const epoch = this.identityEpoch;
    const seq = ++this.prefsSeq;
    this.prefsLoading = true;
    this.prefsLoadError = null;
    try {
      const fetched = await (api.bg?.get ?? api.get)<NotificationSettings>('/notifications/settings');
      if (epoch !== this.identityEpoch || seq !== this.prefsSeq) return;
      this.confirmedSettings = { ...fetched };
      this.settings = { ...fetched };
      this.prefsLoaded = true;
      this.prefsLoadError = null;
    } catch (e) {
      if (epoch !== this.identityEpoch || seq !== this.prefsSeq) return;
      this.prefsLoadError = loadErrorText(e);
    } finally {
      if (epoch === this.identityEpoch && seq === this.prefsSeq) this.prefsLoading = false;
    }
  }

  /** Load notices + settings from the daemon. Safe to call more than once. */
  load(): Promise<void> {
    const running = untrack(() => this.inflight);
    if (running && untrack(() => this.loading)) {
      void this.loadOnce();
      return running;
    }
    const p = this.loadOnce();
    this.inflight = p;
    void p.finally(() => { if (this.inflight === p) this.inflight = null; });
    return p;
  }

  private async loadOnce(): Promise<void> {
    // Read `this.loading` untracked so `$effect(() => void notifications.load())`
    // doesn't subscribe to it and loop. Queue one trailing reload on overlap.
    if (untrack(() => this.loading)) { this.reloadQueued = true; return; }
    this.loading = true;
    const since = this.ingestSeq;
    const epoch = this.identityEpoch;
    try {
      const [notices] = await Promise.all([
        (api.bg?.get ?? api.get)<Notice[]>('/notifications'),
        this.loadSettings({ force: untrack(() => this.prefsLoaded) }),
      ]);
      if (epoch !== this.identityEpoch) throw STALE;
      const fetched = notices.filter((n) => !this.isChannelSessionNotice(n));
      this.notices = mergeInFlight(fetched, this.ingestedSince(since));
      this.loaded = true;
      try { this.restoreNeedsYou(); } catch { /* best-effort re-derivation */ }
      this.error = null;
      this.settled = true;
    } catch (e) {
      if (e !== STALE && epoch === this.identityEpoch) {
        this.error = loadErrorText(e);
        this.settled = true;
      }
    } finally {
      this.loading = false;
    }
    if (this.reloadQueued) {
      this.reloadQueued = false;
      await this.load();
    }
  }

  private reloadQueued = false;
  /** Bumped on an identity change; a load answered for the old one is dropped. */
  private identityEpoch = 0;

  /** The signed-in identity changed (impersonate / stop / re-login, S13-02):
   *  notices are per user on the daemon, so the previous identity's list,
   *  in-flight load and ingest log must not mix with the new one's. Clears
   *  (a load in flight is dropped); the caller then calls `load()`, which
   *  queues behind a dropped in-flight one. */
  resetForIdentity(): void {
    this.identityEpoch += 1;
    this.notices = [];
    this.ingestLog = [];
    this.settings = { ...DEFAULT_SETTINGS };
    this.confirmedSettings = { ...DEFAULT_SETTINGS };
    this.prefsLoaded = false;
    this.prefsLoading = false;
    this.prefsLoadError = null;
    this.prefsInflight = null;
    this.prefsSeq += 1;
    this.fieldGen = {};
    this.loaded = false;
    this.settled = false;
    this.error = null;
  }
  /** Event-stream ingests, in order, for {@link load}'s in-flight merge. */
  private ingestSeq = 0;
  private ingestLog: { seq: number; notice: Notice }[] = [];

  private ingestedSince(seq: number): Notice[] {
    return this.ingestLog.filter((e) => e.seq > seq).map((e) => e.notice);
  }

  /** The live "needs you" flag is raised from the `:waiting` WS notice (see
   *  events.svelte.ts), so a reload — or a waiting notice that arrived while
   *  the app was closed — left the bell saying "Waiting for your input" while
   *  the sidebar and Home's "Needs you" said nothing. Re-derive it from the
   *  loaded list: a session whose LATEST notice is an unread `:waiting` one,
   *  and that isn't working now, still needs the operator. */
  private restoreNeedsYou(): void {
    const latest = new Map<string, Notice>();
    for (const n of this.notices) {
      const parsed = parseSessionKey(n.source_key);
      if (!parsed) continue;
      const prev = latest.get(parsed.id);
      if (!prev || Date.parse(n.created_at) > Date.parse(prev.created_at)) latest.set(parsed.id, n);
    }
    for (const [sid, n] of latest) {
      if (n.read || n.severity === 'info' || !n.source_key?.endsWith(':waiting') || n.action?.type !== 'open_session') continue;
      const st = ws.statusMap[sid];
      if (st && st !== 'idle') continue;
      // Only a notice newer than the last one the operator answered for this
      // session (persisted, daemon clock) re-raises — no re-raise on reload.
      const at = Date.parse(n.created_at);
      ws.markNeedsYou(sid, { noticeAt: Number.isFinite(at) ? at : undefined, restore: true });
    }
  }

  /**
   * Handle an incoming `notification` WS event: prepend the notice, bump the
   * unread count, and (when enabled) raise a native OS notification for
   * warn/error severities.
   */
  /** Background channel (Slack/Telegram) sessions end after every reply, so
   *  their "session ended / awaiting input" notices would flood the center.
   *  Suppress notices that target a channel-spawned session. */
  private isChannelSessionNotice(notice: Notice): boolean {
    if (notice.kind !== 'session') return false;
    const key = notice.source_key ?? '';
    const sid = key.startsWith('session:') ? key.split(':')[1] : null;
    if (!sid) return false;
    return ws.getSession(sid)?.meta?.source === 'channel';
  }

  ingest(notice: Notice): void {
    // The daemon de-dupes on `source_key`: a re-fired notice (a session that is
    // waiting AGAIN) comes back with the SAME id, refreshed in place — unread,
    // new body/severity/created_at. Replace ours (and move it to the top) or
    // the bell keeps showing it read while the server says unread. Only an
    // identical re-delivery is ignored.
    const known = this.notices.find((n) => n.id === notice.id);
    if (known && (known.created_at === notice.created_at || noticeTimeMs(known) > noticeTimeMs(notice))) return;
    if (this.isChannelSessionNotice(notice)) return;
    this.ingestLog = [...this.ingestLog.slice(-49), { seq: ++this.ingestSeq, notice }];
    this.notices = capNotices([notice, ...this.notices.filter((n) => n.id !== notice.id)]);
    if (this.wantsNative(notice)) void this.fireNative(notice);
  }

  /** Whether `notice` earns a native banner: any warn/error, plus — behind
   *  `native_on_waiting` (A2) — an info "Session awaiting input" (`:waiting`)
   *  for a session the user is NOT watching (window hidden / unfocused, or
   *  another session active). Codex, agy and custom providers only ever
   *  produce that info notice, so without this they never banner. */
  wantsNative(notice: Notice): boolean {
    if (!this.settings.native_enabled) return false;
    if (notice.severity === 'warn' || notice.severity === 'error') return true;
    if (this.settings.native_on_waiting === false) return false;
    if (!(notice.source_key ?? '').endsWith(':waiting')) return false;
    const action = notice.action;
    if (action?.type !== 'open_session') return false;
    const doc = typeof document !== 'undefined' ? document : null;
    const away = doc ? doc.hidden || !doc.hasFocus() : false;
    return away || ws.activeSessionId !== action.session_id;
  }

  // ── Native OS notification (Rune only) ───────────────────────────────────

  private async fireNative(notice: Notice): Promise<void> {
    // The side-by-side pane (an iframe) sees the same notices as its window:
    // one native banner per notice, from the main document only.
    if (!isDesktopApp || isEmbedded) return;
    try {
      const { sendNativeNotice } = await import('./nativeNotice');
      await sendNativeNotice(notice);
    } catch {
      // Plugin unavailable / denied — silently skip; the in-app center still has it.
    }
  }

  // ── Mutations (API + optimistic local state) ──────────────────────────────

  /** The operator entered / focused session `sid`: its unread "waiting" and
   *  "idle" notices are answered, so mark them read (one call; the daemon
   *  keeps it, so other windows and devices agree and a reload can't
   *  re-raise the session's flag from them). */
  /** The newest notice time (daemon clock) this client holds for session
   *  `sid` — what entering the session answers. */
  sessionNoticeAt(sid: string): number | undefined {
    let max: number | undefined;
    for (const n of this.notices) {
      if (parseSessionKey(n.source_key)?.id !== sid) continue;
      const t = Date.parse(n.created_at);
      if (Number.isFinite(t) && (max === undefined || t > max)) max = t;
    }
    return max;
  }

  async markSessionSeen(sid: string): Promise<void> {
    const ids = this.notices
      .filter((n) => {
        if (n.read) return false;
        const k = parseSessionKey(n.source_key);
        return k?.id === sid && (k.state === 'waiting' || k.state === 'idle');
      })
      .map((n) => n.id);
    if (ids.length) await this.markManyRead(ids);
  }

  // Only roll back the objects we changed. Even a snapshot of the same
  // revision may already reflect a successful read from another window.
  private optimisticRead(ids?: string[]) {
    const selected = ids && new Set(ids);
    const flipped = new Map<Notice, Notice>();
    const next = this.notices.map(n => {
      if (n.read || (selected && !selected.has(n.id))) return n;
      const optimistic = { ...n, read: true };
      flipped.set(optimistic, n);
      return optimistic;
    });
    if (!flipped.size) return null;
    this.notices = next;
    return {
      ids: [...flipped.values()].map(n => n.id),
      rollback: () => { this.notices = this.notices.map(n => flipped.get(n) ?? n); },
    };
  }

  async markRead(id: string): Promise<void> {
    const change = this.optimisticRead([id]);
    if (!change) return;
    try { await api.post(`/notifications/${encodeURIComponent(id)}/read`); }
    catch { change.rollback(); }
  }

  async markAllRead(): Promise<void> {
    const change = this.optimisticRead();
    if (!change) return;
    try { await api.post('/notifications/read-all'); }
    catch { change.rollback(); }
  }

  /** Mark every notice this client currently holds as read — what the open
   *  panel showed. One bulk call (the client holds ≤ 200); a backlog past the
   *  daemon's bulk cap falls back to one read-all call. */
  async markSeenRead(): Promise<void> {
    const ids = this.notices.filter((n) => !n.read).map((n) => n.id);
    if (ids.length === 0) return;
    if (ids.length > BULK_MAX) return this.markAllRead();
    await this.markManyRead(ids);
  }

  /** Mark a group of notices read (a grouped session row / the seen set) in
   *  ONE request + one `notifications_changed` broadcast (perf §15 N4). */
  async markManyRead(ids: string[]): Promise<void> {
    const epoch = this.identityEpoch;
    const change = this.optimisticRead(ids);
    if (!change) return;
    try {
      const result = await api.post<BulkNoticeResult>('/notifications/read', { ids: change.ids });
      if (epoch !== this.identityEpoch || !(result?.changed < change.ids.length)) return;
      // A bulk response can skip a global or inaccessible notice. It only
      // provides a count, so restore our revisions and reconcile from source.
    } catch {
      if (epoch !== this.identityEpoch) return;
      change.rollback();
      return;
    }
    change.rollback();
    await this.load();
  }

  /** Dismiss a group of notices (a grouped session row) in ONE request. */
  async dismissMany(ids: string[]): Promise<void> {
    const epoch = this.identityEpoch;
    const drop = new Set(ids);
    const back = this.notices.filter((n) => drop.has(n.id));
    if (back.length === 0) return;
    this.notices = this.notices.filter((n) => !drop.has(n.id));
    try {
      const result = await api.post<BulkNoticeResult>('/notifications/dismiss', { ids: back.map(n => n.id) });
      if (epoch !== this.identityEpoch || !(result?.changed < back.length)) return;
    } catch {
      if (epoch === this.identityEpoch) this.restoreDismissed(back);
      return;
    }
    // A shared notice can be skipped. Reconcile the count-only reply as for reads.
    this.restoreDismissed(back);
    await this.load();
  }

  private restoreDismissed(rows: Notice[]): void {
    const kept = new Set(this.notices.map(n => n.id));
    this.notices = capNotices([...rows.filter(n => !kept.has(n.id)), ...this.notices].sort(newestFirst));
  }

  async dismiss(id: string): Promise<void> {
    const epoch = this.identityEpoch;
    const removed = this.notices.find((n) => n.id === id);
    if (!removed) return;
    this.notices = this.notices.filter((n) => n.id !== id);
    try {
      await api.del(`/notifications/${encodeURIComponent(id)}`);
    } catch {
      if (epoch === this.identityEpoch) this.restoreDismissed([removed]);
    }
  }

  async clear(): Promise<void> {
    const epoch = this.identityEpoch;
    if (this.notices.length === 0) return;
    const removed = this.notices;
    this.notices = [];
    try {
      await api.del('/notifications');
    } catch {
      if (epoch === this.identityEpoch) this.restoreDismissed(removed);
    }
  }

  async saveSettings(next: NotificationSettings): Promise<void> {
    if (!this.prefsLoaded) {
      toasts.error(
        'Couldn’t save notification settings',
        this.prefsLoadError ?? 'Preferences haven’t finished loading yet. Reload and try again.',
      );
      return;
    }
    const keys = Object.keys(next) as Array<keyof NotificationSettings>;
    const patch: Partial<NotificationSettings> = {};
    const reqGen: Partial<Record<keyof NotificationSettings, number>> = {};
    for (const k of keys) {
      if (next[k] !== this.settings[k]) {
        (patch as Record<string, unknown>)[k] = next[k];
        this.fieldGen[k] = (this.fieldGen[k] ?? 0) + 1;
        reqGen[k] = this.fieldGen[k];
      }
    }
    const changed = Object.keys(patch) as Array<keyof NotificationSettings>;
    if (changed.length === 0) return;
    this.settings = { ...this.settings, ...patch };
    const epoch = this.identityEpoch;

    const run = async (): Promise<void> => {
      if (epoch !== this.identityEpoch) return;
      const body: NotificationSettings = { ...this.confirmedSettings, ...patch };
      try {
        const saved = await api.put<NotificationSettings>('/notifications/settings', body);
        if (epoch !== this.identityEpoch) return;
        this.confirmedSettings = { ...saved };
        const merged: NotificationSettings = { ...this.settings };
        for (const k of Object.keys(saved) as Array<keyof NotificationSettings>) {
          const genAtSave = reqGen[k];
          if (genAtSave !== undefined ? this.fieldGen[k] === genAtSave : (this.fieldGen[k] ?? 0) === 0 || merged[k] === body[k]) {
            (merged as unknown as Record<string, unknown>)[k] = saved[k];
          }
        }
        this.settings = merged;
      } catch (e) {
        if (epoch !== this.identityEpoch) return;
        // Revert ONLY the fields from this failed request that have not been
        // superseded by a newer edit to the same or another field.
        const reverted: NotificationSettings = { ...this.settings };
        for (const k of changed) {
          if (this.fieldGen[k] === reqGen[k]) {
            (reverted as unknown as Record<string, unknown>)[k] = this.confirmedSettings[k];
          }
        }
        this.settings = reverted;
        toastError('Couldn’t save notification settings', e);
      }
    };

    const queued = this.settingsQueue.then(run);
    this.settingsQueue = queued.catch(() => {});
    await queued;
  }

  // ── Actions ───────────────────────────────────────────────────────────────

  /**
   * Run a notice's action button. Marks the notice read as a side effect.
   * - open_url   → open in the system browser
   * - open_session → focus the session + jump to the Agents module
   * - reauth     → toast guidance (the actual re-auth happens in a terminal)
   * - open_route → open the run / task / loop an automation notice is about
   */
  async runAction(notice: Notice): Promise<void> {
    void this.markRead(notice.id);
    const action = notice.action;
    if (!action) return;
    await this.dispatch(action);
  }

  private async dispatch(action: NoticeAction): Promise<void> {
    switch (action.type) {
      case 'open_url':
        await openExternal(action.url);
        break;
      case 'open_session':
        await this.openSession(action.session_id);
        break;
      case 'reauth':
        this.guideReauth(action.target);
        break;
      case 'open_route':
        await this.openRoute(action.route, action.workspace_id ?? null);
        break;
    }
  }

  /** A session notice ("needs you", finished, …): open the session wherever it
   *  is. The main list carries only this workspace's sidebar sessions, so
   *  fetch others by id — then switch to ITS workspace, or (archived since
   *  the notice fired) offer to bring it back. */
  private async openSession(id: string): Promise<void> {
    const row = ws.getSession(id) ?? (await ws.ensureSession(id));
    if (!row) {
      toasts.warn('Session unavailable', 'It may have been deleted, or you no longer have access.');
      return;
    }
    const elsewhere = !ws.getSession(id) && row.workspace_id !== ws.currentId;
    if (elsewhere && !ws.workspaces.some((w) => w.id === row.workspace_id)) {
      toasts.warn('Workspace unavailable', 'It may have been removed, or you no longer have access.');
      return;
    }
    if (row.archived) {
      const name = row.title?.trim() || 'This session';
      const ok = await confirmer.ask(
        `“${name}” was archived. Unarchive it and open it? It resumes its saved conversation where it can.`,
        { title: 'Session archived', confirmLabel: 'Unarchive and open' },
      );
      if (!ok) return;
      try {
        await ws.unarchiveSession(id);
      } catch (e) {
        toastError('Couldn’t unarchive the session', e);
        return;
      }
    }
    if (elsewhere) await ws.openInWorkspace(row.workspace_id, id);
    else ws.navigateToSession(id);
  }

  /** Automation notices (failed task / workflow run / goal loop, workflow
   *  awaiting approval): switch to the item's workspace, then open the page
   *  and the item itself through its page port. */
  private async openRoute(route: string, workspaceId: string | null): Promise<void> {
    try {
      if (workspaceId && ws.currentId !== workspaceId) {
        if (!ws.workspaces.some((w) => w.id === workspaceId)) {
          toasts.warn('Workspace unavailable', 'It may have been removed, or you no longer have access.');
          return;
        }
        if (!(await ws.select(workspaceId))) return;
      }
      const target = parseNoticeRoute(route);
      const signal = new AbortController().signal;
      // The item's own URL (`<module>/<id>`) selects it — the same link a
      // reload, Back or a shared address restores. The page port only opens
      // what the URL doesn't carry (a workflow's run, a task's expanded row).
      switch (target.kind) {
        case 'workflow_run': {
          const { workflowsPagePort } = await import('../uiCommands/workflows');
          router.go(`workflows/${encodeURIComponent(target.workflowId)}`);
          const page = await workflowsPagePort.get(signal);
          if (await page.open(target.workflowId)) await page.openRun(target.workflowId, target.runId);
          break;
        }
        case 'scheduled_task': {
          const { scheduledTasksPort } = await import('../uiCommands/scheduled');
          router.go(`scheduled-tasks/${encodeURIComponent(target.taskId)}`);
          (await scheduledTasksPort.get(signal)).expand(target.taskId);
          break;
        }
        case 'goal_loop':
          router.go(`loops/${encodeURIComponent(target.loopId)}`);
          break;
        case 'route':
          // proof/<id>, swarm/<id>, product/<id>, workflows/<id>, … as sent.
          router.go(target.route);
          break;
      }
    } catch (e) {
      toastError('Couldn’t open it', e);
    }
  }

  private guideReauth(target: string): void {
    const map: Record<string, string> = {
      claude: 'Run `claude login` in a terminal to re-authenticate.',
      codex: 'Run `codex login` in a terminal to re-authenticate.',
    };
    let guidance = map[target];
    if (!guidance) {
      if (target.startsWith('git:')) guidance = 'Update the git account token in Settings → Git.';
      else if (target.startsWith('issue:')) guidance = 'Update the issue account token in Settings → Issues.';
      else guidance = `Re-authenticate ${target} to continue.`;
    }
    toasts.info('Re-authentication needed', guidance);
  }
}

export const notifications = new NotificationStore();
