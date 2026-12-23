import { api } from '../../lib/api/client'; import { safeJsonParseObject } from '../../lib/safeJson';
import { onLive } from '../../lib/live';
import { winKey } from '../../lib/win';
import { worktreeProjects } from './worktreeProjects.svelte';
import { router } from '../../lib/router.svelte';
import type { OpenFileRequest } from '../../lib/stores/openfile.svelte';
import { ws } from '../../lib/stores/workspace.svelte';
import { toasts } from '../../lib/toast.svelte';
import { toastError } from '../../lib/toastError';
import type { Session, TrailEvent } from '../../lib/api/types';
import { needsProject, projectFolder } from './projectFolder';
import { threadsChrome } from './threadsChrome.svelte';
import { offerUndo } from './threadUndo';
import { threadMeta } from './threadMeta.svelte';
import type { McpDbActivity, OpenFileTab, PeerTimelineItem, PersistedThreadsPrefs, ProjectScript, ThreadsInspectorTab, ThreadsLayoutMode, WorkspaceFileTabs } from './threadsStoreTypes';
export type { McpDbActivity, OpenFileTab, PeerTimelineItem, ProjectScript, ThreadsInspectorTab, ThreadsLayoutMode, WorkspaceFileTabs };

const THREADS_STORAGE_KEY = winKey('otto_threads_v1');
const MAX_PANES = 4;
const MAX_MCP_ACTIVITIES = 60;
const MAX_PEER_EVENTS = 80;
const clampSplitRatio = (pct: number): number => Math.max(25, Math.min(75, Math.round(pct)));
function readThreadsPrefs(): PersistedThreadsPrefs {
  if (typeof localStorage === 'undefined') return {};
  try { return safeJsonParseObject<PersistedThreadsPrefs>(localStorage.getItem(THREADS_STORAGE_KEY), {}); } catch { return {}; }
}

class ThreadsStore {
  /** This browser's old local pins / History, kept only until `migrateLocal` moves them. */
  private legacyPins: string[] = [];
  private legacyHistory: string[] = [];
  inbox: PersistedThreadsPrefs['inbox'];
  paneIds = $state.raw<string[]>([]);
  focusedSessionId = $state<string | null>(null);
  layoutMode = $state<ThreadsLayoutMode>('single');
  newDraftMode = $state(false);
  /** Monotonic counter bumped by explicit `startNewThread()` calls so phones
   *  distinguish a deliberate `+` tap from the automatic empty-pane fallback. */
  draftRequestSeq = $state(0);
  draftWorkspaceId = $state<string | null>(null);
  draftCwd = $state<string | null>(null);
  /** Text the stage's composer opens with ("Continue with this answer"), taken once. */
  draftText = $state<string | null>(null);
  sidebarOpen = $state(true);
  inspectorOpen = $state(false);
  /** Desktop preference stays separate from a phone/tablet's temporary sheet. */
  inspectorCompact = $state(false);
  inspectorOverlayOpen = $state(false);
  get inspectorVisible(): boolean {
    return this.inspectorCompact ? this.inspectorOverlayOpen : this.inspectorOpen;
  }
  setInspectorCompact(compact: boolean, reading = false): void {
    if (this.inspectorCompact === compact) return;
    const carry = reading && this.inspectorVisible;
    this.inspectorCompact = compact;
    this.inspectorOverlayOpen = compact && carry;
    if (!compact && carry) this.inspectorOpen = true;
  }
  setInspectorOpen(open: boolean): void {
    if (this.inspectorCompact) this.inspectorOverlayOpen = open;
    else if (this.inspectorOpen !== open) {
      this.inspectorOpen = open;
      this.save(); // Escape and the panel launcher bypass toggleInspector().
    }
  }

