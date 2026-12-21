// Workspaces + sessions + tab/split state for the shell and Agent Mode.

import { api, getToken } from '../api/client';
import { plural } from '../plural';
import { workflowRuns, type WorkflowRunEvent } from './workflowRuns.svelte';
import { router } from '../router.svelte';
import type { ActiveWorkflowRun, AttachedIssue, CreateSessionReq, Id, OpenAgentSessionReq, OpenAgentSessionResp, OttoEvent, Session, SessionStatus, Workspace, WorkspaceSettings, WorkspaceWithRole } from '../api/types';
import { toasts } from '../toast.svelte';
import { confirmer } from '../confirm.svelte';
import { respawnChoice, type RestartChoice } from '../freshRestart';
import { ui, clientId } from './ui.svelte';
import { winKey } from '../win';
import { lsGet, lsRemove, lsSet } from '../storage';
import { layout, type Axis } from './splitLayout.svelte';
import { MAX_PANES, LS_PANES, keepPane, parseTabRefs, sessionRef, storeTabs, type PaneKind, type PaneRef } from './splitLayout';
import { isEmbedded } from '../desktop';
import { SCRATCH_WORKSPACE_ID, sessionVerbsApply } from './sessionScope';
import type { WorkspaceBootPrefetch } from './workspaceBootPrefetch';
import type { WorkspaceTakeoverSummary } from './takeoverAccountability';
import { runtimeFlagged } from './runtimeAttention.svelte';
import { applyStatusPatches, canDropExited, mergeWorkspaceDiscovery, patchSessionIn, recordSessionChange, replaySessionChanges, staleStatusIds, type SessionChange, type SessionUpdates, type StatusPatch } from './sessionPatch';
import { BUCKET_COLLATOR, bucketSessions, hiddenFromAgents, idChunks, inThreadsScope, isForeground, isShownKind, isThreadSurfaceSession, partitionSessionsForWorkspace, sessionRoute, shownListQuery, visibleNeedsYouCount, visibleWorkingCount } from './sessionBuckets';
import { whenIdle } from '../lazy-component.svelte';
import { toastError } from '../toastError';
import { loadErrorText } from '../loadError';
import { SessionAttention } from '../attention';

/** Persisted raise/seen times behind the "needs you" flag (lib/attention.ts). */
export const LS_ATTENTION = 'otto_attention_v2';

/** Archived rows per "Load more" page (per scope: workspace / scratch). */
const ARCHIVED_PAGE = 100;
/** How long an exited background row stays in `sessions` before it is
 *  dropped (perf R2) — a draft dialog's embedded agent outlives its turn. */
const EXITED_BACKGROUND_GRACE_MS = 30_000;

// Layout state is per-WINDOW (multi-window): winKey() namespaces these by the
// window's label so two windows never clobber each other's workspace/tabs/view.
// The main window keeps the legacy unprefixed keys.
const LS_CURRENT = 'otto_workspace';

/** Boot-time shown-list requests for the saved workspace (perf G3). */
interface BootSessions {
  updates: SessionUpdates;
  key: string;
  own: Promise<Session[]>;
  scratch: Promise<Session[]>;
}
const LS_TABS = 'otto_tabs_'; // + workspace id
// App-wide (deliberately NOT winKey-namespaced): whether the sidebar lists
// sessions from every workspace, grouped by workspace, instead of only the
// current one. Default ON — a session shouldn't vanish on a workspace switch.
const LS_ALL_WS = 'otto_nav_all_ws';

// The scratch ("No workspace") id lives in the rune-free `sessionScope.ts` so
// the pure scope rules there are unit-testable; re-exported for callers.
export { SCRATCH_WORKSPACE_ID };

// The background-source blacklist, `isForeground` and the one-pass sidebar
// bucketing live in the rune-free `sessionBuckets.ts` (unit-tested there).
export { hiddenFromAgents, isForeground, isThreadSurfaceSession };

/** Per-device session isolation (Settings → Appearance, opt-in): with it on, a
 *  FOREGROUND session is kept only on the device that started it
 *  (meta.client_id, stamped on create). Background engine sessions are always
 *  kept — no user-facing list shows them, and their owning panels (reviews,
 *  insights, assists…) must still find them. The ONE predicate every path that
 *  admits a session into the store goes through (initial load, the
 *  all-workspaces load, and `session_created` events), so a session started on
 *  another device can't slip in live and vanish again on the next refresh. */
export function visibleOnThisDevice(s: Session): boolean {
  if (!ui.sessionIsolation || !isForeground(s)) return true;
  return (s.meta as { client_id?: string } | null)?.client_id === clientId();
}

/** One bulk action's failures, named for its error toast: the first session
 *  and its cause plus "and N more", or — when every failure has the same cause
 *  (the daemon is down, a shared 403) — that cause once. */
export function bulkFailureText(failures: { title: string; cause: string }[]): string {
  const [first] = failures;
  if (!first) return '';
  if (failures.length === 1) return `${first.title}: ${first.cause}`;
  if (failures.every((f) => f.cause === first.cause)) return `${plural(failures.length, 'session')}: ${first.cause}`;
  return `${first.title}: ${first.cause.replace(/\.$/, '')} — and ${failures.length - 1} more.`;
}

/** Sentinel tab/pane id for the docked DB Explorer (not a real session). Lets
 *  the DB Explorer live as a pane in the Agents split, beside an agent. */
export const DB_PANE_ID = '__db_explorer__';

/** What a close gesture resolved to. 'delete-deferred' = the remembered
 *  "Always delete": archive now, delete after the Undo toast expires. */
type CloseAction = 'close' | 'archive' | 'delete' | 'delete-deferred';
/** Undo window for a remembered "Always delete" close. */
const DELETE_UNDO_MS = 8000;

export type SplitAxis = Axis;

class SupersededSession extends Error {}

class WorkspaceStore {
  workspaces: WorkspaceWithRole[] = $state.raw([]);
  workspaceById: Map<Id, WorkspaceWithRole> = $derived(new Map(this.workspaces.map((w) => [w.id, w] as const)));
  currentId: Id | null = $state(null);
  /** The hidden scratch workspace (`GET /workspaces/scratch`) — null on a
   *  daemon without it. Its `root_path` is the daemon `$HOME`, the default cwd
   *  of a workspace-less session. */
  scratch: Workspace | null = $state(null);
  /** Sessions of the current workspace PLUS the scratch workspace's (always
   *  loaded, so workspace-less sessions work with zero workspaces). */
  sessions: Session[] = $state.raw([]);
  /** `sessions` by id — every per-row / per-pane lookup goes through
   *  {@link getSession} instead of an O(n) `.find`. Rows are immutable
   *  (`$state.raw`; every update replaces the array), so no deep proxies. */
  sessionById: Map<Id, Session> = $derived(new Map(this.sessions.map((s) => [s.id, s] as const)));
  getSession(id: Id | null | undefined): Session | null { return id ? (this.sessionById.get(id) ?? null) : null; }
  /** The loaded row for `id` across current, scratch, and other workspaces. */
  getAnySession(id: Id | null | undefined): Session | null {
    if (!id) return null;
    const own = this.sessionById.size === this.sessions.length ? this.sessionById.get(id) : this.sessions.find((s) => s.id === id);
    return own ?? (this.otherWsSessionById.size === this.otherWsSessions.length ? this.otherWsSessionById.get(id) : this.otherWsSessions.find((s) => s.id === id)) ?? null;
  }
  /** Every sidebar list in ONE pass over `sessions` (see `bucketSessions`). */
  private buckets = $derived(bucketSessions(this.sessions, this.sessionById));
  /** Background sources a mounted panel asked to have loaded with the main
   *  list — {@link includeSources}. */
  private extraSources = new Map<string, number>();
  sessionsLoading = $state(false);
  sessionsError = $state<string | null>(null);
  /** The first workspace-list load has picked the selection (or failed).
   *  Workspace-scoped boot loads (Home's Today) wait for it instead of
   *  loading once unscoped and again when the saved workspace resolves. */
  listSettled = $state(false);
  private selectionGeneration = 0;
  private loadGeneration = 0;
  private removedWorkspaces = new Set<Id>();
  private loadedToken: string | null | undefined;
  private sessionsGeneration = 0;
  private sessionsInFlight: Promise<void> | null = null;
  /** `${selectionGeneration}:${currentId}` of the in-flight load, and the one
   *  trailing refresh queued behind it (single-flight, F7). */
  private sessionsInFlightKey = '';
  private sessionsTrailing: Promise<void> | null = null;
  /** In-flight fetch-by-id per session id ({@link ensureSession}). */
  private ensuring = new Map<Id, { promise: Promise<Session | null>; updates: SessionUpdates; selection: number }>();
  private archiveUpdates: SessionUpdates | null = null;
  /** The saved workspace's shown-list requests, started WITH `/workspaces`
   *  on boot (perf G3) and taken once by the first {@link loadSessions} whose
   *  workspace + query + token match; dropped when the saved id isn't the one
   *  selected. Keyed `${token}|${wsId}|${query}`. */
  private bootSessions: BootSessions | null = null;
  private ownUpdates: SessionUpdates | null = null;
  private otherUpdates: SessionUpdates | null = null;
  /** `session_status` row stamps queued for the next frame (perf R6): a burst
   *  of N events is ONE `sessions` write, not N id-map + bucket rebuilds.
   *  `statusMap` is still written per event (dots / badges stay live). */
  private pendingStatus = new Map<Id, StatusPatch>();
  private statusFlushRaf: number | null = null;
  private statusFlushTimer: ReturnType<typeof setTimeout> | null = null;

  /** In-flight workflow runs of the current workspace. Owned by the
   *  `workflowRuns` store; this delegate keeps existing callers working. */
  get activeWorkflowRuns(): ActiveWorkflowRun[] {
    return workflowRuns.list;
  }

  /** view mode for Agent Mode: tabbed (one at a time / split) or tiled (grid). */
  viewMode: 'tabs' | 'tiled' = $state(
    lsGet(winKey('otto_view_mode')) === 'tiled' ? 'tiled' : 'tabs',
  );

  /** In tiled view, a session id to show maximized (zoomed) on its own. */
  maximizedId: Id | null = $state(null);

  /** Open tabs in tab-bar order as typed refs (a PTY session, or a structured thread shown as a chat
   *  pane); `openTabs` are their ids, `threadPanes` the threads'. Persisted by {@link persistTabs}.
   *  Cached by `tabRefs` identity so repeated TabBar / Splits reads pay zero allocations. */
  private tabRefs: PaneRef[] = $state.raw([]);
  private _tabRefsCached: PaneRef[] | null = null;
  private _openTabsCached: Id[] = [];
  private _openTabsSetCached: ReadonlySet<Id> = new Set();
  private _threadPanesCached: Id[] = [];
  private _threadPanesSetCached: ReadonlySet<Id> = new Set();
  private syncTabCaches(): void {
    const refs = this.tabRefs;
    if (refs === this._tabRefsCached) return;
    const ids: Id[] = new Array(refs.length);
    const openSet = new Set<Id>();
    const threads: Id[] = [];
    const threadSet = new Set<Id>();
    for (let i = 0; i < refs.length; i++) {
      const r = refs[i];
      ids[i] = r.id;
      openSet.add(r.id);
      if (r.kind === 'thread') {
        threads.push(r.id);
        threadSet.add(r.id);
      }
    }
    this._tabRefsCached = refs;
    this._openTabsCached = ids;
    this._openTabsSetCached = openSet;
    this._threadPanesCached = threads;
    this._threadPanesSetCached = threadSet;
  }
  get openTabs(): Id[] { this.syncTabCaches(); return this._openTabsCached; }
  get openTabsSet(): ReadonlySet<Id> { this.syncTabCaches(); return this._openTabsSetCached; }
  get threadPanes(): Id[] { this.syncTabCaches(); return this._threadPanesCached; }
  get threadPanesSet(): ReadonlySet<Id> { this.syncTabCaches(); return this._threadPanesSetCached; }
  /** Split panes — projections of the layout tree (leaf order; duplicates legal).
   *  Mutate via `layout` or the methods below. */
  get panes(): Id[] {
    return layout.panes;
  }
  get focusedPane(): number {
    return layout.focusedIndex;
  }
  set focusedPane(i: number) {
    layout.focusIndex(i);
  }
  get splitAxis(): SplitAxis {
    return layout.axis;
  }

  /** global session-status map (fed by loads + events WS) */
  statusMap: Record<Id, SessionStatus> = $state({});

  private attention = new SessionAttention(
    () => lsGet(LS_ATTENTION), value => lsSet(LS_ATTENTION, value), flags => (this.needsYou = flags),
  );
  needsYou: Record<Id, boolean> = $state(this.attention.flags);
  /** The app window is visible and focused (App.svelte keeps it current):
   *  only then does an on-screen session count as "seen". */
  operatorPresent = $state(true);
  activeThreadId: Id | null = $state(null);

  /** Sidebar filter toggle: show only sessions that need attention. */
  needsYouFilter = $state(false);

  /** Unread-activity flags: a background (non-active) tab's session finished a
   *  stretch of work (working → idle) or raised "needs you" while the user was
   *  looking elsewhere. Cleared when the tab is activated. Purely client-side —
   *  derived from status transitions the events WS already delivers. */
  unread: Record<Id, boolean> = $state({});

