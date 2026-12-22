import { safeJsonParse } from '../safeJson.ts';
// The connection library as every page reads it: ONE cached list of saved
// connection profiles + the shared section tree, fetched once per workspace
// and re-read only when the daemon says it changed (`connections_changed`,
// `resource_access_changed`, or a socket resync that may have lost one).
// Before this, the Connections page, the DB workbench and its dialogs each
// fetched `/workspaces/{id}/connections` (and the sections twice) on mount.
//
// It also remembers the last known health of each connection (a test, an
// open, a failed query) so the list can say "Connected · 14 ms" or "Can't
// connect" from what is already known — the list never tests a connection
// just because it rendered.

import { api } from '../api/client';
import type { Connection, ConnectionSection, Id } from '../api/types';
import { ws } from './workspace.svelte';
import type { ReadIssue } from '../readIssue';
import { appLive, type LiveEvent } from '../live';
import { syncResource } from '../resourceSync';
import { lsGet, lsSet } from '../storage';
import { rememberWork } from '../rememberWork';

/** Drop a deleted connection's saved drafts: every `otto_db_*:…:<id>` key
 *  (tabs and variable values, view, pipeline, pins — any user / workspace
 *  scope, and the session-storage quota fallback). Drafts can hold secrets
 *  the delete dialog says are gone (C-130). */
export function forgetConnectionDrafts(connId: Id): void {
  for (const store of [localStorage, sessionStorage]) {
    for (let i = store.length - 1; i >= 0; i--) {
      const key = store.key(i);
      if (key?.startsWith('otto_db_') && key.endsWith(`:${connId}`)) store.removeItem(key);
    }
  }
}

/** What the UI last learned about a connection's health. */
export interface ConnCheck {
  ok: boolean;
  /** Why it failed (ok=false), verbatim from the daemon. */
  message?: string;
  latencyMs?: number | null;
  serverVersion?: string | null;
  /** Epoch ms of the observation. */
  at: number;
}

/** `GET /connections/checks`: my own last test per connection, wherever I ran it. */
interface ServerCheck {
  connection_id: Id;
  ok: boolean;
  message: string;
  latency_ms?: number;
  server_version?: string;
  checked_at: string;
}

/** Opening the same connection again within this long is not told twice. */
const OPENED_AGAIN_MS = 60_000;

const CHECKS_KEY = 'otto.connections.checks';
const OPENED_KEY = 'otto.connections.opened';

function readJsonMap<T>(key: string): Record<Id, T> {
  try {
    const raw = lsGet(key);
    const v = safeJsonParse<unknown>(raw, null);
    return v && typeof v === 'object' ? (v as Record<Id, T>) : {};
  } catch {
    return {};
  }
}

// Compare connection settings in memory only. Pins, section moves and recent
// opens change display order but must not invalidate a test in progress.
function settings(c: Connection): string {
  return JSON.stringify([c.kind, c.params, c.secret_ref, c.environment, c.read_only]);
}

// Share readiness, not the HTTP response. A change can supersede a read
// while the workbench is waiting to decide whether a deep link exists.
function pendingLibrary() {
  let finish!: () => void;
  const ready = new Promise<void>((resolve) => { finish = resolve; });
  return { ready, finish };
}

class ConnectionListStore {
  private revisions = new Map<Id, number>();

  /** An opaque edit counter also catches a password replacement behind the
   *  same secret reference, or moving away from a target and back again. */
  captureRevision(c: Connection, scope: 'workspace' | 'global' = 'workspace'): () => boolean {
    const id = c.id, revision = this.revisions.get(id), initial = settings(c);
    const workspace = ws.currentId;
    return () => {
      const row = this.rows.find((r) => r.id === id);
      return (scope === 'global' || workspace === ws.currentId) && revision === this.revisions.get(id) && !!row && settings(row) === initial;
    };
  }

  private invalidateChecks(ids: Id[]): void {
    if (!ids.length) return;
    const next = { ...this.checks };
    for (const id of ids) {
      this.revisions.set(id, (this.revisions.get(id) ?? 0) + 1);
      delete next[id];
    }
    this.checks = next;
    lsSet(CHECKS_KEY, JSON.stringify(next));
  }

  rows: Connection[] = $state.raw([]);
  sections: ConnectionSection[] = $state.raw([]);
  /** The first load for the current workspace has finished (ok or failed). */
  loaded = $state(false);
  loading = $state(false);
  loadIssue = $state.raw<ReadIssue | null>(null);
  get error(): string | null { return this.loadIssue?.detail ?? null; }
  checks: Record<Id, ConnCheck> = $state.raw(readJsonMap<ConnCheck>(CHECKS_KEY));