  inspectorTab = $state<ThreadsInspectorTab>('changes');
  changesFocus = $state<string | null>(null); // a file Changes shows first (a turn's changes card); cleared once shown
  /** Bumped to bring Thread details' "Agents & tasks" into view. */
  agentsTasksReveal = $state(0);
  showAgentsTasks(): void {
    this.setInspectorTab('tasks');
    this.agentsTasksReveal += 1;
  }
  collapseNav = $state(true);
  openFilesByWorkspace = $state<Record<string, WorkspaceFileTabs>>({});
  /** Sidebar project filter — several at once (T3 0.1.6); empty = all projects. */
  projectFilters = $state.raw<string[]>([]);
  /** Project folders added from the sidebar's "Add project" before they have a thread. */
  extraProjects = $state.raw<string[]>([]);
  scriptsByProject = $state<Record<string, ProjectScript[]>>({});
  private savedProjectGrouping = $state(false);
  get groupByProject(): boolean { return threadsChrome.projectGroupingOverride ?? this.savedProjectGrouping; }
  /** Persisted sidebar search, fold states, and Split divider ratio. */
  sidebarSearch = $state('');
  historyExpanded = $state(false);
  workingExpanded = $state(true);
  foldedFamilies = $state<Record<string, boolean>>({});
  splitRatio = $state(50);
  /** Projects pinned to the top of the sidebar (T3 0.1.6 "pin favorite projects"). */
  pinnedProjects = $state.raw<string[]>([]);
  /** Folder of the last thread started here — the next draft opens on it. */
  lastProject = $state<string | null>(null);
  /** Folder the new-thread stage targets (feeds the project card + inspector). */
  stageCwd = $state<string | null>(null);
  /** Pane ids whose terminal drawer is open (driven by the top bar + pane menu). */
  terminalOpen = $state<Record<string, boolean>>({});
  /** A `/btw` question waiting for the side-chat panel to start it. */
  sideAsk = $state<{ mainId: string; question: string } | null>(null);
  /** Bumped to ask a pane to open its conversation search. */
  searchRequest = $state<{ id: string; n: number } | null>(null);

  peerEvents = $state.raw<PeerTimelineItem[]>([]);
  mcpActivities = $state.raw<McpDbActivity[]>([]);

  private liveRefs = 0;
  private stopLive: (() => void) | null = null;
  private seededTrailWs: string | null = null;
  private saveTimer: ReturnType<typeof setTimeout> | null = null;
  private saveFlushHooked = false;
  /** O(1) index of non-archived thread terminal drawers (`meta.terminal_of -> Session`). */
  private terminalByThread = $derived.by((): Record<string, Session> => {
    const out: Record<string, Session> = {}, list = ws.sessions;
    if (!Array.isArray(list)) return out;
    for (let i = 0; i < list.length; i++) {
      const s = list[i], of = s.meta?.terminal_of;
      if (!s.archived && typeof of === 'string' && of) out[of] = s;
    }
    return out;
  });
  terminalOf(paneId: string): Session | null { return this.terminalByThread[paneId] ?? null; }

  constructor() {
    const p = readThreadsPrefs();
    this.inbox = p.inbox;
    if (Array.isArray(p.pinnedIds)) this.legacyPins = p.pinnedIds.filter((x): x is string => typeof x === 'string');
    if (Array.isArray(p.settledIds)) this.legacyHistory = p.settledIds.filter((x): x is string => typeof x === 'string');
    if (Array.isArray(p.paneIds)) {
      this.paneIds = p.paneIds.filter((x): x is string => typeof x === 'string').slice(0, MAX_PANES);
    }
    if (typeof p.focusedSessionId === 'string') this.focusedSessionId = p.focusedSessionId;
    if (p.layoutMode === 'single' || p.layoutMode === 'split' || p.layoutMode === 'grid') {
      this.layoutMode = p.layoutMode;
    }
    if (typeof p.sidebarOpen === 'boolean') this.sidebarOpen = p.sidebarOpen;
    if (typeof p.rightOpen === 'boolean') this.inspectorOpen = p.rightOpen;
    if (typeof p.collapseNav === 'boolean') this.collapseNav = p.collapseNav;
    if (
      p.inspectorTab === 'files' ||
      p.inspectorTab === 'changes' ||
      p.inspectorTab === 'side' ||
      p.inspectorTab === 'pr' ||
      p.inspectorTab === 'browser' || p.inspectorTab === 'connections' || p.inspectorTab === 'tasks' || p.inspectorTab === 'more'
    ) {
      this.inspectorTab = p.inspectorTab;
    }
    if (p.openFilesByWorkspace && typeof p.openFilesByWorkspace === 'object') {
      this.openFilesByWorkspace = p.openFilesByWorkspace;
    }
    if (Array.isArray(p.extraProjects)) {
      this.extraProjects = p.extraProjects.filter((x): x is string => typeof x === 'string');
    }
    if (Array.isArray(p.pinnedProjects)) {
      this.pinnedProjects = p.pinnedProjects.filter((x): x is string => typeof x === 'string');
    }
    if (typeof p.lastProject === 'string') this.lastProject = p.lastProject;
    if (typeof p.groupByProject === 'boolean') this.savedProjectGrouping = p.groupByProject;
    if (p.scriptsByProject && typeof p.scriptsByProject === 'object') {
      this.scriptsByProject = p.scriptsByProject;
    }
    if (typeof p.sidebarSearch === 'string') this.sidebarSearch = p.sidebarSearch;
    if (typeof p.historyExpanded === 'boolean') this.historyExpanded = p.historyExpanded;
    if (typeof p.workingExpanded === 'boolean') this.workingExpanded = p.workingExpanded;
    if (p.foldedFamilies && typeof p.foldedFamilies === 'object') {
      const clean: Record<string, boolean> = {};
      for (const [k, v] of Object.entries(p.foldedFamilies)) if (typeof v === 'boolean') clean[k] = v;
      this.foldedFamilies = clean;
    }
    if (typeof p.splitRatio === 'number' && Number.isFinite(p.splitRatio)) {
      this.splitRatio = clampSplitRatio(p.splitRatio);
    }
    ws.activeThreadId = this.focusedSessionId;
  }