  /** Recently closed tab ids, newest last — the ⌘⇧T "reopen closed tab" stack.
   *  Close is non-destructive (the session lives on), so reopening is just
   *  re-adding the tab. Capped; ids whose session vanished are skipped. */
  recentlyClosed: Id[] = $state.raw([]);
  private closedThreads = new Set<Id>(); // those that were chat panes (no /sessions row: reopened as a thread)

  current: WorkspaceWithRole | null = $derived(this.currentId ? (this.workspaceById.get(this.currentId) ?? null) : null);

  /** The caller's role in the current workspace. With NO workspace at all the
   *  only sessions are the scratch ones, where every user is an implicit
   *  Editor — so `editor`, not the `viewer` default, or a fresh account could
   *  not drive the workspace-less session it just started. Per-session gates
   *  use {@link canEditSession}. */
  myRole: 'viewer' | 'editor' | 'admin' = $derived(
    this.current?.my_role ?? (this.currentId === null ? 'editor' : 'viewer'),
  );

  /** Whether the caller may act on session `s` (rename / archive / delete):
   *  Editor+ in `s`'s own workspace (falling back to `myRole`), always true for scratch. */
  canEditSession(s: Session): boolean {
    if (s.workspace_id === SCRATCH_WORKSPACE_ID) return true;
    const w = this.workspaceById.size === this.workspaces.length ? this.workspaceById.get(s.workspace_id) : this.workspaces.find((x) => x.id === s.workspace_id);
    return (w ? w.my_role : this.myRole) !== 'viewer';
  }

  activeSessionId: Id | null = $derived(this.panes[this.focusedPane] ?? null);

  activeSession: Session | null = $derived(this.getSession(this.activeSessionId));

  /** Active (non-archived) sessions. */
  activeSessions: Session[] = $derived(this.buckets.active);

  /** Sessions the tiled grid shows: all active EXCEPT background-spawned ones
   *  (Slack/Telegram channels + PR-review agents) the user hasn't explicitly
   *  opened — those stay out of the way so they never interrupt current work.
   *  Review agents are opened on demand from the Review panel's "Open" button. */
  mainSessions: Session[] = $derived(
    // Background-spawned sessions (workflow steps, review agents, vault docs
    // writers, PR drafts, …) live in their own panels and stay out of the tiled
    // grid unless the user explicitly opened them as a tab. Workspace-less
    // (scratch) sessions are loaded in EVERY workspace for the sidebar's "No
    // workspace" group — the same rule keeps them out of this workspace's grid
    // (they are not its sessions, exactly as {@link agentSessions} has it)
    // unless the user opened one. With no workspace selected they are all there
    // is, so the grid is theirs.
    this.mainOf(this.buckets.active, this.openTabsSet),
  );

  private mainOf(active: Session[], open: ReadonlySet<Id>): Session[] {
    return active.filter(
      (s) => (!inThreadsScope(s, this.sessionById) && isForeground(s) && !hiddenFromAgents(s) && (this.currentId === null || s.workspace_id !== SCRATCH_WORKSPACE_ID)) || open.has(s.id),
    );
  }

  /** Active agent sessions (claude/codex/shell) of the current workspace —
   *  sidebar "Agents" group. Scratch sessions have their own group
   *  ({@link scratchSessions}). */
  agentSessions: Session[] = $derived(this.buckets.agent);

  /** Foreground agent sessions of the hidden scratch workspace — the sidebar
   *  "No workspace" group. Present in every workspace and with none. */
  scratchSessions: Session[] = $derived(this.buckets.scratch);

  // ── All-workspaces sidebar view ────────────────────────────────────────────

  /** Sidebar toggle: also list sessions from every other workspace.
   *  Persisted app-wide; default ON. */
  allWorkspaces = $state(lsGet(LS_ALL_WS) !== '0');
  multiWorkspaceScope = $derived(this.allWorkspaces && this.workspaces.length > 1);

  setAllWorkspaces(on: boolean): void {
    this.allWorkspaces = on;
    lsSet(LS_ALL_WS, on ? '1' : '0');
    if (on) void this.refreshOtherSessions();
  }

  /** Foreground sessions from other workspaces visible to this identity. */
  otherWsSessions: Session[] = $state.raw([]);
  otherWsSessionById: Map<Id, Session> = $derived(new Map(this.otherWsSessions.map((s) => [s.id, s] as const)));
  otherWsLoaded = $state(false); // refreshOtherSessions answered once (either way) for this identity
  otherWsStale = $state(false);
  private otherWsLoadedAt = 0;
  otherWsFresh(ttlMs = 15_000): boolean { return this.otherWsLoaded && Date.now() - this.otherWsLoadedAt < ttlMs; }
  /** Open views needing them whatever the toggle says (Threads: same threads on desktop and phone). */
  otherWsWanted = 0;

  /** Foreground Agents rows from other workspaces. The inbox orders these
   *  together with the current workspace, scratch and runtime threads. */
  otherAgentSessions: Session[] = $derived.by(() => {
    const otherIds = new Set(this.workspaces.filter((w) => w.id !== this.currentId).map((w) => w.id));
    const pool =
      this.otherWsSessionById.size === this.otherWsSessions.length
        ? this.otherWsSessionById
        : new Map(this.otherWsSessions.map((s) => [s.id, s] as const));
    return this.otherWsSessions.filter(
      (s) => otherIds.has(s.workspace_id) && s.kind === 'agent' && isForeground(s) && !hiddenFromAgents(s) && !inThreadsScope(s, pool),
    );
  });

  private recordListUpdate(id: Id, change: SessionChange): void {
    for (const updates of [this.ownUpdates, this.otherUpdates, this.bootSessions?.updates, this.archiveUpdates, this.ensuring.get(id)?.updates, ...this.lifecycleUpdates]) {
      if (updates) recordSessionChange(updates, id, change);
    }
  }

  /** Merge each in-flight event exactly once into the fetched rows. A
   *  pre-request queued stamp, in contrast, must not undo the snapshot. */
  private adoptSnapshot(rows: Session[], updates: SessionUpdates, admit: (s: Session) => boolean, unknown?: Set<Id>): Session[] {
    const next = replaySessionChanges(rows, updates, s => !s.archived && admit(s) && visibleOnThisDevice(s));
    for (const s of next) {
      if (unknown?.has(s.id)) continue; // kept only because the by-id fetch failed
      this.pendingStatus.delete(s.id);
      this.statusMap[s.id] = s.status;
      if (!updates.has(s.id) && !s.prompt_waiting && s.status !== 'idle') this.attention.resolve(s.id);
      else if (s.prompt_waiting !== undefined) this.attention.setPrompt(s.id, s.prompt_waiting);
    }
    return next;
  }

  /** Load sessions of every non-current workspace (Agents and Threads)
   *  in one call (`GET /sessions`, live rows only, owner-scoped per workspace).
   *  A failure keeps the previous rows. */
  async refreshOtherSessions(): Promise<void> {
    if (!this.allWorkspaces && !this.otherWsWanted) return;
    const token = getToken();
    const selection = this.selectionGeneration;
    this.otherUpdates = null;
    if (!this.workspaces.some(w => w.id !== this.currentId)) { this.otherWsSessions = []; this.otherWsLoaded = true; this.otherWsStale = false; this.otherWsLoadedAt = Date.now(); return; }
    // Only rows the grouped view can show (foreground agents): background
    // engine sessions of every workspace used to ride along. A failure keeps the old groups.
    const updates: SessionUpdates = new Map();
    this.otherUpdates = updates;
    const rows = await api.get<Session[]>('/sessions?archived=false&foreground=true').catch(() => null);
    if (updates !== this.otherUpdates) return;
    this.otherUpdates = null;
    if (token === getToken() && selection === this.selectionGeneration && (this.allWorkspaces || this.otherWsWanted)) {
      this.otherWsLoaded = true;
      this.otherWsStale = !rows;
      this.otherWsLoadedAt = rows ? Date.now() : 0;
    }
    if (!rows) return;
    if (token !== getToken() || selection !== this.selectionGeneration || (!this.allWorkspaces && !this.otherWsWanted)) return;
    const others = new Set(this.workspaces.filter(w => w.id !== this.currentId).map(w => w.id));
    const flat = rows.filter((s) => others.has(s.workspace_id) && !s.archived && visibleOnThisDevice(s));
    this.otherWsSessions = this.adoptSnapshot(flat, updates, s => others.has(s.workspace_id) && s.kind === 'agent' && isForeground(s));
    // Prune statusMap entries for sessions no longer present anywhere (left
    // workspaces, reaped sessions) so the map doesn't grow without bound.
    this.pruneStatusMap();
  }

  /** Drop `statusMap` entries for sessions no loaded list holds (left
   *  workspaces, reaped / exited background sessions) — after every list
   *  load, so the map doesn't grow with every id an event ever named (R2).
   *  Live (`working`/`running`) entries stay: a panel watching a background
   *  session it fetched itself reads its dot from here. */
  private pruneStatusMap(): void {
    const known = new Set<Id>();
    for (const s of this.sessions) known.add(s.id);
    for (const s of this.otherWsSessions) known.add(s.id);
    for (const s of this.archivedSessions) known.add(s.id);
    for (const id of this.ensuring.keys()) known.add(id);
    for (const id of staleStatusIds(this.statusMap, known)) delete this.statusMap[id];
  }

  /** Open a session or thread in another workspace: switch first, then focus. */
  async openInWorkspace(wsId: Id, sessionId: Id, kind?: 'thread'): Promise<void> {
    if (wsId !== this.currentId && !(await this.select(wsId))) return;
    if (this.currentId !== wsId) return;
    if (kind === 'thread') this.openSession(sessionId, 'thread');
    this.navigateToSession(sessionId);
  }

  /** Agent sessions opened from a Telegram chat — sidebar "Telegram" group.
   *  Newest first (RFC3339 last_active_at sorts chronologically) so the
   *  sidebar's "most recent N" cap keeps the freshest tickets visible. */
  telegramSessions: Session[] = $derived(this.buckets.telegram);
  slackSessions: Session[] = $derived(this.buckets.slack);
  plainAgentSessions: Session[] = $derived(this.buckets.plainAgent);
  archivedSessions: Session[] = $state.raw([]);
  archivedAgentSessions: Session[] = $derived(this.archivedSessions.filter((s) => !isThreadSurfaceSession(s) && !hiddenFromAgents(s)));
  archivedLoaded = $state(false);
  archivedPages = $state(0);
  archivedError = $state<string | null>(null);
  archivedLoading = $state(false);
  archivedHasMore = $state(false);
  hasArchived = $state(false);
  private archivedKnown = false;
  private archivedCursor: Record<Id, string | null> = {};
  private archivedGeneration = 0;

  // "Working" count for the Agents badge, over the inbox's terminal scope.
  workingCount: number = $derived(
    visibleWorkingCount([this.buckets.plainAgent, this.buckets.scratch, this.multiWorkspaceScope ? this.otherAgentSessions : []], this.statusMap, this.needsYou),
  );
  needsYouCount: number = $derived(visibleNeedsYouCount([this.buckets.plainAgent, this.buckets.scratch, this.multiWorkspaceScope ? this.otherAgentSessions : []], this.needsYou));
  threadsWorkingCount: number = $derived(this.buckets.threads.filter((s) => this.statusMap[s.id] === 'working').length);
  threadsNeedsYouCount: number = $derived(this.buckets.threads.filter((s) => this.needsYou[s.id] === true).length + runtimeFlagged(this.needsYou));
  workingReveal: { savedNeedsYouFilter: boolean; savedQuery: string; returnRoute: string | null } | null = $state.raw(null);
  private agentsFilterBridge: { getQuery: () => string; setQuery: (q: string) => void } | null = null;
  get workingSessions(): Session[] {
    const out: Session[] = [], seen = new Set<Id>();
    for (const rows of [this.buckets.plainAgent, this.buckets.scratch, this.multiWorkspaceScope ? this.otherAgentSessions : []])
      for (const s of rows) if (!seen.has(s.id)) { seen.add(s.id); if ((this.statusMap[s.id] ?? s.status) === 'working' && this.needsYou[s.id] !== true) out.push(s); }
    return out;
  }
  get workingSessionIds(): ReadonlySet<Id> { return new Set(this.workingSessions.map((s) => s.id)); }
  registerAgentsFilterBridge(b: { getQuery: () => string; setQuery: (q: string) => void }): void { this.agentsFilterBridge = b; }
  openWorkingSessions(opts: { returnRoute?: string | null; focusFirst?: boolean } = {}): boolean {
    const working = this.workingSessions;
    if (!working.length) return false;
    const onAgents = router.module === '' || router.module === 'agents';
    const returnRoute = opts.returnRoute !== undefined ? opts.returnRoute : (!onAgents ? (router.parts.join('/') || 'home') : null);
    this.workingReveal ??= { savedNeedsYouFilter: this.needsYouFilter, savedQuery: this.agentsFilterBridge?.getQuery() ?? '', returnRoute };
    this.needsYouFilter = false;
    this.agentsFilterBridge?.setQuery('');
    const target = !onAgents || opts.focusFirst ? (working.find((s) => s.id === this.activeSessionId) ?? working[0]) : null;
    if (target) target.workspace_id !== this.currentId && target.workspace_id !== SCRATCH_WORKSPACE_ID ? void this.openInWorkspace(target.workspace_id, target.id) : this.navigateToSession(target.id);
    else if (!onAgents) router.go('agents');
    return true;
  }
  restoreWorkingReveal(opts: { navigateBack?: boolean } = {}): boolean {
    const snap = this.workingReveal;
    if (!snap) return false;
    this.workingReveal = null;
    this.needsYouFilter = snap.savedNeedsYouFilter;
    this.agentsFilterBridge?.setQuery(snap.savedQuery);
    if (opts.navigateBack && snap.returnRoute) router.go(snap.returnRoute);
    return true;
  }
  dismissWorkingReveal(): void { this.workingReveal = null; }
  get foregroundActive(): Session[] { return this.buckets.foregroundActive; }
  private watching(id: Id): boolean {
    if (!this.operatorPresent) return false;
    return router.module === 'threads' ? id === this.activeThreadId || router.parts[1] === id : id === this.activeSessionId && (router.module === '' || router.module === 'agents');
  }