  private openedAt: Record<Id, string> = readJsonMap<string>(OPENED_KEY);

  private wsKey: Id | null = null;
  private listeners = new Set<(rows: Connection[]) => void>();
  private stale = true;
  private inflight: ReturnType<typeof pendingLibrary> | null = null;
  /** Bumped per read: only the newest read's answer is applied — an older one
   *  may predate a change, or belong to the previous workspace. */
  private seq = 0;

  /** Load unless the cached list is current for this workspace. */
  ensure(): Promise<void> {
    const wid = ws.currentId;
    if (!wid) return Promise.resolve();
    if (wid === this.wsKey && this.inflight) return this.inflight.ready;
    if (wid === this.wsKey && !this.stale && this.loaded) return Promise.resolve();
    return this.refresh();
  }

  /** Re-read now; a read already on the wire is superseded, not waited on. */
  refresh(): Promise<void> {
    const wid = ws.currentId;
    if (!wid) return Promise.resolve();
    if (this.wsKey !== wid) {
      // Another workspace: never show the previous one's rows as this one's.
      this.inflight?.finish();
      this.inflight = null;
      this.wsKey = wid;
      this.loaded = false;
      this.loadIssue = null;
      this.rows = [];
      this.sections = [];
    }
    this.stale = false;
    const pending = this.inflight ??= pendingLibrary();
    const seq = ++this.seq;
    void this.fetch(wid, seq).finally(() => {
      if (seq !== this.seq) return;
      this.inflight = null;
      pending.finish();
    });
    return pending.ready;
  }

  private async fetch(wid: Id, seq: number): Promise<void> {
    this.loading = true;
    try {
      // noDedupe: the client folds identical GETs into one, so a re-read after
      // a write (an import, a save) would otherwise get a pre-write answer.
      const [rows, sections] = await Promise.all([
        api.get<Connection[]>(`/workspaces/${wid}/connections`, undefined, { noDedupe: true }),
        // Sections are optional: a failure leaves a flat list, never an error.
        api.get<ConnectionSection[]>(`/workspaces/${wid}/connection-sections`, undefined, { noDedupe: true }).catch(() => null),
      ]);
      if (seq !== this.seq) return;
      const byId = new Map(rows.map(c => [c.id, c]));
      this.invalidateChecks(this.rows.filter(c => {
        const incoming = byId.get(c.id);
        return !incoming || settings(c) !== settings(incoming);
      }).map(c => c.id));
      this.rows = rows.map((c) => this.withLocalOpened(c));
      if (sections) this.sections = sections;
      this.loadIssue = null;
      this.notify();
      if (!this.loaded) void this.loadChecks();
    } catch (e) {
      if (seq !== this.seq) return;
      // A disconnected client may be unable to fetch the explanations too.
      const help = await import('../readIssue').catch(() => null);
      if (seq === this.seq) this.loadIssue = help?.readIssue('connections', e) ?? {
        source: 'connections', status: null, kind: 'unavailable', detail: 'Check the connection and retry.',
      };
    } finally {
      if (seq === this.seq) {
        this.loading = false;
        this.loaded = true;
      }
    }
  }

  /** The daemon said the library changed (`changed`: a change event, which
   *  may postdate a read on the wire; else a resync): refetch if anyone has read it. */
  invalidate(changed = false): void {
    this.stale = true;
    if (this.loaded || (changed && this.inflight)) void this.refresh();
  }

  /** Called with the rows after every successful (re)load — the workbench
   *  prunes tabs of deleted connections without fetching on its own. */
  onRefreshed(fn: (rows: Connection[]) => void): () => void {
    this.listeners.add(fn);
    return () => this.listeners.delete(fn);
  }

  private withLocalOpened(c: Connection): Connection {
    const local = this.openedAt[c.id];
    if (!local) return c;
    if (c.last_opened_at && c.last_opened_at >= local) return c;
    return { ...c, last_opened_at: local };
  }

  /** Replace one row in place (after a save/move) without a refetch; a saved
   *  `edit` may have fixed (or broken) it, so its old health verdict goes. */
  upsert(c: Connection, edited = false): void {
    const row = this.withLocalOpened(c);
    const i = this.rows.findIndex((x) => x.id === row.id);
    if (edited || (i >= 0 && settings(this.rows[i]) !== settings(c))) this.invalidateChecks([c.id]);
    this.rows = i === -1 ? [...this.rows, row] : this.rows.map((x) => (x.id === row.id ? row : x));
    this.notify();
  }