  setSidebarSearch(q: string): void { this.sidebarSearch = q; this.save(); }
  setHistoryExpanded(on: boolean): void { this.historyExpanded = on; this.save(); }
  setWorkingExpanded(on: boolean): void { this.workingExpanded = on; this.save(); }
  setFoldedFamily(id: string, folded: boolean): void { this.foldedFamilies = { ...this.foldedFamilies, [id]: folded }; this.save(); }
  setSplitRatio(pct: number): void { this.splitRatio = clampSplitRatio(pct); this.save(); }

  save(): void {
    ws.activeThreadId = this.newDraftMode ? null : this.focusedSessionId;
    if (typeof localStorage === 'undefined') return;
    // Debounce localStorage JSON.stringify by 250ms in browsers; flush on pagehide/beforeunload.
    if (typeof window !== 'undefined' && typeof setTimeout === 'function') {
      if (!this.saveFlushHooked && typeof window.addEventListener === 'function') {
        this.saveFlushHooked = true;
        const onLeave = (): void => this.flushSave();
        window.addEventListener('pagehide', onLeave);
        window.addEventListener('beforeunload', onLeave);
      }
      if (this.saveTimer !== null) clearTimeout(this.saveTimer);
      this.saveTimer = setTimeout(() => { this.saveTimer = null; this.writePrefsNow(); }, 250);
      return;
    }
    this.writePrefsNow();
  }
  flushSave(): void {
    if (this.saveTimer !== null) { clearTimeout(this.saveTimer); this.saveTimer = null; this.writePrefsNow(); }
  }
  private writePrefsNow(): void {
    if (typeof localStorage === 'undefined') return;
    try {
      const payload: PersistedThreadsPrefs = {
        ...(this.legacyPins.length || this.legacyHistory.length ? { pinnedIds: this.legacyPins, settledIds: this.legacyHistory } : {}),
        inbox: this.inbox, paneIds: this.paneIds, focusedSessionId: this.focusedSessionId, layoutMode: this.layoutMode,
        sidebarOpen: this.sidebarOpen, rightOpen: this.inspectorOpen, collapseNav: this.collapseNav,
        inspectorTab: this.inspectorTab, openFilesByWorkspace: this.openFilesByWorkspace,
        extraProjects: this.extraProjects, scriptsByProject: this.scriptsByProject, pinnedProjects: this.pinnedProjects,
        lastProject: this.lastProject, groupByProject: this.savedProjectGrouping, sidebarSearch: this.sidebarSearch,
        historyExpanded: this.historyExpanded, workingExpanded: this.workingExpanded,
        foldedFamilies: this.foldedFamilies, splitRatio: this.splitRatio,
      };
      localStorage.setItem(THREADS_STORAGE_KEY, JSON.stringify(payload));
    } catch { /* ignore quota / private mode */ }
  }

  /** Subscribe to live cross-session messages and MCP DB query telemetry while Threads is mounted. */
  mountLive(): () => void {
    this.liveRefs++;
    if (!this.stopLive) {
      this.stopLive = onLive(['trail_appended', 'db_mcp_activity'], (ev) => {
        if (ev.type === 'trail_appended') {
          this.ingestTrailEntry((ev as unknown as { event?: TrailEvent }).event);
        } else if (ev.type === 'db_mcp_activity') {
          this.ingestMcpActivity(ev as unknown as Record<string, unknown>);
        }
      });
    }
    return () => {
      this.liveRefs = Math.max(0, this.liveRefs - 1);
      if (this.liveRefs === 0 && this.stopLive) {
        this.stopLive();
        this.stopLive = null;
      }
    };
  }