  markNeedsYou(id: Id, opts: { noticeAt?: number; restore?: boolean } = {}): void {
    const was = this.needsYou[id] === true;
    if (!opts.restore) this.recordListUpdate(id, {}); // a live hook can precede the idle tick
    this.attention.mark(id, this.watching(id), opts);
    if (!was && this.needsYou[id] && id !== this.activeSessionId) this.unread = { ...this.unread, [id]: true };
  }

  reloadAttention(): void { this.attention.reload(); }
  clearNeedsYou(id: Id, noticeAt?: number): void { this.attention.acknowledge(id, noticeAt); }
  restoredFlagIds(): Id[] { return [...this.attention.restored]; }
  settleRestoredFlag(id: Id, status: string): void {
    if (this.attention.restored.delete(id) && status !== 'idle') this.clearNeedsYou(id);
  }

  private forgetAttention(id: Id): void {
    this.pendingStatus.delete(id);
    this.attention.forget(id);
  }

  /** Reload the current workspace's in-flight workflow runs (delegates to
   *  the `workflowRuns` store). */
  refreshActiveWorkflowRuns(): Promise<void> {
    return workflowRuns.refresh(this.currentId);
  }

  /** Apply a `workflow_run_updated` WS event to the "Running" list (delegates
   *  to the `workflowRuns` store). */
  applyWorkflowRunEvent(ev: WorkflowRunEvent): void {
    workflowRuns.apply(ev, this.currentId);
  }

  async load(): Promise<void> {
    const generation = ++this.loadGeneration;
    const token = getToken();
    if (this.loadedToken !== token) {
      this.loadedToken = token;
      this.attention.resetLive();
      this.pendingStatus.clear();
      this.pendingDeletes.clear();
      this.pendingEdits.clear();
      this.statusMap = {};
      this.workingReveal = null;
      ++this.selectionGeneration;
      this.removedWorkspaces.clear();
      this.tabsHydrated = true; // discard pending gestures on an identity change
      this.listSettled = false;
      this.workspaces = [];
      this.currentId = null;
      this.scratch = null;
      this.sessions = [];
      this.otherWsSessions = [];
      this.otherWsLoaded = false; this.otherWsStale = false;
      this.otherWsLoadedAt = 0;
      workflowRuns.clear();
      this.resetArchived();
    }
    const previous = this.workspaces;
    const selection = this.selectionGeneration;
    // `fresh`: this is still the newest load for this identity — its LIST is
    // valid. `current`: nobody selected a workspace meanwhile either (the side
    // pane's guest follows the host's workspace before its own list lands) —
    // only then may it pick the default selection. A selection made meanwhile
    // must not leave the list empty and `listSettled` false forever.
    const fresh = () => generation === this.loadGeneration && token === getToken();
    const current = () => fresh() && selection === this.selectionGeneration;
    const saved = lsGet(winKey(LS_CURRENT));
    const prefetched = (globalThis as { __ottoTakeWsBoot?: (tok: string | null) => WorkspaceBootPrefetch | null }).__ottoTakeWsBoot?.(token) ?? null;
    const scratchReq = prefetched?.scratch ?? api.get<Workspace>(`/workspaces/${SCRATCH_WORKSPACE_ID}`).catch(() => null);
    const bootQ = shownListQuery(this.extraSources.keys());
    const boot = saved && saved !== SCRATCH_WORKSPACE_ID
      ? (prefetched?.saved === saved && prefetched.sessionQuery === bootQ && prefetched.ownSessions && prefetched.scratchSessions
          ? { key: `${token}|${saved}|${bootQ}`, own: prefetched.ownSessions, scratch: prefetched.scratchSessions, updates: new Map() }
          : this.startBootSessions(token, saved))
      : null;
    this.bootSessions = boot;
    const dropBoot = () => { if (this.bootSessions === boot) this.bootSessions = null; };
    let workspaces: WorkspaceWithRole[];
    try {
      workspaces = await (prefetched?.workspaces ?? api.get<WorkspaceWithRole[]>('/workspaces'));
    } catch (e) {
      dropBoot();
      if (fresh()) this.listSettled = true;
      throw e;
    }
    if (!fresh()) return;
    // The list may predate a local create, restore or archive.
    if (previous !== this.workspaces) workspaces = mergeWorkspaceDiscovery(previous, this.workspaces, workspaces);
    this.workspaces = workspaces;
    // Hydrate best-effort scratch metadata async under the generation fence.
    void scratchReq.then((scratch) => { if (fresh()) this.scratch = scratch; });
    if (!current()) {
      // Someone already chose the workspace (a reload on `#/agents/<id>`) — keep it; its select() saw no list: load the other workspaces now.
      dropBoot();
      this.listSettled = true;
      return void this.refreshOtherSessions();
    }
    const target = workspaces.find((w) => w.id === saved) ?? workspaces[0] ?? null;
    if (target?.id !== saved) dropBoot();
    // select()/selectNone() set currentId before their first await, so the
    // flag flips with the selection already in place.
    const selecting = target ? this.select(target.id) : this.selectNone();
    this.listSettled = true;
    try {
      await selecting;
    } finally {
      // One-shot: a later refresh always asks the daemon again.
      dropBoot();
    }
  }

  /** Start the shown-list requests {@link loadSessions} would make for `wsId`
   *  (its own rows + the scratch workspace's). A rejection is held for the
   *  consumer, never reported as unhandled when the requests go unused. */
  private startBootSessions(token: string | null, wsId: Id): BootSessions {
    const q = shownListQuery(this.extraSources.keys());
    const own = api.get<Session[]>(`/workspaces/${wsId}/sessions${q}`);
    own.catch(() => {});
    const scratch = api.get<Session[]>(`/workspaces/${SCRATCH_WORKSPACE_ID}/sessions${q}`).catch(() => [] as Session[]);
    return { key: `${token}|${wsId}|${q}`, own, scratch, updates: new Map() };
  }

  private workspaceSelectionRequest = 0;

  /** Ask before changing the API/persistence context. A newer selection (even
   * selecting the current workspace again) or auth reset cancels an older
   * pending decision. The no-guard path stays synchronous for boot/retry. */
  private maySelectWorkspace(id: Id | null): boolean | Promise<boolean> {
    const request = ++this.workspaceSelectionRequest;
    const generation = this.selectionGeneration;
    if (this.currentId === id || this.currentId === null) return true;
    const decision = router.mayChangeWorkspace();
    if (typeof decision === 'boolean') return decision;
    return decision.then((ok) => ok && request === this.workspaceSelectionRequest && generation === this.selectionGeneration);
  }

  async select(id: Id): Promise<boolean> {
    const listed = this.workspaces.some(w => w.id === id);
    if (!listed && this.removedWorkspaces.has(id)) return false;
    const decision = this.maySelectWorkspace(id);
    if (decision !== true && !(await decision)) return false;
    if (listed && !this.workspaces.some(w => w.id === id)) return false;
    return this.selectApproved(id);
  }

  /** Selection after leave approval; also used by an approved archive so its
   * fallback does not ask to leave an already archived workspace again. */
  private async selectApproved(id: Id): Promise<boolean> {
    if (this.currentId === id && this.sessions.length > 0 && !this.sessionsError && this.layoutReady) return true;
    if (this.currentId !== id) {
      if (this.sessions.length > 0 || this.otherWsSessions.length > 0) {
        const others = this.workspaces.length > 0 ? new Set(this.workspaces.filter((w) => w.id !== id).map((w) => w.id)) : null;
        ({ sessions: this.sessions, otherWsSessions: this.otherWsSessions } = partitionSessionsForWorkspace(this.sessions, this.otherWsSessions, id, others, visibleOnThisDevice));
      } else { this.otherWsLoaded = false; this.otherWsStale = false; }
      this.otherWsLoadedAt = 0;
      workflowRuns.clear(id); // clear old workspace's runs immediately; late refreshes drop against `id`
    }
    const generation = ++this.selectionGeneration;
    this.currentId = id;
    this.resetArchived();
    lsSet(winKey(LS_CURRENT), id);
    // Bind before awaiting. The route may open a tab while loading.
    this.bindTabsKey(id);
    void this.refreshActiveWorkflowRuns(); void this.refreshOtherSessions();
    // Restore the new layout only after loading its rows.
    await this.refreshSessions({ reconcile: false });
    await this.waitForSessions(generation);
    if (generation !== this.selectionGeneration || this.currentId !== id) return false;
    if (this.sessionsError) return true; // Context changed; list failure remains retryable.
    this.restoreLayout(id);
    return true;
  }

  /** Retry discovery and complete the layout restoration interrupted by failure. */
  async retrySessions(): Promise<void> {
    if (!this.layoutReady) {
      if (this.currentId) await this.select(this.currentId);
      else await this.selectNone();
    } else await this.refreshSessions();
  }

  /** Zero-workspace mode (a fresh account, or the last workspace archived):
   *  no current workspace, only scratch sessions, layout keyed on
   *  `SCRATCH_WORKSPACE_ID` so tabs/panes still survive reloads. */
  private async selectNone(): Promise<boolean> {
    const decision = this.maySelectWorkspace(null);
    if (decision !== true && !(await decision)) return false;
    return this.selectNoneApproved();
  }

  private async selectNoneApproved(): Promise<boolean> {
    const generation = ++this.selectionGeneration;
    this.currentId = null;
    this.resetArchived();
    workflowRuns.clear();
    this.otherWsSessions = [];
    this.sessions = this.sessions.filter(s => s.workspace_id === SCRATCH_WORKSPACE_ID);
    lsRemove(winKey(LS_CURRENT));
    this.bindTabsKey(SCRATCH_WORKSPACE_ID);
    await this.refreshSessions({ reconcile: false });
    await this.waitForSessions(generation);
    if (generation !== this.selectionGeneration || this.currentId !== null) return false;
    if (this.sessionsError) return true;
    this.restoreLayout(SCRATCH_WORKSPACE_ID);
    return true;
  }

  /** Pause persistence until restoreLayout reads the new key and replays
   *  opens, splits and closes that landed during the list request. */
  private bindTabsKey(key: string): void {
    // A retry for the same unhydrated key must keep pending gestures and focus.
    if (this.tabsKey === key && !this.tabsHydrated) return;
    if (this.tabsKey !== key || !this.currentId) {
      this.tabRefs = [];
      this.maximizedId = null;
      if (layout.panes.length) layout.reset();
    }
    this.tabsKey = key;
    this.tabsHydrated = false;
    this.layoutReady = false;
    this.pendingTabs = [];
    this.pendingClosed.clear();
    this.pendingSplits.clear();
    layout.bindKey(key);
  }

  /** Restore the open tabs + split layout persisted under `key` (a workspace
   *  id, or `SCRATCH_WORKSPACE_ID` with no workspace selected). Runs after
   *  {@link refreshSessions} so only ids that still exist survive. */
  private restoreLayout(key: string): void {
    this.tabsKey = key;
    const refs = parseTabRefs(lsGet(winKey(LS_TABS + key)));
    // Keep live sessions, threads and the DB-Explorer pane sentinel (it has no session row).
    const valid = refs.filter((t) => !this.pendingClosed.has(t.id) && (this.tabbable(t) || this.unknownPins.has(t.id)));
    // Tabs opened while this key was still un-hydrated (see {@link bindTabsKey})
    // are appended — the route→store effect's session must survive the restore.
    const pendingAll = this.pendingTabs.filter((t) => !valid.some((v) => v.id === t.id));
    const pending = pendingAll.filter((t) => this.tabbable(t));
    // A route-opened session the shown list doesn't carry (a background
    // agent's `#/agents/<id>`): fetch it by id, then open it.
    for (const t of pendingAll) if (!pending.includes(t)) this.openWhenLoaded(t.id);
    this.pendingTabs = [];
    this.tabsHydrated = true;
    this.tabRefs = [...valid, ...pending];
    if (pending.length || this.pendingClosed.size) this.persistTabs();
    this.pendingClosed.clear();
    // Restore the split layout persisted alongside the tabs (v2 tree, or a v1
    // {panes, axis} payload migrated through the old window fractions).
    const open = new Set(this.openTabs);
    layout.restore(key, (ref) => open.has(ref.id), this.tabRefs[0] ?? null);
    for (const { ref, focus } of this.pendingSplits.values()) {
      if (open.has(ref.id) && (focus || layout.panes.length < MAX_PANES)) layout.addBeside(ref, { focus });
    }
    this.pendingSplits.clear();
    this.layoutReady = true;
  }

  /** A tab may show `t`: the DB pane, a thread, or a loaded session that isn't archived (keepPane; a
   *  by-id fetch returns archived rows too; archiving closes the tab). */
  private tabbable(t: PaneRef): boolean {
    return t.id === DB_PANE_ID || keepPane(t, (id) => this.sessionById.get(id)?.archived);
  }