  /** A deleted connection: drop it, its open stamp and its saved drafts (C-130). */
  remove(id: Id): void {
    this.invalidateChecks([id]);
    forgetConnectionDrafts(id);
    if (id in this.openedAt) {
      const { [id]: _, ...rest } = this.openedAt;
      this.openedAt = rest;
      lsSet(OPENED_KEY, JSON.stringify(rest));
    }
    this.rows = this.rows.filter((x) => x.id !== id);
    this.notify();
  }

  private notify(): void {
    for (const fn of this.listeners) fn(this.rows);
  }

  /** Record what the UI just learned about a connection's health. */
  recordCheck(id: Id, check: Omit<ConnCheck, 'at'> & { at?: number }): void {
    this.checks = { ...this.checks, [id]: { ...check, at: check.at ?? Date.now() } };
    lsSet(CHECKS_KEY, JSON.stringify(this.checks));
  }

  /** Take over the tests I ran in another window or on another device: a newer
   *  result than the one known here wins, one from before an edit does not. */
  async loadChecks(): Promise<void> {
    const before = new Map(this.revisions);
    let found: ServerCheck[];
    try {
      found = await api.get<ServerCheck[]>('/connections/checks', undefined, { noDedupe: true });
    } catch {
      return; // what is known here stays
    }
    if (!Array.isArray(found)) return;
    const next = { ...this.checks };
    let changed = false;
    for (const c of found) {
      const at = Date.parse(c.checked_at);
      if (!Number.isFinite(at) || at <= (next[c.connection_id]?.at ?? 0)) continue;
      if (before.get(c.connection_id) !== this.revisions.get(c.connection_id)) continue;
      next[c.connection_id] = { ok: c.ok, message: c.message, latencyMs: c.latency_ms ?? null, serverVersion: c.server_version ?? null, at };
      changed = true;
    }
    if (!changed) return;
    this.checks = next;
    lsSet(CHECKS_KEY, JSON.stringify(next));
  }

  /** A workbench status change (ready / failed) as a check. */
  recordStatus(id: Id, s: { phase: string; error?: string; latencyMs?: number; serverVersion?: string }): void {
    if (s.phase === 'ready') this.recordCheck(id, { ok: true, latencyMs: s.latencyMs ?? null, serverVersion: s.serverVersion ?? null });
    else if (s.phase === 'error') this.recordCheck(id, { ok: false, message: s.error });
  }

  /** The connection was opened just now (keeps "opened 2 min ago" honest
   *  across refreshes and reloads even when a DB opens via /db/schema rather
   *  than POST /connections/{id}/open), and told to the daemon, so Recent
   *  agrees in every window and on every device. */
  stampOpened(id: Id): void {
    const row = this.rows.find(r => r.id === id);
    if (row) rememberWork({ kind: 'connection', id, label: row.name }, row.workspace_id);
    const last = Date.parse(this.openedAt[id] ?? '');
    if (row && !(Date.now() - last < OPENED_AGAIN_MS)) {
      void api.post(`/connections/${encodeURIComponent(id)}/opened`).catch(() => {});
    }
    const now = new Date().toISOString();
    this.openedAt = { ...this.openedAt, [id]: now };
    lsSet(OPENED_KEY, JSON.stringify(this.openedAt));
    this.rows = this.rows.map((x) => (x.id === id ? { ...x, last_opened_at: now } : x));
  }
}

export const connectionList = new ConnectionListStore();

/** Can this cue change the list? An access write on another kind of resource
 *  (an MCP server, an AWS account…) cannot; one without a `kind` (a group,
 *  role or grant change) can. */
export function changesConnectionList(ev: LiveEvent): boolean {
  return ev.type !== 'resource_access_changed' || ev.kind === undefined || ev.kind === 'connection';
}

if (typeof window !== 'undefined') {
  appLive.on(['connections_changed', 'resource_access_changed'], (ev) => {
    if (changesConnectionList(ev)) connectionList.invalidate(true);
  });
  appLive.onResync(() => connectionList.invalidate());
  // A test I ran in another window or on another device.
  syncResource({
    kinds: ['connection_check'],
    refetch: () => (connectionList.loaded ? connectionList.loadChecks() : undefined),
    ignoreOwn: true,
  });
}