  /** Seed recent cross-session messages from already-loaded per-session trail state once per workspace. */
  async seedWorkspaceTrail(workspaceId: string | null): Promise<void> {
    if (!workspaceId || this.seededTrailWs === workspaceId) return;
    this.seededTrailWs = workspaceId;
    try {
      const { activity } = await import('../../lib/stores/activity.svelte');
      const sessions = Array.isArray(ws.sessions)
        ? ws.sessions.filter((s) => s.workspace_id === workspaceId)
        : [];
      const entries: TrailEvent[] = [];
      for (let i = 0; i < sessions.length; i++) {
        const list = activity.trail(sessions[i].id);
        for (let j = 0; j < list.length; j++) {
          entries.push(list[j]);
        }
      }
      entries.sort((a, b) => (a.ts < b.ts ? -1 : a.ts > b.ts ? 1 : 0));
      for (let i = 0; i < entries.length; i++) {
        this.ingestTrailEntry(entries[i]);
      }
    } catch {
      /* activity store unavailable in isolated unit harnesses */
    }
  }

  private ingestTrailEntry(entry: TrailEvent | undefined): void {
    if (!entry) return;
    const rawKind = String(entry.kind);
    const det = (entry.detail && typeof entry.detail === 'object' ? entry.detail : {}) as Record<string, unknown>;
    const isBroadcast = rawKind === 'broadcast' || det.broadcast === true || /^\[Broadcast/i.test(entry.summary);
    const isPeerMsg =
      isBroadcast ||
      rawKind === 'message' ||
      typeof det.sender === 'string' ||
      typeof det.from_session_id === 'string' ||
      /^\[(Message from|From )/i.test(entry.summary);
    if (!isPeerMsg) return;

    const itemId = `trail-${entry.id}`;
    if (this.peerEvents.some((x) => x.id === itemId)) return;
    const fromId = typeof det.from_session_id === 'string' ? det.from_session_id : null;
    const senderLabel =
      typeof det.sender === 'string' && det.sender.trim() !== ''
        ? det.sender
        : fromId
          ? (ws.getSession(fromId)?.title ?? 'Another thread')
          : 'Operator';
    const toTitle = isBroadcast
      ? 'All active threads'
      : entry.session_id
        ? (ws.getSession(entry.session_id)?.title ?? 'Thread')
        : 'Thread';
    const item: PeerTimelineItem = {
      id: itemId,
      ts: entry.ts,
      kind: isBroadcast ? 'broadcast' : 'message',
      fromSessionId: fromId,
      fromTitle: senderLabel,
      toSessionId: entry.session_id || null,
      toTitle,
      summary: entry.summary,
    };
    const base = this.peerEvents.filter(
      (x) =>
        !(
          x.id.startsWith('local-') &&
          x.kind === item.kind &&
          x.toSessionId === item.toSessionId &&
          Math.abs(Date.now() - Date.parse(x.ts)) < 5000
        ),
    );
    if (fromId === null) {
      const localMatch = this.peerEvents.find(
        (x) => x.id.startsWith('local-') && x.kind === item.kind && x.toSessionId === item.toSessionId,
      );
      if (localMatch?.fromSessionId) item.fromSessionId = localMatch.fromSessionId;
    }
    this.peerEvents = [item, ...base].slice(0, MAX_PEER_EVENTS);
  }

  private ingestMcpActivity(raw: Record<string, unknown>): void {
    const id = typeof raw.activity_id === 'string' ? raw.activity_id : `mcp-${Date.now()}-${Math.random()}`;
    const item: McpDbActivity = {
      activity_id: id,
      connection_id: typeof raw.connection_id === 'string' ? raw.connection_id : null,
      session_id: typeof raw.session_id === 'string' ? raw.session_id : null,
      session_title: typeof raw.session_title === 'string' ? raw.session_title : null,
      tool: typeof raw.tool === 'string' ? raw.tool : 'db.query',
      sql: typeof raw.sql === 'string' ? raw.sql : typeof raw.query === 'string' ? raw.query : '',
      status: typeof raw.status === 'string' ? raw.status : 'ok',
      row_count: typeof raw.row_count === 'number' ? raw.row_count : null,
      duration_ms: typeof raw.duration_ms === 'number' ? raw.duration_ms : null,
      columns: Array.isArray(raw.columns) ? raw.columns.map(String) : undefined,
      rows_preview: Array.isArray(raw.rows_preview) ? (raw.rows_preview as unknown[][]) : undefined,
      error: typeof raw.error === 'string' ? raw.error : null,
      ts: typeof raw.ts === 'string' ? raw.ts : new Date().toISOString(),
    };
    const idx = this.mcpActivities.findIndex((x) => x.activity_id === id);
    if (idx >= 0) {
      const next = [...this.mcpActivities];
      next[idx] = { ...next[idx], ...item };
      this.mcpActivities = next;
    } else {
      this.mcpActivities = [item, ...this.mcpActivities].slice(0, MAX_MCP_ACTIVITIES);
    }
  }

  // Pins and History live on the thread (`threadMeta`: every device agrees).
  isPinned(id: string): boolean {
    return threadMeta.pinned(id);
  }

  /** Pin / unpin at once, with an Undo notice (threadUndo.ts); a failed write
   *  rolls back with the error toast and offers no Undo. */
  togglePin(id: string): void {
    const was = this.isPinned(id);
    void threadMeta.write(id, { thread_pinned: was ? null : true }).then((ok) => {
      if (ok) offerUndo(was ? 'Unpinned' : 'Pinned', () => void threadMeta.write(id, { thread_pinned: was ? true : null }));
    });
  }

  isSettled(id: string): boolean { return threadMeta.history(id); }

  /** Move to History / back at once, with an Undo notice (threadUndo.ts). */
  toggleSettle(id: string): void {
    const was = this.isSettled(id);
    void threadMeta.write(id, { thread_history: was ? null : true }).then((ok) => {
      if (ok) offerUndo(was ? 'Moved back to Active' : 'Moved to History', () => void threadMeta.write(id, { thread_history: was ? true : null }));
    });
  }

  unsettle(id: string): void { if (this.isSettled(id)) void threadMeta.write(id, { thread_history: null }); }

  /** Once: this browser's old local pins / History onto the threads. */
  async migrateLocal(): Promise<void> {
    const left = await threadMeta.migrate(this.legacyPins, this.legacyHistory);
    if (!left || (left.pins.length === this.legacyPins.length && left.history.length === this.legacyHistory.length)) return;
    this.legacyPins = left.pins;
    this.legacyHistory = left.history;
    this.save();
  }

  focusPane(id: string, syncRoute = true): void {
    threadsChrome.stageView = null; // picking a thread leaves the PR view
    if (threadsChrome.zoomedPaneId && threadsChrome.zoomedPaneId !== id) {
      threadsChrome.zoomedPaneId = this.paneIds.includes(id) ? id : null;
    }
    this.focusedSessionId = id;
    this.newDraftMode = false;
    ws.activeThreadId = id;
    threadMeta.markSeen(id);
    ws.clearNeedsYou(id);
    if (ws.unread[id]) {
      const next = { ...ws.unread };
      delete next[id];
      ws.unread = next;
    }
    this.save();
    if (syncRoute && router.module === 'threads' && router.parts[1] !== id) {
      router.replace(`threads/${id}`);
    }
  }

  selectThread(id: string, opts: { split?: boolean; syncRoute?: boolean } = {}): void {
    if (opts.split) {
      this.openBeside(id, opts.syncRoute ?? true);
      return;
    }
    this.newDraftMode = false;
    if (this.paneIds.includes(id)) {
      this.focusPane(id, opts.syncRoute ?? true);
      return;
    }
    if (this.layoutMode === 'single' || this.paneIds.length <= 1) {
      this.paneIds = [id];
      this.layoutMode = 'single';
    } else {
      const targetIdx = this.focusedSessionId ? this.paneIds.indexOf(this.focusedSessionId) : -1;
      const next = [...this.paneIds];
      if (targetIdx >= 0) next[targetIdx] = id;
      else next[0] = id;
      this.paneIds = next;
    }
    this.focusPane(id, opts.syncRoute ?? true);
  }

  openBeside(id: string, syncRoute = true): void {
    threadsChrome.zoomedPaneId = null;
    this.newDraftMode = false;
    if (this.paneIds.includes(id)) {
      if (this.paneIds.length === 2) this.layoutMode = 'split';
      else if (this.paneIds.length >= 3) this.layoutMode = 'grid';
      this.focusPane(id, syncRoute);
      return;
    }
    let next = [...this.paneIds, id];
    if (next.length > MAX_PANES) {
      // Keep focused pane and replace the oldest unfocused slot.
      const dropIdx = next.findIndex((p) => p !== this.focusedSessionId && p !== id);
      if (dropIdx >= 0) next.splice(dropIdx, 1);
      else next = next.slice(-MAX_PANES);
    }
    this.paneIds = next;
    this.layoutMode = next.length <= 1 ? 'single' : next.length === 2 ? 'split' : 'grid';
    this.focusPane(id, syncRoute);
  }

  /** `ids` (≤ 4) side by side, the first focused: a child and its parent, a council. */
  openGroup(ids: readonly string[]): void {
    const unique = [...new Set(ids)].slice(0, MAX_PANES);
    if (!unique.length) return;
    threadsChrome.zoomedPaneId = null;
    this.newDraftMode = false;
    this.paneIds = unique;
    this.layoutMode = unique.length === 1 ? 'single' : unique.length === 2 ? 'split' : 'grid';
    this.focusPane(unique[0], true);
  }

  closePane(id: string): void {
    const next = this.paneIds.filter((x) => x !== id);
    this.paneIds = next;
    if (threadsChrome.zoomedPaneId === id || next.length <= 1) threadsChrome.zoomedPaneId = null;
    if (next.length === 0) {
      this.focusedSessionId = null;
      this.layoutMode = 'single';
      this.newDraftMode = true;
      if (router.module === 'threads') router.replace('threads');
    } else {
      this.layoutMode = next.length === 1 ? 'single' : next.length === 2 ? 'split' : 'grid';
      const nextFocus = this.focusedSessionId === id ? next[next.length - 1] : (this.focusedSessionId ?? next[0]);
      this.focusPane(nextFocus, true);
    }
    this.save();
  }

  swapPanes(a: string, b: string): void {
    if (a === b) return;
    const i = this.paneIds.indexOf(a);
    const j = this.paneIds.indexOf(b);
    if (i < 0 || j < 0) return;
    const next = [...this.paneIds];
    next[i] = b;
    next[j] = a;
    this.paneIds = next;
    this.save();
  }

  setLayout(mode: ThreadsLayoutMode, candidateIds: readonly string[] = []): void {
    threadsChrome.zoomedPaneId = null;
    this.layoutMode = mode;
    this.newDraftMode = false;
    if (mode === 'single' && this.paneIds.length > 1) {
      const keep = this.focusedSessionId && this.paneIds.includes(this.focusedSessionId) ? this.focusedSessionId : this.paneIds[0];
      this.paneIds = [keep];
      this.focusedSessionId = keep;
    } else if (mode === 'split') {
      if (this.paneIds.length > 2) {
        const keepFirst = this.focusedSessionId && this.paneIds.includes(this.focusedSessionId) ? this.focusedSessionId : this.paneIds[0];
        const second = this.paneIds.find((x) => x !== keepFirst) ?? keepFirst;
        this.paneIds = keepFirst === second ? [keepFirst] : [keepFirst, second];
      } else if (this.paneIds.length === 1) {
        const extra = candidateIds.find((id) => !this.paneIds.includes(id));
        if (extra) this.paneIds = [this.paneIds[0], extra];
      }
    } else if (mode === 'grid' && this.paneIds.length < 3) {
      const next = [...this.paneIds], seen = new Set(next);
      for (const id of candidateIds) {
        if (next.length >= 3) break;
        if (!seen.has(id)) { seen.add(id); next.push(id); }
      }
      this.paneIds = next;
    }
    this.save();
  }

  startNewThread(opts: { workspaceId?: string | null; cwd?: string | null; draft?: string } = {}): void {
    if (needsProject(opts.cwd)) return void projectFolder(opts.cwd).then((cwd) => this.startNewThread({ ...opts, cwd }));
    threadsChrome.stageView = null;
    this.draftText = opts.draft ?? null;
    this.draftWorkspaceId = opts.workspaceId ?? null;
    this.draftCwd = opts.cwd ?? null;
    this.newDraftMode = true;
    this.draftRequestSeq += 1;
  }

  // ── Pane chrome driven from the top bar (T3-style panel toggles) ──────────

  isTerminalOpen(id: string | null): boolean {
    return !!id && this.terminalOpen[id] === true;
  }

  toggleTerminal(id: string | null): void {
    if (!id) return;
    this.terminalOpen = { ...this.terminalOpen, [id]: !this.terminalOpen[id] };
  }

  /** Open the right panel's side chat for `mainId`, optionally asking `question`. */
  openSideChat(mainId: string, question = ''): void {
    if (question.trim()) this.sideAsk = { mainId, question: question.trim() };
    this.inspectorTab = 'side';
    this.setInspectorOpen(true);
    this.save();
  }

  requestSearch(id: string): void {
    this.searchRequest = { id, n: (this.searchRequest?.n ?? 0) + 1 };
  }

  // ── Projects + project scripts (UI-only, persisted with the prefs) ────────

  addProject(path: string): void {
    const p = path.trim().replace(/\/+$/, '');
    if (!p) return;
    if (!this.extraProjects.includes(p)) this.extraProjects = [p, ...this.extraProjects];
    this.save();
  }

  removeProject(path: string): void {
    this.extraProjects = this.extraProjects.filter((x) => x !== path);
    this.save();
  }

  toggleProjectFilter(key: string): void {
    this.projectFilters = this.projectFilters.includes(key)
      ? this.projectFilters.filter((k) => k !== key)
      : [...this.projectFilters, key];
  }

  inProjectFilter(cwd: string | null | undefined): boolean {
    if (this.projectFilters.length === 0) return true;
    const c = worktreeProjects.root(cwd);
    return this.projectFilters.some((k) => c === k || c.startsWith(`${k}/`));
  }

  setGroupByProject(on: boolean): void {
    this.savedProjectGrouping = on;
    threadsChrome.projectGroupingOverride = null;
    this.save();
  }

  isProjectPinned(path: string): boolean {
    return this.pinnedProjects.includes(path);
  }

  toggleProjectPin(path: string): void {
    this.pinnedProjects = this.pinnedProjects.includes(path)
      ? this.pinnedProjects.filter((x) => x !== path)
      : [...this.pinnedProjects, path];
    this.save();
  }

  rememberProject(path: string | null): void {
    const p = (path ?? '').trim().replace(/\/+$/, '') || null;
    if (p === this.lastProject) return;
    this.lastProject = p;
    this.save();
  }

  scriptsFor(project: string | null): ProjectScript[] {
    return project ? (this.scriptsByProject[worktreeProjects.root(project)] ?? []) : [];
  }

  addScript(project: string, script: ProjectScript): void {
    const list = this.scriptsFor(project).filter((s) => s.name !== script.name);
    this.scriptsByProject = { ...this.scriptsByProject, [worktreeProjects.root(project)]: [...list, script] };
    this.save();
  }

  removeScript(project: string, name: string): void {
    const list = this.scriptsFor(project).filter((s) => s.name !== name);
    const next = { ...this.scriptsByProject };
    const key = worktreeProjects.root(project);
    if (list.length > 0) next[key] = list;
    else delete next[key];
    this.scriptsByProject = next;
    this.save();
  }

  setCollapseNav(on: boolean): void {
    if (this.collapseNav === on) return;
    this.collapseNav = on;
    this.save();
  }

  toggleSidebar(): void {
    this.sidebarOpen = !this.sidebarOpen;
    this.save();
  }

  toggleInspector(tab?: ThreadsInspectorTab): void {
    if (tab) {
      if (this.inspectorVisible && this.inspectorTab === tab) {
        this.setInspectorOpen(false);
      } else {
        this.inspectorTab = tab;
        this.setInspectorOpen(true);
      }
    } else {
      this.setInspectorOpen(!this.inspectorVisible);
    }
    this.save();
  }

  /** Out of one of the panel's More views, back to their list. */
  leaveInspectorTab(tab: ThreadsInspectorTab): void { if (this.inspectorTab === tab) this.inspectorTab = 'more'; }

  setInspectorTab(tab: ThreadsInspectorTab): void {
    this.inspectorTab = tab;
    this.setInspectorOpen(true);
    this.save();
  }

  // ── PandaCode-style Workspace File Tabs ─────────────────────────────────────

  fileState(wsKey: string): WorkspaceFileTabs {
    return this.openFilesByWorkspace[wsKey] ?? { tabs: [], activeFilePath: null };
  }

  openFileTab(wsKey: string, path: string, opts: { line?: number | null; col?: number | null; pin?: boolean } = {}): void {
    const cur = this.fileState(wsKey);
    const existingIdx = cur.tabs.findIndex((t) => t.path === path);
    const tabs = [...cur.tabs];
    if (existingIdx >= 0) {
      // The tab object also owns its reading positions. A plain reference
      // focuses that same reader. Only a precise location requests a jump.
      const tab = tabs[existingIdx];
      if (opts.line != null) {
        tabs[existingIdx] = { ...tab, line: opts.line, col: opts.col, source: true, pinned: opts.pin || tab.pinned };
      } else if (opts.pin) tab.pinned = true;
    } else if (opts.pin) {
      tabs.push({ path, line: opts.line ?? null, col: opts.col, pinned: true });
    } else {
      const previewIdx = tabs.findIndex((t) => !t.pinned);
      const nextTab: OpenFileTab = { path, line: opts.line ?? null, col: opts.col, pinned: false };
      if (previewIdx >= 0) tabs[previewIdx] = nextTab;
      else tabs.push(nextTab);
    }
    this.openFilesByWorkspace = {
      ...this.openFilesByWorkspace,
      [wsKey]: { tabs, activeFilePath: path },
    };
    this.inspectorTab = 'files';
    this.setInspectorOpen(true);
    this.save();
  }

  pinFileTab(wsKey: string, path: string): void {
    this.openFileTab(wsKey, path, { pin: true });
  }

  setActiveFile(wsKey: string, path: string): void {
    const cur = this.fileState(wsKey);
    if (!cur.tabs.some((t) => t.path === path)) return;
    this.openFilesByWorkspace = {
      ...this.openFilesByWorkspace,
      [wsKey]: { ...cur, activeFilePath: path },
    };
    this.save();
  }

  closeFileTab(wsKey: string, path: string): void {
    const cur = this.fileState(wsKey);
    const idx = cur.tabs.findIndex((t) => t.path === path);
    if (idx < 0) return;
    const tabs = cur.tabs.filter((t) => t.path !== path);
    let active = cur.activeFilePath;
    if (active === path) {
      active = tabs[Math.min(idx, tabs.length - 1)]?.path ?? null;
    }
    this.openFilesByWorkspace = {
      ...this.openFilesByWorkspace,
      [wsKey]: { tabs, activeFilePath: active },
    };
    this.save();
  }

  /** A folder link's request to list it in the Files tab (ThreadFileTabs takes it). */
  browseRequest = $state<{ path: string; wsKey: string } | null>(null);

  fileReveal = $state<{ wsKey: string } | null>(null);
  consumeOpenFileRequest(wsKey: string, req: OpenFileRequest): void {
    if (req.dir) {
      this.fileReveal = null;
      this.browseRequest = { path: req.path, wsKey };
      this.setInspectorTab('files');
      return;
    }
    this.browseRequest = null;
    this.fileReveal = { wsKey };
    this.openFileTab(wsKey, req.path, { line: req.line ?? null, col: req.col, pin: true });
  }

  // ── Session-to-Session Relay ────────────────────────────────────────────────

  async sendPeerMessage(opts: {
    fromSessionId: string | null;
    target: string;
    text: string;
    workspaceId: string | null;
    /** Titles the session list can't give (a runtime thread is not in it). */
    fromTitle?: string;
    targetTitle?: string;
    /** Deliver through another route (threadRelay.ts: a runtime target). */
    via?: (msg: string, fromTitle: string | null) => Promise<unknown>;
  }): Promise<boolean> {
    const msg = opts.text.trim();
    if (!msg) return false;
    const fromSession = opts.fromSessionId ? ws.getSession(opts.fromSessionId) : null;
    const fromTitle = fromSession?.title ?? opts.fromTitle ?? 'Operator';
    try {
      const targetTitle = ws.getSession(opts.target)?.title ?? opts.targetTitle;
      const named = fromSession || opts.fromTitle ? fromTitle : null;
      if (opts.via) await opts.via(msg, named);
      else await api.post(`/sessions/${encodeURIComponent(opts.target)}/message`, {
        text: named ? `[From ${named}] ${msg}` : msg,
        // Only a terminal session is a sender the route knows.
        ...(opts.fromSessionId && fromSession ? { from_session_id: opts.fromSessionId } : {}),
      });
      toasts.success('Sent to thread', `Delivered to ${targetTitle ?? 'thread'}`);
      this.recordLocalPeerEvent({
        kind: 'message',
        fromSessionId: opts.fromSessionId,
        fromTitle,
        toSessionId: opts.target,
        toTitle: targetTitle ?? 'Thread',
        summary: msg,
      });
      return true;
    } catch (e) {
      toastError('Couldn’t send message to thread', e);
      return false;
    }
  }

  /** Also the fan-outs' record (threadRelay.ts). */
  recordLocalPeerEvent(p: Omit<PeerTimelineItem, 'id' | 'ts'>): void {
    const existingIdx = this.peerEvents.findIndex(
      (x) =>
        x.id.startsWith('trail-') &&
        x.kind === p.kind &&
        x.toSessionId === p.toSessionId &&
        Math.abs(Date.now() - Date.parse(x.ts)) < 5000,
    );
    if (existingIdx >= 0) {
      if (p.fromSessionId && !this.peerEvents[existingIdx].fromSessionId) {
        const next = [...this.peerEvents];
        next[existingIdx] = { ...next[existingIdx], fromSessionId: p.fromSessionId, fromTitle: p.fromTitle };
        this.peerEvents = next;
      }
      return;
    }
    const item: PeerTimelineItem = {
      ...p,
      id: `local-${Date.now()}-${Math.random().toString(36).slice(2, 7)}`,
      ts: new Date().toISOString(),
    };
    this.peerEvents = [item, ...this.peerEvents].slice(0, MAX_PEER_EVENTS);
  }
}
export const threads = new ThreadsStore();