  /** Whether a session with this workspace id belongs in `sessions`: the
   *  current workspace's, plus the scratch workspace's (always loaded). */
  private belongsHere(wsId: Id): boolean {
    return wsId === this.currentId || wsId === SCRATCH_WORKSPACE_ID;
  }

  /** Reload `sessions` for the current workspace (+ scratch). `reconcile`
   *  (default on) prunes phantom tabs afterwards; a workspace switch turns it
   *  off because {@link restoreLayout} replaces the layout wholesale. */
  refreshSessions(opts: { reconcile?: boolean } = {}): Promise<void> {
    // Single-flight (F7): a refresh while one is already loading for the SAME
    // selection queues at most ONE trailing load (it starts after the current
    // one settles, so it sees every change) instead of another request each.
    const key = `${this.selectionGeneration}:${this.currentId}`;
    if (this.sessionsInFlight && this.sessionsInFlightKey === key) {
      this.sessionsTrailing ??= this.sessionsInFlight
        .catch(() => {})
        .then(() => {
          if (this.sessionsInFlightKey !== key) return;
          this.sessionsTrailing = null;
          return this.refreshSessions(opts);
        });
      return this.sessionsTrailing;
    }
    this.sessionsTrailing = null;
    this.sessionsInFlightKey = key;
    const run: Promise<void> = this.loadSessions(opts).finally(() => {
      if (this.sessionsInFlight === run) this.sessionsInFlight = null;
    });
    this.sessionsInFlight = run;
    return run;
  }

  /** Ask for a background source to be loaded with the main list while a
   *  panel that lists those sessions is mounted. Returns the release function. */
  includeSources(...sources: string[]): () => void {
    // Ref-counted: two mounted panels asking for the same source share it.
    const fresh = sources.filter((src) => !this.extraSources.has(src));
    for (const src of sources) this.extraSources.set(src, (this.extraSources.get(src) ?? 0) + 1);
    if (fresh.length > 0 && (this.layoutReady || this.sessionsLoading)) void this.refreshSessions().catch(() => {});
    let released = false;
    return () => {
      if (released) return;
      released = true;
      for (const src of sources) {
        if (src === 'thread_flow') continue;
        const n = (this.extraSources.get(src) ?? 1) - 1;
        if (n <= 0) this.extraSources.delete(src); else this.extraSources.set(src, n);
      }
    };
  }

  /** Fetch ONE session by id into `sessions` (when it belongs to the current
   *  workspace or scratch) — for an id the shown list doesn't carry: a
   *  background agent opened from its panel, a notification, a handover
   *  source. Deduped per id; null when missing / not visible. */
  ensureSession(id: Id): Promise<Session | null> {
    return this.readSession(id).catch(() => null);
  }

  private readSession(id: Id): Promise<Session | null> {
    const have = this.sessionById.get(id);
    if (have) return Promise.resolve(have);
    const inflight = this.ensuring.get(id);
    const selection = this.selectionGeneration;
    if (inflight?.selection === selection) return inflight.promise;
    const updates: SessionUpdates = new Map();
    const p = api
      .get<Session[]>(`/sessions?ids=${encodeURIComponent(id)}`)
      .then((rows) => {
        if (selection !== this.selectionGeneration) return null;
        const s = replaySessionChanges(rows, updates, () => true).find((r) => r.id === id) ?? null;
        if (!s) return null;
        if (this.belongsHere(s.workspace_id) && visibleOnThisDevice(s) && !this.sessionById.has(id)) {
          // The ongoing list took its pinned ids before this panel opened.
          if (!s.archived && !isShownKind(s)) this.recordListUpdate(id, s);
          this.sessions = [...this.sessions, s];
          if (!(s.id in this.statusMap)) this.statusMap[s.id] = s.status;
        }
        return s;
      })
      .finally(() => { if (this.ensuring.get(id)?.updates === updates) this.ensuring.delete(id); });
    this.ensuring.set(id, { promise: p, updates, selection });
    return p;
  }

  /** {@link ensureSession}, then open it — once (no retry loop when the row
   *  turns out not to be listable here). */
  private openWhenLoaded(id: Id): void {
    void this.ensureSession(id).then((s) => {
      if (s && !s.archived && this.sessionById.has(id)) this.openSession(id);
      else if (s?.archived) toasts.info('Session archived', 'Restore it from the Archived list to open it.');
    });
  }

  private resetArchived(): void {
    ++this.archivedGeneration;
    this.archiveUpdates = null;
    this.archivedSessions = [];
    this.archivedLoaded = false;
    this.archivedPages = 0;
    this.archivedError = null;
    this.archivedLoading = false;
    this.archivedHasMore = false;
    this.hasArchived = false;
    this.archivedKnown = false;
    this.archivedCursor = {};
  }

  /** Load the first (or, with `more`, the next) page of archived sessions for
   *  the current workspace + scratch — `?archived=true&limit=100&before=…`. */
  async loadArchived(more = false): Promise<void> {
    if (this.archivedLoading || (more && !this.archivedHasMore) || (!more && this.archivedLoaded)) return;
    const generation = this.archivedGeneration;
    const updates: SessionUpdates = new Map();
    this.archiveUpdates = updates;
    const scopes = [this.currentId, SCRATCH_WORKSPACE_ID].filter((w, i, a): w is Id => !!w && a.indexOf(w) === i);
    const todo = scopes.filter((w) => !more || this.archivedCursor[w] != null);
    this.archivedLoading = true;
    this.archivedError = null;
    try {
      const pages = await Promise.all(
        todo.map((w) => {
          const before = more ? this.archivedCursor[w] : null;
          const q = `?archived=true&limit=${ARCHIVED_PAGE}${before ? `&before=${encodeURIComponent(before)}` : ''}`;
          return api
            .get<Session[]>(`/workspaces/${w}/sessions${q}`)
            .catch((e) => (w === SCRATCH_WORKSPACE_ID && todo.length > 1 && (e as { status?: number })?.status === 403 ? ([] as Session[]) : Promise.reject(e)))
            .then((rows) => ({ w, rows }));
        }),
      );
      if (generation !== this.archivedGeneration) return;
      const seen = new Set(more ? this.archivedSessions.map((s) => s.id) : []);
      const next = more ? [...this.archivedSessions] : [];
      for (const { w, rows } of pages) {
        // Rows come oldest-first; the oldest is the next page's cursor.
        this.archivedCursor[w] = rows.length >= ARCHIVED_PAGE ? rows[0].created_at : null;
        for (const s of rows) {
          if (seen.has(s.id) || !visibleOnThisDevice(s)) continue;
          seen.add(s.id);
          next.push(s);
        }
      }
      const archived = replaySessionChanges(next, updates, s => s.archived && this.belongsHere(s.workspace_id) && visibleOnThisDevice(s));
      this.archivedSessions = archived.sort((a, b) => BUCKET_COLLATOR.compare(b.created_at, a.created_at));
      this.archivedLoaded = true;
      this.archivedPages++;
      this.archivedHasMore = scopes.some((w) => this.archivedCursor[w] != null);
      this.hasArchived = this.archivedKnown = archived.length > 0 || this.archivedHasMore;
    } catch (error) {
      if (generation !== this.archivedGeneration) return;
      this.archivedError = loadErrorText(error);
      throw error;
    } finally {
      if (generation === this.archivedGeneration) { this.archivedLoading = false; this.archiveUpdates = null; }
    }
  }

  /** Ids to fetch by id alongside the shown list: open tabs / panes (this
   *  workspace's persisted ones too, before `restoreLayout` reads them) and
   *  background rows still live in the store (an embedded PR draft, a review
   *  agent being watched) — so a refresh never drops what is on screen. */
  private pinnedIds(): Id[] {
    const ids = new Set<Id>();
    for (const t of [...parseTabRefs(lsGet(winKey(LS_TABS + this.tabsKey))), ...this.tabRefs, ...this.pendingTabs, ...layout.panes.map(sessionRef)]) if (t.kind === 'session' && !t.id.startsWith('__split_picker__:') && !this.threadPanesSet.has(t.id)) ids.add(t.id);
    const live = this.sessions
      .filter(
        (s) =>
          !isShownKind(s) &&
          !s.archived &&
          this.belongsHere(s.workspace_id) &&
          (this.statusMap[s.id] ?? s.status) !== 'exited',
      )
      .sort((a, b) => BUCKET_COLLATOR.compare(b.last_active_at, a.last_active_at))
      .slice(0, 64);
    for (const s of live) ids.add(s.id);
    ids.delete(DB_PANE_ID);
    return [...ids];
  }

  /** Events may refresh again while selection is waiting. Restore persisted
   * tabs only after the latest response for this selection is settled. */
  private async waitForSessions(selection: number): Promise<void> {
    while (selection === this.selectionGeneration && (this.sessionsTrailing || this.sessionsInFlight)) {
      await (this.sessionsTrailing ?? this.sessionsInFlight)?.catch(() => {});
    }
  }

  private async loadSessions(opts: { reconcile?: boolean }): Promise<void> {
    const generation = ++this.sessionsGeneration;
    const selection = this.selectionGeneration;
    const wsId = this.currentId;
    const current = () => generation === this.sessionsGeneration && selection === this.selectionGeneration && wsId === this.currentId;
    this.sessionsLoading = true;
    this.sessionsError = null;
    try {
      // The shown list includes foreground agents, channels, connections and
      // requested background sources. Tabs, panes and live background sessions
      // are fetched by id in parallel. Archive history is lazy.
      const q = shownListQuery(this.extraSources.keys());
      // Not once rows are known (G7, which also covers R4's "once per selection"
      // for any workspace that has archived rows); "none yet" is re-asked so an
      // archive from another client still shows the header.
      const probeArchived = !this.archivedLoaded && !this.archivedKnown;
      const probe = (w: Id) =>
        api
          .get<Session[]>(`/workspaces/${w}/sessions?archived=true&limit=1`)
          .then((r) => r.length > 0)
          .catch(() => false);
      // The boot's speculative requests for exactly this list, if any (G3).
      const boot =
        this.bootSessions && this.bootSessions.key === `${getToken()}|${wsId}|${q}` ? this.bootSessions : null;
      if (boot) this.bootSessions = null;
      const updates: SessionUpdates = boot?.updates ?? new Map();
      this.ownUpdates = updates;
      // Ids whose `?ids=` chunk FAILED. A failed chunk (timeout, 5xx, the
      // daemon going down mid-resync) says nothing about those sessions, and
      // reading it as "gone" closed the user's tabs and panes for good
      // (error-handling-3-03) — so reconcile never prunes them.
      const unknown = new Set<Id>();
      const [own, scratch, pinned] = await Promise.all([
        boot ? boot.own : wsId ? api.get<Session[]>(`/workspaces/${wsId}/sessions${q}`) : Promise.resolve([]),
        boot
          ? boot.scratch
          : api.get<Session[]>(`/workspaces/${SCRATCH_WORKSPACE_ID}/sessions${q}`).catch((error) => {
              if (!wsId && error?.status !== 403) throw error;
              // A transient scratch outage says nothing about previously listed sessions.
              return error instanceof TypeError || error?.status >= 500
                ? this.sessions.filter(s => s.workspace_id === SCRATCH_WORKSPACE_ID && isShownKind(s) && !s.archived)
                : [];
            }),
        Promise.all(
          idChunks(this.pinnedIds()).map((chunk) =>
            api
              .get<Session[]>(`/sessions?ids=${chunk.map(encodeURIComponent).join(',')}`)
              .catch(() => {
                for (const id of chunk) unknown.add(id);
                return [] as Session[];
              }),
          ),
        ).then((pages) => pages.flat()),
      ]);
      if (!current()) return;
      const seen = new Set<Id>();
      const all: Session[] = [];
      // Fetch-by-id rows span every workspace (`GET /sessions`): keep this
      // one's + scratch's.
      // A row whose by-id fetch failed keeps its last known copy.
      const kept = this.sessions.filter((s) => unknown.has(s.id));
      for (const s of [...own, ...scratch, ...pinned.filter((p) => this.belongsHere(p.workspace_id)), ...kept]) {
        if (seen.has(s.id)) continue;
        seen.add(s.id);
        all.push(s);
      }
      this.hasArchived = this.archivedKnown || this.archivedSessions.length > 0;
      // Defer the folded header probe until after first paint.
      if (probeArchived) {
        whenIdle(() => {
          if (!current()) return;
          void Promise.all([...(wsId ? [probe(wsId)] : []), probe(SCRATCH_WORKSPACE_ID)]).then((r) => {
            if (!current() || this.archivedLoaded || !r.some(Boolean)) return;
            this.archivedKnown = true;
            this.hasArchived = true;
          });
        }, 2000, 'read');
      }
      // Filter by device at admission, including pinned rows. Background
      // engine sessions stay available to their owning panels.
      this.sessions = this.adoptSnapshot(all.filter(visibleOnThisDevice), updates, s => this.belongsHere(s.workspace_id), unknown);
      this.pruneStatusMap();
      for (const [id, change] of updates) if (change === null || 'id' in change) unknown.delete(id);
      this.unknownPins = unknown;
      if (opts.reconcile !== false) this.reconcileTabs(unknown);
    } catch (e) {
      if (current()) this.sessionsError = loadErrorText(e);
    } finally {
      if (generation === this.sessionsGeneration) this.ownUpdates = null;
      if (current()) this.sessionsLoading = false;
    }
  }

  /** Drop tabs/panes that reference a session no longer present (a "phantom"
   *  tab left behind when a session ends or is reaped server-side without a
   *  `session_removed` event reaching this client). Keeps the DB-Explorer
   *  sentinel pane, which has no session row. Ids in `unknown` (their by-id
   *  fetch failed this refresh) are kept: absence there is not evidence. */
  private reconcileTabs(unknown: ReadonlySet<Id> = new Set()): void {
    const exists = (t: PaneRef): boolean => this.tabbable(t) || unknown.has(t.id);
    const tabs = this.tabRefs.filter(exists);
    if (tabs.length !== this.tabRefs.length) {
      this.tabRefs = tabs;
      this.persistTabs();
    }
    layout.retain(exists);
    if (layout.panes.length === 0 && tabs.length > 0) layout.setFocusedSession(tabs[0]);
  }

  /** Workspace or scratch key, bound before the corresponding list read. */
  private tabsKey: string = SCRATCH_WORKSPACE_ID;
  /** Mirrors the layout store's own gate: false between {@link bindTabsKey} and
   *  the {@link restoreLayout} that reads the key. */
  private tabsHydrated = true;
  /** True once the current workspace's tabs + split layout have been restored
   *  (false from {@link bindTabsKey} until {@link restoreLayout}). Reactive, so
   *  a page can tell "no panes yet" apart from "nothing open". */
  layoutReady = $state(false);
  /** Tabs opened during that window, replayed by {@link restoreLayout}. */
  private pendingTabs: PaneRef[] = [];
  private unknownPins = new Set<Id>();
  private pendingClosed = new Set<Id>();
  private pendingSplits = new Map<Id, { ref: PaneRef; focus: boolean }>();

  private persistTabs(): void {
    if (!this.tabsHydrated) return;
    lsSet(winKey(LS_TABS + this.tabsKey), storeTabs(this.tabRefs));
  }

  /** Is `key` (a `storage` event key) this workspace's persisted tabs or
   *  split layout? */
  ownsLayoutKey(key: string | null): boolean {
    return key === winKey(LS_TABS + this.tabsKey) || key === winKey(LS_PANES + this.tabsKey);
  }

  /** Re-read the open tabs + split layout that ANOTHER document of this
   *  window persisted — the side-by-side pane (an iframe) shares the window's
   *  keys, so whichever pane shows Agents is the owner and the other adopts
   *  its tabs when they change (lib/stores/sidePane.svelte.ts). A no-op until
   *  the current workspace's layout has been restored once. */
  adoptPersistedLayout(): void {
    if (!this.tabsHydrated || !this.layoutReady) return;
    this.restoreLayout(this.tabsKey);
  }

  /** Persist the split layout per workspace, so an arrangement of up to
   *  MAX_PANES (15) panes survives reloads (restored in {@link select}). */
  persistPanes(): void {
    layout.persist();
  }

  /** Focus a pane without navigating. App's route effect and store housekeeping
   *  use this directly. User actions should call {@link navigateToSession}. */
  openSession(id: Id, kind?: PaneKind): void {
    const ref: PaneRef = { kind: kind ?? this.tabRefs.find((r) => r.id === id)?.kind ?? 'session', id };
    // Don't open a tab for a session that's known not to exist — e.g. a stale id
    // left in the `#/agents/<id>` route hash after the session was reaped (the
    // cause of an undismissable "phantom" tab). Allowed while sessions are still
    // loading; reconcileTabs() prunes any that turn out invalid once loaded.
    if (!this.sessionsLoading && !this.tabbable(ref)) {
      // Not in the shown list — maybe a background agent opened from its
      // panel (the list no longer carries those): fetch it by id and open it
      // if it exists. A reaped id stays closed (no phantom tab).
      this.openWhenLoaded(id);
      return;
    }
    // Opening a session counts as attending to it — drop any "needs you" flag.
    this.clearNeedsYou(id);
    if (!this.openTabsSet.has(id)) {
      this.tabRefs = [...this.tabRefs, ref];
      if (!this.tabsHydrated) this.pendingTabs = [...this.pendingTabs, ref];
      this.persistTabs();
    }
    layout.setFocusedSession(ref);
    this.persistPanes();
    // Activating a tab clears its unread-activity dot.
    if (this.unread[id]) {
      const next = { ...this.unread };
      delete next[id];
      this.unread = next;
    }
  }

  /** Restore task companions without focusing them or clearing their unread
   *  state. Never close a tab, launch a session or change the split layout. */
  addTaskTabs(ids: readonly Id[]): void {
    const fresh = [...new Set(ids)].filter(id => {
      const s = this.getSession(id);
      return s && s.workspace_id === this.currentId && s.kind === 'agent' && !s.archived &&
        !hiddenFromAgents(s) && !inThreadsScope(s, this.sessionById) && !this.openTabsSet.has(id);
    }).map(sessionRef);
    if (!fresh.length) return;
    this.tabRefs = [...this.tabRefs, ...fresh];
    if (!this.tabsHydrated) this.pendingTabs = [...this.pendingTabs, ...fresh];
    this.persistTabs();
  }

  /** Push the Agents or Threads route so Back and Forward walk session
   *  history. App's route effect then calls {@link openSession} once. */
  navigateToSession(id: Id): void {
    router.go(sessionRoute(this.sessionById.get(id), id, this.sessionById));
  }

  /**
   * Write text into a session's PTY **server-side** (`POST /sessions/{id}/input`),
   * so it works whether or not a Terminal is mounted for the session. `submit`
   * appends a newline so the agent runs it immediately (default).
   * Used by the first-run coach to seed a freshly launched session with a prompt.
   */
  async sendInput(sessionId: Id, text: string, submit = true): Promise<void> {
    await api.post(`/sessions/${sessionId}/input`, { text, submit });
  }

  /** Best agent session to receive injected input: the focused pane if it's an
   *  agent, else the most-recently-active agent in this workspace (or null). */
  get targetAgentId(): Id | null {
    let recent: Session | undefined;
    for (const s of this.plainAgentSessions) {
      if (s.workspace_id !== this.currentId || (this.statusMap[s.id] ?? s.status) === 'exited') continue;
      if (s.id === this.activeSessionId) return s.id;
      if (!recent || Date.parse(s.last_active_at) > Date.parse(recent.last_active_at)) recent = s;
    }
    return recent?.id ?? null;
  }

  /** Lifecycle POSTs can return an old row after a status, rename or removal.
   * Capture only events received during the request, including for a new id
   * that we don't know until the launch returns. */
  private lifecycleUpdates = new Set<SessionUpdates>();
  private async lifecycle(request: Promise<Session>, archived = false): Promise<Session> {
    const token = getToken();
    const updates: SessionUpdates = new Map();
    this.lifecycleUpdates.add(updates);
    try {
      const session = await request;
      const change = updates.get(session.id);
      if (token !== getToken() || change === null || (change && 'id' in change && change.archived !== archived))
        throw new SupersededSession('The session is no longer available.');
      return change ? { ...session, ...change } : session;
    } finally {
      this.lifecycleUpdates.delete(updates);
    }
  }

  private grouped(s: Session): boolean {
    return (this.allWorkspaces || this.otherWsWanted > 0) && s.kind === 'agent' && isForeground(s)
      && (!this.removedWorkspaces.has(s.workspace_id) || this.workspaces.some(w => w.id === s.workspace_id));
  }

  private rememberCreated(s: Session, fromEvent = false): void {
    this.statusMap[s.id] ??= s.status;
    const existing = this.getAnySession(s.id);
    const row = { ...(existing ?? s), status: this.statusMap[s.id] };
    this.recordListUpdate(s.id, row);
    if (existing || (fromEvent && !visibleOnThisDevice(row))) return;
    if (this.belongsHere(row.workspace_id)) this.sessions = [...this.sessions, row];
    else if (this.grouped(row)) this.otherWsSessions = [...this.otherWsSessions, row];
  }

  /** Add a freshly created session object and navigate to it. */
  addSession(s: Session): void {
    this.rememberCreated(s);
    if (this.belongsHere(s.workspace_id)) this.navigateToSession(s.id);
  }

  /** Where a new session goes: the hidden scratch workspace when asked for a
   *  workspace-less session, else the current workspace. Throws only when
   *  neither exists. */
  private createTarget(opts?: { scratch?: boolean }): Id {
    const target = opts?.scratch ? SCRATCH_WORKSPACE_ID : this.currentId;
    if (!target) throw new Error('no workspace selected');
    return target;
  }

  /** Create a device-stamped session without navigating away from its host. */
  async createSessionQuiet(req: CreateSessionReq, opts?: { scratch?: boolean }): Promise<Session> {
    const target = this.createTarget(opts);
    const stamped: CreateSessionReq = {
      ...req,
      meta: { ...(req.meta ?? {}), client_id: clientId() },
    };
    const s = await this.lifecycle(api.post<Session>(`/workspaces/${target}/sessions`, stamped));
    this.rememberCreated(s);
    return s;
  }

  async createSession(req: CreateSessionReq, opts?: { scratch?: boolean }): Promise<Session> {
    const s = await this.createSessionQuiet(req, opts);
    if (this.belongsHere(s.workspace_id)) this.navigateToSession(s.id);
    return s;
  }

  /** The daemon queues prompt handoff after CLI readiness.
   * Stamp manual origin so the engine won't reap the session as delegated. */
  async openSessionWithPrompt(
    req: OpenAgentSessionReq,
    opts?: { scratch?: boolean; route?: boolean },
  ): Promise<Session> {
    const target = this.createTarget(opts);
    const body: OpenAgentSessionReq = {
      ...req,
      meta: { ...(req.meta ?? {}), client_id: clientId(), work: { origin: 'manual' } },
    };
    const s = await this.lifecycle(api.post<OpenAgentSessionResp>(`/workspaces/${target}/sessions/open`, body).then(r => r.session));
    if (opts?.route) this.addSession(s);
    else this.rememberCreated(s);
    return s;
  }

  /**
   * Create a workspace (the backend expands `~` and creates the directory) and
   * switch to it. The creator becomes its admin, so we add it locally as such.
   */
  async createWorkspace(name: string, rootPath: string): Promise<WorkspaceWithRole> {
    const selection = this.workspaceSelectionRequest;
    const token = getToken();
    const w = await api.post<Workspace>('/workspaces', {
      name: name.trim(),
      root_path: rootPath.trim(),
    });
    if (token !== getToken()) throw new Error('Your account changed while creating the workspace.');
    const withRole: WorkspaceWithRole = { ...w, my_role: 'admin' };
    this.workspaces = [...this.workspaces.filter(x => x.id !== w.id), withRole];
    if (selection === this.workspaceSelectionRequest) await this.select(w.id);
    return withRole;
  }

  /** Rename a workspace and/or change its working directory (root path). */
  async updateWorkspace(
    id: Id,
    patch: { name?: string; root_path?: string },
  ): Promise<void> {
    const w = await api.patch<Workspace>(`/workspaces/${id}`, patch);
    this.workspaces = this.workspaces.map(x => x.id !== id ? x : { ...x,
      ...(patch.name !== undefined && { name: w.name }), ...(patch.root_path !== undefined && { root_path: w.root_path }),
    });
  }

  /** Archive (soft-delete) a workspace: it leaves the sidebar; its sessions and
   *  files are untouched. Current-workspace editors approve leaving before
   *  the archive request; a successful archive selects the fallback. */
  async archiveWorkspace(id: Id): Promise<boolean> {
    if (this.currentId === id) {
      const decision = this.maySelectWorkspace(null);
      if (decision !== true && !(await decision)) return false;
    }
    await api.del(`/workspaces/${id}`);
    this.removedWorkspaces.add(id);
    this.workspaces = this.workspaces.filter((x) => x.id !== id);
    this.otherWsSessions = this.otherWsSessions.filter((s) => s.workspace_id !== id);
    // Follow a newer selection unless it too names the removed workspace.
    if (this.currentId === id) {
      const next = this.workspaces[0];
      if (next) await this.selectApproved(next.id);
      else await this.selectNoneApproved();
    }
    return true;
  }

  /** Remove the tab (local bookkeeping only — the session keeps running).
   *  For user-facing close gestures use {@link requestCloseTab}, which adds the
   *  live-session confirm / archive-instead flow in front of this. */
  closeTab(id: Id, remember = true): void {
    const closedIdx = this.openTabs.indexOf(id);
    if (!this.tabsHydrated) {
      this.pendingClosed.add(id);
      this.pendingSplits.delete(id);
      this.pendingTabs = this.pendingTabs.filter(t => t.id !== id);
    }
    if (this.threadPanesSet.has(id)) this.closedThreads.add(id);
    this.tabRefs = this.tabRefs.filter((t) => t.id !== id);
    this.persistTabs();
    // Remember for ⌘⇧T "reopen closed tab" (close is non-destructive).
    if (remember) this.recentlyClosed = [...this.recentlyClosed.filter((t) => t !== id), id].slice(-10);
    // Fall back to the closed tab's NEIGHBOR (the one that slid into its slot,
    // else the new last tab) — matching every mainstream tabbed UI, instead of
    // jumping to the far end of the strip.
    const fallback =
      closedIdx >= 0
        ? this.tabRefs[Math.min(closedIdx, this.tabRefs.length - 1)] ?? null
        : this.tabRefs[this.tabRefs.length - 1] ?? null;
    layout.replaceSession(id, fallback);
    this.persistPanes();
    // Keep the route in step: if the hash still points at the closed session,
    // the route→store effect would resurrect the tab on the next reload / Back /
    // module return (openSession only refuses ids that DON'T exist). Navigate
    // to the fallback (or bare agents) so the closed id leaves the URL.
    if (router.module === 'agents' && router.parts[1] === id) {
      router.go(fallback ? `agents/${fallback.id}` : 'agents');
    }
  }

  /**
   * User-facing tab close: every close gesture (× button, middle-click, ⌘W,
   * context menu, mobile bar, sidebar ×) funnels here. Closing a session's tab
   * ENDS the session — the same outcome as Archive / Delete from its menu — so
   * a session can never linger running behind a closed tab. The user picks
   * Archive (stop, history kept, resumable) or Delete (stop, history gone) in
   * a confirm dialog with a "remember my choice" checkbox (reset in Settings →
   * Appearance); once remembered, a single close applies it without asking.
   * The DB pane and already-archived rows just close.
   */
  async requestCloseTab(id: Id): Promise<void> {
    await this.requestCloseTabs([id]);
  }

  /** Bulk variant (Close Others / Close to the Right / Close All): ONE dialog
   *  covering all sessions in the set — never N prompts. */
  async requestCloseTabs(ids: Id[]): Promise<void> {
    if (ids.length === 0) return;
    const ending = new Set(ids.filter(id => this.isEndable(id)));
    const action = await this.resolveCloseAction([...ending]);
    if (action === null) return;
    for (const id of new Set(ids)) {
      // A pending tab may have loaded during confirmation or earlier requests.
      if (ending.has(id) || !this.isEndable(id)) await this.endSession(id, action);
    }
  }

  /** Apply a resolved close action to one id: end the session (archive or
   *  delete — both close the tab themselves) or, for a non-session id, just
   *  close the tab. A failed end falls back to closing the tab so a bulk
   *  close never leaves a dead tab behind, and reports the error. */
  private async endSession(id: Id, action: CloseAction): Promise<void> {
    if (action === 'close' || !this.isEndable(id)) {
      this.closeTab(id);
      return;
    }
    try {
      if (action === 'delete-deferred') await this.deleteWithUndo(id);
      else if (action === 'delete') await this.killSession(id);
      else await this.archiveSession(id);
    } catch (e) {
      if (e instanceof SupersededSession) return;
      toastError(action === 'archive' ? 'Couldn’t archive the session' : 'Couldn’t delete the session', e);
      this.closeTab(id);
    }
  }

  /** Whether closing this tab must end a session: any non-archived session
   *  row (live, idle, suspended or exited — an exited row still sits in the
   *  Running list until archived). The DB pane and unknown ids are excluded. */
  private isEndable(id: Id): boolean {
    if (id === DB_PANE_ID) return false;
    const s = this.getAnySession(id);
    return !!s && !s.archived;
  }

  /** Whether ending `id` now would stop an AGENT mid-turn (plain shells excluded). */
  isAgentMidTurn(id: Id, hint?: { working?: boolean }): boolean {
    if (this.statusMap[id] !== 'working' && !hint?.working) return false;
    const s = this.getAnySession(id);
    return !s || (s.kind === 'agent' && s.provider !== 'shell');
  }

  /** Shared confirm step for {@link requestCloseTab}/{@link requestCloseTabs}:
   *  returns 'archive' | 'delete' (or 'close' when nothing needs ending), or
   *  null for cancel. Applies (and records) the remembered preference: a
   *  single-tab close under "Always archive" or "Always delete" asks nothing
   *  — the user opted out of the question in Settings → Appearance, and
   *  asking anyway made the setting a lie. But "Always delete" is never
   *  silently irreversible: it resolves to 'delete-deferred' (archive now,
   *  delete after an Undo toast — see {@link deleteWithUndo}), so a stray
   *  ⌘W / ⌫ / middle-click can be taken back. A close that ends **more than
   *  one** session (Close others / to the right / all) always confirms once.
   *  Neither remembered choice asks about a working agent: archive keeps the
   *  conversation resumable and "Always delete" keeps its Undo window. */
  private async resolveCloseAction(ending: Id[]): Promise<CloseAction | null> {
    if (ending.length === 0) return 'close';
    const n = ending.length;
    const many = n > 1;
    const busy = ending.filter((id) => this.isAgentMidTurn(id)).length;
    const pref = ui.closeTabPref;
    if (pref === 'archive' && !many) return 'archive';
    if (pref === 'delete' && !many) return 'delete-deferred';
    const name = this.getAnySession(ending[0])?.title?.trim() || 'this session';
    const busyNote =
      busy === 0
        ? ''
        : many
          ? `\n\n${plural(busy, 'session')} ${busy === 1 ? 'is' : 'are'} working right now and will stop mid-turn.`
          : `\n\n“${name}” is working right now and will stop mid-turn.`;
    if (pref === 'archive' || pref === 'delete') {
      const del = pref === 'delete';
      const what = !many
        ? del
          ? `Closing this tab stops “${name}” and permanently deletes its transcript. Usage may keep the title and time.`
          : `Closing this tab archives “${name}”: it stops and keeps its history (resumable from the Archived list).`
        : del
          ? `Closing these tabs permanently deletes ${n} sessions and their transcripts. Usage may keep titles and times.`
          : `Closing these tabs archives ${n} sessions: they stop and keep their history (resumable from the Archived list).`;
      const ok = await confirmer.ask(
        `${what}${busyNote}\n\nYour remembered choice is “Always ${pref}” — change it in Settings → Appearance.`,
        {
          title: many ? `${del ? 'Delete' : 'Archive'} ${n} sessions?` : `${del ? 'Delete' : 'Archive'} working session?`,
          confirmLabel: many ? `${del ? 'Delete' : 'Archive'} ${n} sessions` : `${del ? 'Delete' : 'Archive'} session`,
          danger: del,
        },
      );
      return ok ? pref : null;
    }
    const message = many
      ? `Closing these tabs stops ${n} sessions. Archive lets you resume them later. Delete permanently removes the transcripts. Usage may keep titles and times.`
      : `Closing this tab stops “${name}”. Archive lets you resume it later. Delete permanently removes the transcript. Usage may keep the title and time.`;
    const picked = await confirmer.choose(message + busyNote, {
      title: many ? `Close ${n} sessions?` : 'Close session?',
      options: [
        { label: many ? `Archive ${n} sessions` : 'Archive session', value: 'archive', kind: 'primary' },
        { label: many ? `Delete ${n} sessions` : 'Delete session', value: 'delete', kind: 'danger' },
      ],
      checkboxLabel: 'Remember my choice (change in Settings → Appearance)',
    });
    if (picked.value !== 'archive' && picked.value !== 'delete') return null;
    if (picked.remember) ui.setCloseTabPref(picked.value);
    return picked.value;
  }

  /** Tooltip for a session tab's × (and the split pane ×): says what closing
   *  it will actually do under the current remembered preference. */
  closeTabTitle(id: Id, noun: 'tab' | 'session' = 'tab'): string {
    const base = `Close ${noun} (⌘W)`;
    if (!this.isEndable(id)) return base;
    if (ui.closeTabPref === 'archive') return `${base} — archives the session (resumable)`;
    if (ui.closeTabPref === 'delete') return `${base} — deletes the session and transcript`;
    return `${base} — asks to archive or delete the session`;
  }

  /** Reopen the most recently closed tab (⌘⇧T). Closing a session's tab
   *  archives it, so an id missing from the live list is unarchived and
   *  reopened; one that is gone for good (deleted — {@link killSession} also
   *  drops it from the list) is skipped. */
  async reopenClosedTab(): Promise<void> {
    const selection = this.selectionGeneration;
    while (this.recentlyClosed.length > 0) {
      const id = this.recentlyClosed[this.recentlyClosed.length - 1];
      this.recentlyClosed = this.recentlyClosed.slice(0, -1);
      if (this.closedThreads.delete(id)) this.openSession(id, 'thread');
      if (id === DB_PANE_ID || this.threadPanesSet.has(id)) {
        this.navigateToSession(id);
        return;
      }
      try {
        const row = await this.readSession(id);
        if (selection !== this.selectionGeneration) return;
        if (!row || (!this.belongsHere(row.workspace_id) && !this.workspaces.some(w => w.id === row.workspace_id))) continue;
        if (row.archived) await this.unarchiveAndOpen(id);
        else if (this.belongsHere(row.workspace_id)) this.navigateToSession(id);
        else await this.openInWorkspace(row.workspace_id, id);
        return;
      } catch (e) {
        if (selection !== this.selectionGeneration) return;
        if (!this.recentlyClosed.includes(id)) this.recentlyClosed = [...this.recentlyClosed, id].slice(-10);
        toastError('Couldn’t reopen the session', e);
        return;
      }
    }
  }

  /** Undo an archive: bring the session back to the live list and open it. */
  async unarchiveAndOpen(id: Id): Promise<void> {
    const selection = this.selectionGeneration;
    const row = await this.unarchiveSession(id);
    if (selection !== this.selectionGeneration) return;
    if (this.belongsHere(row.workspace_id)) this.navigateToSession(id);
    else if (this.workspaces.some(w => w.id === row.workspace_id)) await this.openInWorkspace(row.workspace_id, id);
  }

  /** Move tab `id` to `targetIndex` in `openTabs` and persist the order. */
  reorderTab(id: Id, targetIndex: number): void {
    const from = this.openTabs.indexOf(id);
    if (from < 0 || from === targetIndex) return;
    const tabs = [...this.tabRefs];
    const [moved] = tabs.splice(from, 1);
    tabs.splice(Math.max(0, Math.min(targetIndex, tabs.length)), 0, moved);
    this.tabRefs = tabs;
    this.persistTabs();
  }

  /** ⌘W / File ▸ Close Tab / the palette's "Close tab" / the mobile bar.
   *  Only while the Agents page is on screen: `activeSessionId` is the
   *  focused pane's session whatever module is showing, so ⌘W on Git / Vault
   *  / Settings used to end a session the user wasn't looking at. Elsewhere
   *  it is a no-op (open dialogs already consume ⌘W via `modalKeyVerdict`;
   *  the side pane closes itself via `embeddedKeyTarget`). Returns whether a
   *  close was requested. */
  closeActiveTab(): boolean {
    if (!sessionVerbsApply(router.module)) return false;
    if (!this.activeSessionId) return false;
    void this.requestCloseTab(this.activeSessionId);
    return true;
  }

  cycleTab(dir: 1 | -1): void {
    if (!sessionVerbsApply(router.module) || this.openTabs.length === 0) return;
    const cur = this.activeSessionId;
    const idx = cur ? this.openTabs.indexOf(cur) : -1;
    const next = this.openTabs[(idx + dir + this.openTabs.length) % this.openTabs.length];
    this.navigateToSession(next);
  }

  /** Focus the Nth open session tab (1-based, matching the tab-bar order). */
  focusSessionByIndex(n: number): void {
    if (!sessionVerbsApply(router.module)) return;
    const target = this.openTabs[n - 1];
    if (target) this.navigateToSession(target);
  }

  split(axis: SplitAxis, mode: 'fresh' | 'mirror' = 'fresh', targetKey?: string): void {
    if (!sessionVerbsApply(router.module)) return;
    if (layout.splitFocused(axis, mode, targetKey)) this.persistPanes();
  }

  /** Focus or add a pane beside the focused one. At MAX_PANES the focused
   *  leaf is reused and false tells the caller the cap was reached. */
  openInSplit(id: Id, kind: PaneKind = 'session'): boolean {
    const ref = { kind, id };
    if (!this.tabsHydrated) this.pendingSplits.set(id, { ref, focus: true });
    if (!this.openTabsSet.has(id)) {
      this.tabRefs = [...this.tabRefs, ref];
      if (!this.tabsHydrated) this.pendingTabs.push(ref);
      this.persistTabs();
    }
    if (this.viewMode !== 'tabs') this.setViewMode('tabs');
    this.maximizedId = null;

    const ok = layout.addBeside(ref);
    this.persistPanes();
    return ok;
  }

  closePane(idx: number): void { layout.removeAt(idx); this.persistPanes(); }
  closeSplitLeaf(paneKey: string): void { layout.removeKey(paneKey); this.persistPanes(); this.focusPane(layout.focusedIndex); }
  resolveSplitLeaf(paneKey: string, id: Id): void { if (!layout.resolveLeaf(paneKey, sessionRef(id))) return; if (!this.openTabsSet.has(id)) { this.tabRefs = [...this.tabRefs, sessionRef(id)]; this.persistTabs(); } this.persistPanes(); this.navigateToSession(id); }

  focusPane(idx: number): void {
    if (idx < 0 || idx >= this.panes.length) return;
    layout.focusIndex(idx);
    // Keep the route in sync with the focused pane so the URL + Back/Forward and
    // the navigator highlight track the click. The route→store effect reads
    // activeSessionId untracked, so this never clobbers; router.go dedupes a
    // same-hash navigation, so re-focusing the current pane is a no-op.
    const id = this.panes[idx];
    if (id && !id.startsWith('__split_picker__:')) this.navigateToSession(id);
  }

  setViewMode(mode: 'tabs' | 'tiled'): void {
    this.viewMode = mode;
    if (mode === 'tabs') this.maximizedId = null;
    lsSet(winKey('otto_view_mode'), mode);
  }

  /**
   * Make a set of sessions visible side-by-side: switch to the tiled grid and
   * register them as open tabs (also laid out as split panes, up to MAX_PANES
   * (15), so they tile even in tabs view). Used by the Plan tab to surface its live planning
   * agents the moment they spawn. Unknown ids are tolerated — `reconcileTabs`
   * prunes any that never materialize; `session_created` events fill the rest in.
   */
  tileSessions(ids: Id[]): void {
    const fresh = [...new Set(ids)].filter((id) => !this.openTabsSet.has(id));
    if (!this.tabsHydrated) {
      this.pendingTabs.push(...fresh.map(sessionRef));
      for (const id of ids) if (!this.pendingSplits.has(id)) this.pendingSplits.set(id, { ref: sessionRef(id), focus: false });
    }
    if (fresh.length > 0) {
      this.tabRefs = [...this.tabRefs, ...fresh.map(sessionRef)];
      this.persistTabs();
    }
    // Lay them out as side-by-side panes (the grid shows them all in tiled
    // view; panes give a clean split if the user flips back to tabs view).
    // Stop AT the cap: `addBeside` at MAX_PANES reuses the focused leaf, which
    // would silently replace the focused session once per surplus id — and
    // persist it. The tiled grid still shows every id.
    for (const id of ids) {
      if (layout.panes.length >= MAX_PANES) break;
      if (!layout.panes.includes(id)) layout.addBeside(sessionRef(id), { focus: false });
    }
    this.persistPanes();
    this.maximizedId = null;
    this.setViewMode('tiled');
  }

  toggleMaximize(id: Id): void {
    this.maximizedId = this.maximizedId === id ? null : id;
    if (this.maximizedId) this.openSession(id);
  }

  /** Delete: remove the session entirely (PTY killed, row + history gone). */
  /** User-facing Delete of ONE session (tab menu, pane ⋯, sidebar row).
   *  Asks first — unless the user chose "Always delete" in Settings →
   *  Appearance: they opted out of the question, so an explicit Delete is
   *  honoured just like closing its tab (asking anyway is what made the
   *  setting feel broken). Bulk deletes keep their own one-time confirm.
   *  Failures surface as a toast. */
  async requestDeleteSession(id: Id): Promise<void> {
    if (ui.closeTabPref !== 'delete') {
      const working = this.isAgentMidTurn(id);
      const name = this.getAnySession(id)?.title?.trim() || this.archivedSessions.find((s) => s.id === id)?.title?.trim();
      const ok = await confirmer.ask(
        `Delete ${name ? `“${name}”` : 'this session'} and its transcript permanently? Usage may keep the title and time.${working ? ' It is working right now and will stop mid-turn.' : ''}`,
        { title: 'Delete session', confirmLabel: 'Delete', danger: true },
      );
      if (!ok) return;
    }
    try {
      await this.killSession(id);
    } catch (e) {
      toastError('Couldn’t delete', e);
    }
  }

  async killSession(id: Id): Promise<void> {
    await api.del(`/sessions/${id}`);
    this.sessionRemoved(id);
  }

  private sessionRemoved(id: Id): void {
    this.cancelPendingDelete(id);
    this.recentlyClosed = this.recentlyClosed.filter(t => t !== id);
    this.recordListUpdate(id, null);
    delete this.statusMap[id];
    this.forgetAttention(id);
    delete this.unread[id];
    this.clearTakeover(id);
    this.dropArchived(id);
    // By id, whatever workspace the event names: a tab or pane never outlives its session.
    this.sessions = this.sessions.filter((s) => s.id !== id);
    this.otherWsSessions = this.otherWsSessions.filter((s) => s.id !== id);
    if (this.openTabs.includes(id) || layout.panes.includes(id)) this.closeTab(id, false);
  }

  private dropArchived(id: Id): void {
    if (this.archivedSessions.some((s) => s.id === id)) {
      this.archivedSessions = this.archivedSessions.filter((s) => s.id !== id);
      if (this.archivedLoaded && !this.archivedHasMore && !this.archivedSessions.length) this.hasArchived = this.archivedKnown = false;
    }
  }

  /** A session just got archived: it leaves the live lists and joins the
   *  (loaded) Archived section, newest first. */
  private moveToArchived(s: Session): void {
    this.sessions = this.sessions.filter((x) => x.id !== s.id);
    this.otherWsSessions = this.otherWsSessions.filter((x) => x.id !== s.id);
    this.hasArchived = true;
    this.archivedKnown = true;
    if (this.archivedLoaded) this.archivedSessions = [s, ...this.archivedSessions.filter((x) => x.id !== s.id)];
  }

  /** HTTP responses and events share the same idempotent membership update. */
  private applyArchiveState(s: Session): void {
    this.recordListUpdate(s.id, s);
    this.pendingStatus.delete(s.id);
    // Back from the archive by any route: a pending "Always delete" must not
    // fire on the restored session (S13-301).
    if (!s.archived) this.cancelPendingDelete(s.id);
    this.statusMap[s.id] = s.status;
    this.clearNeedsYou(s.id);
    if (s.archived) {
      if (this.openTabsSet.has(s.id) || layout.panes.includes(s.id)) this.closeTab(s.id);
      if (this.belongsHere(s.workspace_id) && visibleOnThisDevice(s)) this.moveToArchived(s);
      else this.otherWsSessions = this.otherWsSessions.filter(x => x.id !== s.id);
      return;
    }
    if (!visibleOnThisDevice(s)) return;
    if (this.belongsHere(s.workspace_id)) {
      this.dropArchived(s.id);
      this.archivedKnown = false;
      if (this.archivedLoaded) this.hasArchived = this.archivedSessions.length > 0 || this.archivedHasMore;
      this.sessions = [...this.sessions.filter(x => x.id !== s.id), s];
    } else if (this.grouped(s))
      this.otherWsSessions = [...this.otherWsSessions.filter(x => x.id !== s.id), s];
  }

  /** Bulk archive (sidebar multi-select): one toast for the batch instead of
   *  N, and one error report — never stops at the first failure. */
  async archiveSessions(ids: Id[]): Promise<number> {
    const failures: { title: string; cause: string }[] = [];
    for (const id of ids) {
      try {
        const s = await this.lifecycle(api.post<Session>(`/sessions/${id}/archive`), true);
        this.applyArchiveState(s);
      } catch (e) {
        failures.push({ title: this.bulkTitle(id), cause: loadErrorText(e) });
      }
    }
    const ok = ids.length - failures.length;
    if (ok > 0) toasts.info(`${plural(ok, 'session')} archived`);
    if (failures.length > 0) toasts.error('Couldn’t archive', bulkFailureText(failures));
    return failures.length;
  }

  /** A session's title for a bulk-failure toast (its id when unknown). */
  private bulkTitle(id: Id): string {
    const s = this.getAnySession(id) ?? this.archivedSessions.find((x) => x.id === id);
    return s?.title || id;
  }

  /** Bulk delete (sidebar multi-select): caller confirms first. */
  async killSessions(ids: Id[]): Promise<number> {
    const failures: { title: string; cause: string }[] = [];
    for (const id of ids) {
      const title = this.bulkTitle(id);
      try {
        await this.killSession(id);
      } catch (e) {
        failures.push({ title, cause: loadErrorText(e) });
      }
    }
    if (failures.length > 0) toasts.error('Couldn’t delete', bulkFailureText(failures));
    return failures.length;
  }

  /** Archive: kill the PTY but keep the row + history in the Archived section. */
  async archiveSession(id: Id): Promise<void> {
    const s = await this.lifecycle(api.post<Session>(`/sessions/${id}/archive`), true);
    this.applyArchiveState(s);
    toasts.push('info', 'Session archived', s.title, 8000, {
      action: { label: 'Undo', run: () => this.unarchiveAndOpen(id) },
    });
  }

  /** A toast can commit only its own close, even after a restore and re-close. */
  private pendingDeletes = new Map<Id, symbol>();

  /** Forget a pending "Always delete" — the session came back (Undo, ⌘⇧T,
   *  Archived ▸ Restore, another window's unarchive). Idempotent. */
  cancelPendingDelete(id: Id): void {
    this.pendingDeletes.delete(id);
  }

  /** Archive immediately. Only the Undo toast's expiry commits a delete
   *  (hover/focus pauses it). Any restore cancels the pending close and
   *  the final GET protects against a missed restore from another window. */
  async deleteWithUndo(id: Id, graceMs = DELETE_UNDO_MS): Promise<void> {
    const close = Symbol();
    this.pendingDeletes.set(id, close);
    const s = await this.lifecycle(api.post<Session>(`/sessions/${id}/archive`), true).catch(error => {
      if (this.pendingDeletes.get(id) === close) this.cancelPendingDelete(id);
      throw error;
    });
    if (this.pendingDeletes.get(id) !== close) return;
    this.applyArchiveState(s);
    toasts.push('info', 'Session deleted', s.title, graceMs, {
      action: {
        label: 'Undo',
        run: async () => {
          if (this.pendingDeletes.get(id) !== close) throw new Error('This undo has expired.');
          this.cancelPendingDelete(id);
          await this.unarchiveAndOpen(id);
        },
      },
      onClose: (reason) => {
        if (reason !== 'action') void this.commitPendingDelete(id, close);
      },
    });
  }

  private async commitPendingDelete(id: Id, close: symbol): Promise<void> {
    if (this.pendingDeletes.get(id) !== close) return;
    const row = await api.get<Session>(`/sessions/${id}`).catch(() => null);
    // A restore and another close can both land while this read is pending.
    if (this.pendingDeletes.get(id) !== close) return;
    this.pendingDeletes.delete(id);
    if (row?.archived) await this.killSession(id).catch((e) => toastError('Couldn’t delete the session', e));
  }

  /** User-facing archive (session menu, History, Classrooms' detention).
   *  Archiving kills the PTY, so — like closing the tab or restarting — a
   *  WORKING agent asks first (its in-flight turn is lost; Undo unarchives
   *  the session but cannot bring the turn back). Idle/exited archive at once,
   *  and so does a plain shell ({@link isAgentMidTurn}: its output is not a turn).
   *  `hint` carries what a caller with its own row list showed (S14-301): its
   *  working state, title, and — for an engine-owned session — the engine's
   *  label, which the confirm names (archiving pulls the session out from
   *  under that run). Resolves false when the user cancelled; a failed
   *  archive rejects. */
  async requestArchive(id: Id, hint?: { working?: boolean; title?: string; engine?: string | null }): Promise<boolean> {
    // "Always archive" covers the user's own sessions (archive is resumable);
    // a session a workflow / engine run owns still asks — that run loses it.
    const remembered = ui.closeTabPref === 'archive' && !hint?.engine;
    const working = this.isAgentMidTurn(id, hint);
    const takeover = this.takeovers[id];
    if (!remembered && (working || takeover)) {
      const name = this.getAnySession(id)?.title?.trim() || hint?.title?.trim() || 'this session';
      const cur = this.statusMap[id] ?? this.getAnySession(id)?.status ?? null;
      const engine = hint?.engine ? ` It is a running ${hint.engine} session, not one you started: the ${hint.engine} run that owns it loses it and may fail.` : '';
      const unfinished = !takeover ? '' : takeover.evidenceAvailable === false
        ? ` Unfinished takeover recorded by ${takeover.actor} (history unavailable — modified and unapplied counts unknown; ${(takeover.evidenceUnavailableReason?.trim() || 'session history has not loaded yet').replace(/\.$/, '')}) — interrupted commands are not restarted automatically.`
        : ` Unfinished work recorded by ${takeover.actor} (${takeover.outstandingCount} pending, ${takeover.modifiedCount} modified, ${takeover.unappliedCount} unapplied) — interrupted commands are not restarted automatically.`;
      const statusPhrase = cur === 'idle' ? 'is currently idle' : cur === 'exited' ? 'has exited' : cur === 'reconnectable' ? 'is suspended' : 'is not currently working';
      const body = working
        ? `“${name}” is working right now and will stop mid-turn. Archiving stops the agent; you can restore the session from the Archived list, but its current turn is lost.${unfinished}${engine}`
        : `“${name}” ${statusPhrase} with an unresolved takeover record. Archiving stops and hides the session; you can restore it later from the Archived list.${unfinished}${engine}`;
      const ok = await confirmer.ask(body, { title: working ? 'Archive working session?' : 'Archive taken-over session?', confirmLabel: 'Archive session', danger: true });
      if (!ok) return false;
    }
    await this.archiveSession(id);
    return true;
  }

  async unarchiveSession(id: Id): Promise<Session> {
    this.cancelPendingDelete(id); // Restore wins even if its response outlasts the Undo window.
    const s = await this.lifecycle(api.post<Session>(`/sessions/${id}/unarchive`));
    this.applyArchiveState(s);
    return s;
  }

  /** Human-takeover accountability summaries (OT-05.28): preserved across status drops until resolved. */
  takeovers: Record<Id, WorkspaceTakeoverSummary> = $state.raw({});
  recordTakeover(id: Id, rec: WorkspaceTakeoverSummary): void { this.takeovers = { ...this.takeovers, [id]: rec }; }
  clearTakeover(id: Id): void { if (id in this.takeovers) { const n = { ...this.takeovers }; delete n[id]; this.takeovers = n; } }
  restartNonces: Record<Id, number> = $state({});

  private async resumeProcess(id: Id, action: 'restart' | 'resume'): Promise<Session> {
    const s = await this.lifecycle(api.post<Session>(`/sessions/${id}/${action}`));
    this.pendingStatus.delete(id);
    this.recordListUpdate(id, s);
    this.patchSession(id, () => s);
    this.statusMap[id] = s.status;
    return s;
  }

  /** Open/resume preserves an already-live process, even from a stale row. */
  resumeSession(id: Id): Promise<Session> {
    return this.resumeProcess(id, 'resume');
  }

  async restartSession(id: Id, opts?: { quiet?: boolean }): Promise<void> {
    const s = await this.resumeProcess(id, 'restart');
    this.pendingModeRestart.delete(id);
    this.restartNonces[id] = (this.restartNonces[id] ?? 0) + 1;
    if (!opts?.quiet) toasts.info('Session restarted', s.title);
  }

  /** User-facing restart (pane header, sidebar, ⌘K, native menu). Restart
   *  kills the live process and respawns it — a working agent loses its
   *  in-flight turn, so that one case asks first (idle/exited don't). Only
   *  the pane header used to ask; the other paths restarted silently.
   *  Failures surface as a toast. */
  async requestRestart(id: Id): Promise<boolean> {
    if (!(await this.confirmRestart(id))) return false;
    try { await this.restartSession(id); return true; }
    catch (e) { toastError('Couldn’t restart', e); return false; }
  }

  /** The restart working-guard on its own, for callers that restart as part
   *  of a larger action (SessionView's "Save & restart"). True = go ahead. */
  async confirmRestart(id: Id): Promise<boolean> {
    // The same working-guard as archive/close: a busy plain shell restarts
    // without asking, an agent mid-turn asks (S14-301).
    if (!this.isAgentMidTurn(id)) return true;
    const name = this.getAnySession(id)?.title?.trim() || 'this session';
    return confirmer.ask(
      `“${name}” is working right now. Restarting stops its current turn and starts the agent again, resuming its saved conversation where it can.`,
      { title: 'Restart working session?', confirmLabel: 'Restart session', danger: true },
    );
  }

  private pendingEdits = new Map<string, symbol>();

  /** PATCH returns the entire row. Commit only the edited fields, preserving
   *  intervening status events, transient PTY fields and independent edits. */
  private async saveEdit(id: Id, field: 'title' | 'meta', request: Promise<Session>): Promise<Session> {
    const key = `${field}:${id}`;
    const edit = Symbol();
    this.pendingEdits.set(key, edit);
    try {
      const s = await request;
      if (this.pendingEdits.get(key) === edit) {
        const change = field === 'title' ? { title: s.title } : { meta: s.meta };
        this.recordListUpdate(id, change);
        this.patchSession(id, row => ({ ...row, ...change, ...(field === 'title' && s.meta?.title_source === 'user'
          ? {meta: {...row.meta, title_source: 'user'}} : {}) }));
      }
      return s;
    } finally {
      if (this.pendingEdits.get(key) === edit) this.pendingEdits.delete(key);
    }
  }

  async renameSession(id: Id, title: string): Promise<void> {
    await this.saveEdit(id, 'title', api.patch<Session>(`/sessions/${id}`, { title }));
  }

  readonly pendingModeRestart = new Set<Id>(); // Saved CLI flags take effect only on respawn.
  async updateSessionConfig(id: Id, metaPatch: Record<string, unknown>, opts?: { restartIfIdle?: boolean; toastTitle?: string }): Promise<RestartChoice> {
    const choice = await respawnChoice(this.getSession(id), this.statusMap[id], opts?.restartIfIdle !== false, confirmer); if (choice === 'cancel') return choice;
    const updated = await this.saveEdit(id, 'meta', api.patch<Session>(`/sessions/${id}`, { meta: metaPatch }));
    if ('interaction_mode' in metaPatch) this.pendingModeRestart.add(id);
    const st = this.statusMap[id] ?? updated.status;
    const canRespawn = choice === 'restart' && opts?.restartIfIdle !== false && !updated.archived && updated.kind === 'agent' && updated.provider !== 'shell';
    if (canRespawn && (st === 'running' || st === 'idle')) { await this.restartSession(id, { quiet: true }); if (opts?.toastTitle) toasts.info(opts.toastTitle); return 'restart'; }
    if (opts?.toastTitle) toasts.info('Settings saved', st === 'working' ? 'Restart after this turn to apply the change.' : 'The change applies on the next start.');
    return 'save';
  }

  /** Patch one session in whichever list holds it; a list without it (or an
   *  unchanged patch) keeps its identity, so nothing downstream re-runs. */
  private patchSession(id: Id, patch: (s: Session) => Session): void {
    const mine = patchSessionIn(this.sessions, id, patch);
    if (mine !== this.sessions) this.sessions = mine;
    const other = patchSessionIn(this.otherWsSessions, id, patch);
    if (other !== this.otherWsSessions) this.otherWsSessions = other;
    const archived = patchSessionIn(this.archivedSessions, id, patch);
    if (archived !== this.archivedSessions) this.archivedSessions = archived;
  }

  /** Drop an exited background row unless it came back to life or a tab,
   *  pane or in-flight fetch holds it (R2). */
  dropExitedBackground(id: Id): void {
    const s = this.sessionById.get(id);
    if (!s || isShownKind(s) || (this.statusMap[id] ?? s.status) !== 'exited') return;
    const held = { tabs: [...this.openTabs, ...this.pendingTabs.map((t) => t.id)], panes: layout.panes, ensuring: new Set(this.ensuring.keys()) };
    if (!canDropExited(id, held)) return;
    this.sessions = this.sessions.filter((x) => x.id !== id);
    this.pendingStatus.delete(id);
  }

  /** Queue a row stamp for {@link flushStatus} (next animation frame, or a
   *  100 ms timer when frames are paused — a hidden window). */
  private queueStatus(id: Id, patch: StatusPatch): void {
    this.pendingStatus.set(id, patch);
    if (this.statusFlushTimer != null) return;
    const flush = () => this.flushStatus();
    this.statusFlushTimer = setTimeout(flush, 100);
    if (typeof requestAnimationFrame === 'function') this.statusFlushRaf = requestAnimationFrame(flush);
  }

  /** Apply every queued `session_status` stamp to both lists in one write. */
  flushStatus(): void {
    if (this.statusFlushTimer != null) clearTimeout(this.statusFlushTimer);
    if (this.statusFlushRaf != null && typeof cancelAnimationFrame === 'function') cancelAnimationFrame(this.statusFlushRaf);
    this.statusFlushTimer = null;
    this.statusFlushRaf = null;
    if (this.pendingStatus.size === 0) return;
    const pending = this.pendingStatus;
    this.pendingStatus = new Map();
    const mine = applyStatusPatches(this.sessions, pending);
    if (mine !== this.sessions) this.sessions = mine;
    const other = applyStatusPatches(this.otherWsSessions, pending);
    if (other !== this.otherWsSessions) this.otherWsSessions = other;
  }

  /** Event-bus feed (WS /ws/events). */
  applyEvent(ev: OttoEvent): void {
    switch (ev.type) {
      case 'session_archive_changed': {
        this.applyArchiveState(ev.session);
        break;
      }
      case 'session_attention': {
        const id = ev.session_id;
        if (ev.reason === 'prompt_open' || ev.reason === 'prompt_closed') {
          const waiting = ev.reason === 'prompt_open';
          this.recordListUpdate(id, { prompt_waiting: waiting });
          if (waiting) this.attention.setPrompt(id, true);
          else this.attention.resolve(id);
          this.patchSession(id, s => ({ ...s, prompt_waiting: waiting }));
        } else if (ev.reason === 'prompt') {
          this.markNeedsYou(id);
        } else if (this.needsYou[id] && !this.attention.isPrompting(id)) {
          this.clearNeedsYou(id);
        }
        break;
      }
      case 'session_status': {
        // Unread dot: a background tab's session just finished a stretch of
        // work (working → idle/exited) while the user was looking elsewhere.
        const prevStatus = this.statusMap[ev.session_id];
        if (
          prevStatus === 'working' &&
          (ev.status === 'idle' || ev.status === 'exited') &&
          !(ev.session_id in this.takeovers) &&
          !this.watching(ev.session_id) &&
          (this.openTabs.includes(ev.session_id) || Boolean(this.sessionById.get(ev.session_id) && inThreadsScope(this.sessionById.get(ev.session_id)!, this.sessionById)))
        ) {
          this.unread = { ...this.unread, [ev.session_id]: true };
        }
        this.statusMap[ev.session_id] = ev.status;
        // The daemon stamps `last_active_at` on every status write; mirror it so
        // the idle "suspends in N" countdown starts from THIS transition instead
        // of whatever the row said when the list loaded (a session that just
        // went working → idle showed "37m idle · suspending…").
        // Coalesced (R6): one `sessions` write per frame for a burst.
        const at = new Date().toISOString();
        this.recordListUpdate(ev.session_id, {
          status: ev.status, last_active_at: at, ...(ev.status === 'idle' ? {} : { prompt_waiting: false }),
        });
        this.queueStatus(ev.session_id, { status: ev.status, at });
        // Resolving, restarting or leaving the process ends any active prompt.
        if (ev.status !== 'idle') {
          if (this.attention.isPrompting(ev.session_id)) this.patchSession(ev.session_id, s => ({ ...s, prompt_waiting: false }));
          this.attention.resolve(ev.session_id);
        }
        // R11: a finished workflow STEP session (PTY suspended → reconnectable, or
        // exited) no longer needs a tab. Auto-close it to declutter — but KEEP the
        // session (closeTab never deletes; the run detail's "Open session" reopens
        // it) — and never yank the tab the user is actively viewing.
        if (ev.status === 'reconnectable' || ev.status === 'exited') {
          const s = this.sessionById.get(ev.session_id);
          if (
            s?.meta?.source === 'workflow' &&
            ev.session_id !== this.activeSessionId &&
            this.openTabs.includes(ev.session_id)
          ) {
            this.closeTab(ev.session_id);
          }
        }
        // R2: a background row this document picked up live (a review agent,
        // a PR draft) leaves the list once it has exited — they used to pile
        // up until the next refresh. After a grace period: a PR / commit
        // draft dialog keeps showing its agent until the POST hands it the id.
        if (ev.status === 'exited') {
          const s = this.sessionById.get(ev.session_id);
          if (s && !isShownKind(s)) {
            const id = s.id;
            const selection = this.selectionGeneration;
            setTimeout(() => {
              if (selection === this.selectionGeneration) this.dropExitedBackground(id);
            }, EXITED_BACKGROUND_GRACE_MS);
          }
        }
        break;
      }
      case 'session_created':
        this.rememberCreated(ev.session, true);
        break;
      case 'session_meta_updated': {
        this.recordListUpdate(ev.session_id, { meta: ev.meta });
        this.patchSession(ev.session_id, (s) => ({ ...s, meta: ev.meta }));
        break;
      }
      case 'session_renamed': {
        this.recordListUpdate(ev.session_id, { title: ev.title });
        this.patchSession(ev.session_id, (s) => (s.title === ev.title ? s : { ...s, title: ev.title }));
        break;
      }
      case 'session_removed':
        this.sessionRemoved(ev.session_id);
        break;
      case 'notice': {
        // The side-by-side pane gets the same event stream: the main window
        // toasts it once.
        if (isEmbedded) break;
        const level = ev.level === 'error' ? 'error' : ev.level === 'warn' ? 'warn' : 'info';
        toasts.push(level, ev.title, ev.body);
        break;
      }
    }
  }

  async attachIssue(sessionId: Id, issue: AttachedIssue): Promise<void> {
    await this.updateSessionMeta(sessionId, { issue });
  }

  async detachIssue(sessionId: Id): Promise<void> {
    await this.updateSessionMeta(sessionId, { issue: null });
  }

  async attachProductStory(sessionId: Id, storyId: Id): Promise<void> {
    await this.saveEdit(sessionId, 'meta', api.post<Session>(`/sessions/${sessionId}/attach-product`, { story_id: storyId }));
  }

  /** Shallow-merge session metadata. Launch-time options apply on the next restart. */
  async updateSessionMeta(sessionId: Id, patch: Record<string, unknown>): Promise<void> {
    await this.saveEdit(sessionId, 'meta', api.patch<Session>(`/sessions/${sessionId}`, { meta: patch }));
  }

  private settingsWrites = new Map<Id, Promise<void>>();

  /** Atomic key patches preserve other windows' settings. Serialize this
   *  document's writes so a delayed response cannot roll its cache backward. */
  patchSettings(wsId: Id, patch: Partial<WorkspaceSettings>): Promise<void> {
    const token = getToken();
    const previous = this.settingsWrites.get(wsId) ?? Promise.resolve();
    const write = previous.catch(() => {}).then(async () => {
      if (token !== getToken()) throw new Error('Identity changed; retry saving workspace settings.');
      const updated = await api.patch<Workspace>(`/workspaces/${wsId}`, { settings_patch: patch });
      if (token !== getToken()) return;
      this.workspaces = this.workspaces.map(w => w.id === updated.id ? { ...w, settings: updated.settings } : w);
    });
    this.settingsWrites.set(wsId, write);
    const cleanup = () => { if (this.settingsWrites.get(wsId) === write) this.settingsWrites.delete(wsId); };
    void write.then(cleanup, cleanup);
    return write;
  }

  /** Save only notes; other settings are merged atomically by the daemon. */
  async saveNotes(notes: string, wsId: Id | null = this.currentId): Promise<void> {
    if (!wsId) return;
    await this.patchSettings(wsId, { notes });
  }

  /** Set this workspace's default agent CLI. '' clears it (use the global
   *  default). Shallow-merges into the workspace settings JSON. */
  async saveDefaultAgent(provider: string): Promise<void> {
    if (!this.currentId || !this.current) return;
    await this.patchSettings(this.currentId, { default_provider: provider });
  }
}

export const ws = new WorkspaceStore();
