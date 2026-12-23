// Several debug sessions in one IDE window (JetBrains-style), for `IdeStore`:
// every snapshot of every session lands in `apply`, which keeps the window's
// session list, one event stream per live session, and decides what the
// debugger and the editor show (`routeDebugSnapshot`). The session shown is
// `activeDebug` — every existing control (toolbar, touch bar, editor, agent)
// acts on it. A session switched away from keeps its REPL lines and variable
// expansions; its thread and frame are the daemon's, per session.
//
// Also the surface for the Services list: `items`, `select(id)`, `stop(id)`.

import { api } from '../../../lib/api/client';
import { idePreferences } from '../../../lib/idePreferences.svelte';
import { lsGet, lsSet } from '../../../lib/storage';
import {
  debugSelectionKey, debugSessionItems, isEndedDebug, mergedBreakpoints, pickShownSession, reattachableSessions,
  routeDebugSnapshot, upsertDebugSession, withoutEndedTwins, type IdeDebugSessionItem,
} from '../debug/ideDebugSessions';
import { saveBreakpointsLocal } from '../shell/ideProjectHelpers';
import type * as DebugEnvMod from './ideDebugAndEnvController';
import type { DebugAndEnvHost } from './ideDebugAndEnvController';
import { debugEnvLoaded, loadDebugEnvMod } from './ideLazyModules';
import type { IdeDebugLaunchMemo, IdeDebugState } from './ideStateSlices.svelte';
import { ideTargetKey, type IdeBreakpoint, type IdeDebugSessionSnapshot, type IdeReplEntry, type IdeVariable } from './ideTypes';

type Snap = IdeDebugSessionSnapshot;

export interface IdeDebugHubHost extends DebugAndEnvHost {
  readonly debugState: IdeDebugState;
  breakpointsByPath: Record<string, IdeBreakpoint[]>;
  resolvePath(p: string): string;
  refreshWatches(): Promise<void>;
  flushAutoSave(): Promise<void>;
  startDebug(opts: IdeDebugLaunchMemo): Promise<void>;
}

export class IdeDebugHub {
  /** One event stream per live session; the ids whose stream is open. */
  private streams = new Map<string, AbortController>();
  private open = new Set<string>();
  /** A session's REPL lines, expanded variables and last snapshot while another one is shown. */
  private stash = new Map<string, { repl: IdeReplEntry[]; vars: Record<number, IdeVariable[]>; snap: Snap }>();
  /** What each session launched here ran: Restart of an ended session repeats it. */
  private memos = new Map<string, IdeDebugLaunchMemo>();
  /** Sessions another window started: listed and followed, but until they are driven from here
   *  (`adopt`) they don't take the view, open files in this editor, or get this window's breakpoints. */
  private foreign = new Set<string>();
  /** The first breakpoint sync of a session taken over from another window, while it runs. */
  private adopting = new Map<string, Promise<void>>();
  /** This window's breakpoints at the last sync: one missing since was removed here. */
  private synced = new Set<string>();

  constructor(private readonly host: IdeDebugHubHost) {}

  /** The switcher's rows: `{ id, name, config_id, language, state }` in start order. */
  get items(): IdeDebugSessionItem[] {
    const h = this.host;
    return debugSessionItems(h.debugSessions, h.activeDebug?.id ?? null, h.debugState.attention, (id) => h.runConfigs.find((c) => c.id === id)?.name);
  }

  private find(id: string): Snap | undefined {
    return this.host.debugSessions.find((s) => s.id === id);
  }

  /** The selected session is shown; another one is shown when the person just launched it or
   *  when it stops while no session is paused, else its new stop is marked in the switcher.
   *  `background` (re-attach): never takes the view. */
  apply(raw: Snap, opts: { launched?: boolean; background?: boolean } = {}): void {
    const run = (m: typeof DebugEnvMod): void => {
      const h = this.host;
      const known = this.find(raw.id) ?? null;
      if (opts.launched) this.foreign.delete(raw.id);
      if (known && typeof raw.revision === 'number' && typeof known.revision === 'number' && raw.revision < known.revision) {
        if (opts.launched) this.select(raw.id);
        return;
      }
      const { snap } = m.normalizeIncomingDebugSnapshot(h, raw);
      const selectedId = h.activeDebug?.id ?? null;
      const route = selectedId && (opts.background || (selectedId !== snap.id && this.foreign.has(snap.id)))
        ? (snap.state === 'paused' && snap.id !== selectedId ? 'mark' : 'keep')
        : routeDebugSnapshot(h.debugSessions, selectedId, known, snap, opts.launched);
      const sessions = upsertDebugSession(h.debugSessions, snap);
      h.debugState.sessions = opts.launched ? withoutEndedTwins(sessions, snap) : sessions;
      if (opts.launched && h.lastDebugLaunch) this.memos.set(snap.id, h.lastDebugLaunch);
      const merged = mergedBreakpoints(h.debugSessions.filter((s) => !this.foreign.has(s.id)));
      m.syncSnapshotBreakpointsToStore(h, { state: merged ? 'running' : 'terminated', breakpoints: merged ?? [] });
      if (route === 'show') this.show(m, snap);
      else if (route === 'mark' && !h.debugState.attention.includes(snap.id)) h.debugState.attention = [...h.debugState.attention, snap.id];
      if (isEndedDebug(snap)) this.drop(snap.id);
      else if (!this.streams.has(snap.id) && !h.collabIsGuest) {
        this.streams.set(snap.id, m.attachDebugSessionStream(h, snap.id, (s) => this.apply(s), (on) => {
          if (on) this.open.add(snap.id); else this.open.delete(snap.id);
          h.debugStreamActive = this.open.has(h.activeDebug?.id ?? '');
        }));
      }
    };
    const loaded = debugEnvLoaded();
    if (loaded) run(loaded);
    else void loadDebugEnvMod().then(run);
  }

  /** Show `snap` in the debugger and the editor. */
  private show(m: typeof DebugEnvMod, snap: Snap): void {
    const h = this.host;
    const cur = h.activeDebug;
    let prev = cur;
    if (cur?.id !== snap.id) {
      if (cur) this.stash.set(cur.id, { repl: h.replEntries, vars: h.expandedVariables, snap: cur });
      m.resetForNewDebugSession(h, cur, snap);
      const kept = this.stash.get(snap.id);
      if (kept) { h.replEntries = kept.repl; h.expandedVariables = kept.vars; prev = kept.snap; } else h.expandedVariables = {};
      h.debugState.attention = h.debugState.attention.filter((id) => id !== snap.id);
      lsSet(debugSelectionKey(ideTargetKey(h.target)), snap.id);
    }
    const prevReveal = cur?.id === snap.id ? (m.debugRevealTarget(cur)?.key ?? '') : '';
    h.activeDebug = snap;
    h.debugStreamActive = this.open.has(snap.id);
    if (!h.lastDebugLaunch && (snap.launch?.program || snap.launch?.attach_port)) h.lastDebugLaunch = launchMemoOf(snap);
    m.syncStopVariables(h, prev, snap);
    const reveal = m.debugRevealTarget(snap); // the selected frame, else the stop
    if (reveal && reveal.key !== prevReveal && !this.foreign.has(snap.id)) void h.openFile(reveal.path, { line: reveal.line, preview: false });
    if (reveal) void h.refreshWatches();
  }

  /** Session `id` is driven from this window now. One followed from another window gets this
   *  window's breakpoints; await it before a command, or the program runs past them. */
  adopt(id: string): Promise<void> {
    if (this.takeOver(id)) {
      const s = this.find(id);
      if (s && !isEndedDebug(s)) this.adopting.set(id, this.pushBreakpoints(s).finally(() => this.adopting.delete(id)));
    }
    return this.adopting.get(id) ?? Promise.resolve();
  }

  /** Stop treating `id` as another window's. A sync replaces a session's whole list, so the
   *  breakpoints it already has join this window's first (not one just removed here). */
  private takeOver(id: string): boolean {
    if (!this.foreign.delete(id)) return false;
    const h = this.host;
    const had = this.ownKeys();
    const theirs = (this.find(id)?.breakpoints ?? []).filter((b) => b.path && !had.has(breakpointKey(b)) && !this.synced.has(breakpointKey(b)));
    if (theirs.length) {
      const next = { ...h.breakpointsByPath };
      for (const b of theirs) next[b.path] = [...(next[b.path] ?? []), b].sort((x, y) => x.line - y.line);
      h.breakpointsByPath = next;
      saveBreakpointsLocal(h.target, next);
    }
    return true;
  }

  private ownKeys(): Set<string> {
    return new Set(Object.values(this.host.breakpointsByPath).flat().map(breakpointKey));
  }

  /** Show session `id` (the switcher, the Services list). */
  select(id: string): void {
    void this.adopt(id);
    const s = this.find(id);
    if (!s || s.id === this.host.activeDebug?.id) return;
    const loaded = debugEnvLoaded();
    if (loaded) this.show(loaded, s);
    else void loadDebugEnvMod().then((m) => this.show(m, s));
  }

  /** A panel that shows sessions (Debugger, Services) opened without one, as after a reload:
   *  ask the daemon for its sessions and follow this project's live ones. */
  async followLive(signal: AbortSignal): Promise<void> {
    if (this.host.activeDebug) return this.followOthers(signal);
    // Only live sessions launched from THIS project (a finished one, or another
    // project's, would open its files here and seed Rerun wrongly).
    const list = await api.bg.get<{ sessions: Snap[] }>('/ide/debug/sessions', signal).catch(() => null);
    if (list && !this.host.activeDebug) await this.reattach(list.sessions ?? []);
  }

  /** A session was started in another window of this project: list it, and show it when nothing else is shown. */
  async followOthers(signal?: AbortSignal): Promise<void> {
    const h = this.host, root = h.target.root;
    if (h.collabIsGuest || !root) return;
    const list = await api.bg.get<{ sessions: Snap[] }>('/ide/debug/sessions', signal).catch(() => null);
    if (!list || signal?.aborted || h.target.root !== root) return;
    const found = reattachableSessions((list.sessions ?? []).filter((s) => !this.find(s.id)), root);
    if (found.length) this.synced = this.ownKeys();
    for (const s of found) this.foreign.add(s.id);
    if (h.activeDebug) for (const s of found) this.apply(s, { background: true });
    else await this.reattach([...found].reverse());
  }

  /** The panel opened without a session: follow this project's live sessions, showing the one shown last. */
  async reattach(all: Snap[]): Promise<void> {
    const live = reattachableSessions(all, this.host.target.root);
    const pick = pickShownSession(live, lsGet(debugSelectionKey(ideTargetKey(this.host.target))));
    if (!pick) return;
    await loadDebugEnvMod();
    this.apply(pick);
    for (const s of live) if (s !== pick) this.apply(s, { background: true });
    // The shown one was applied first only to take the view: the chips keep start order.
    const orderIdx = new Map(live.map((s, i) => [s.id, i]));
    this.host.debugState.sessions = [...this.host.debugSessions].sort((a, b) => (orderIdx.get(a.id) ?? -1) - (orderIdx.get(b.id) ?? -1));
  }

  /** Breakpoints are shared: every live session gets the list (the daemon sends each adapter its language's files).
   *  An edit made while another window's session is shown is meant for it too. */
  async syncBreakpoints(): Promise<void> {
    const h = this.host;
    if (h.activeDebug) this.takeOver(h.activeDebug.id);
    this.synced = this.ownKeys();
    await Promise.all(h.debugSessions.filter((s) => !isEndedDebug(s) && !this.foreign.has(s.id)).map((s) => this.pushBreakpoints(s)));
  }

  private async pushBreakpoints(s: Snap): Promise<void> {
    const h = this.host;
    try {
      const resp = await api.put<{ session: Snap }>(`/ide/debug/sessions/${encodeURIComponent(s.id)}/breakpoints`, { breakpoints: h.effectiveBreakpoints, break_on_exceptions: h.breakOnExceptions });
      this.apply(resp.session);
    } catch { /* exited */ }
  }

  /** A live session restarts server-side with its own (unredacted) launch spec; an ended one is launched
   *  again — and so is one whose Stop is in flight, after it is killed. */
  async restart(id: string): Promise<void> {
    const s = this.find(id);
    if (!s) return;
    await this.adopt(id);
    if (this.host.debugState.stopping.includes(id)) await this.stop(id);
    if (isEndedDebug(s) || this.host.debugState.stopping.includes(id)) { await this.host.startDebug(this.memos.get(id) ?? launchMemoOf(s)); return; }
    if (idePreferences.current.autoSave) await this.host.flushAutoSave();
    await (await loadDebugEnvMod()).sendDebugAction(this.host, 'restart', {}, (x) => this.apply(x), s);
  }

  /** Stop; pressed again while that Stop is in flight, `kill` (no graceful `terminate`). */
  async stop(id: string): Promise<void> {
    const s = this.find(id);
    if (!s || isEndedDebug(s)) return;
    const ds = this.host.debugState;
    const kill = ds.stopping.includes(id);
    if (!kill) ds.stopping = [...ds.stopping, id];
    try {
      await (await loadDebugEnvMod()).sendDebugAction(this.host, kill ? 'kill' : 'stop', {}, (x) => this.apply(x), s);
    } finally {
      if (!kill) ds.stopping = ds.stopping.filter((x) => x !== id);
    }
  }

  async stopAll(): Promise<void> {
    await Promise.all(this.host.debugSessions.map((s) => this.stop(s.id)));
  }

  /** Drop an ended session from the switcher; the newest other one is shown if it was. */
  close(id: string): void {
    const h = this.host;
    const s = this.find(id);
    if (!s || !isEndedDebug(s)) return;
    h.debugState.sessions = h.debugSessions.filter((x) => x.id !== id);
    this.stash.delete(id);
    this.memos.delete(id);
    this.foreign.delete(id);
    const next = h.debugSessions.at(-1);
    if (h.activeDebug?.id === id && next) this.select(next.id);
  }

  /** A REPL line of session `id` (an agent's evaluation), kept with it while another session is shown. */
  addRepl(id: string, entry: IdeReplEntry): void {
    const kept = this.stash.get(id);
    if (this.host.activeDebug?.id !== id && kept) kept.repl = [...kept.repl, entry].slice(-100);
    else this.host.replEntries = [...this.host.replEntries, entry].slice(-100);
  }

  private drop(id: string): void {
    this.streams.get(id)?.abort();
    this.streams.delete(id);
    this.open.delete(id);
    if (this.host.activeDebug?.id === id) this.host.debugStreamActive = false;
  }

  /** Project switch / page dispose: every stream ends (the sessions themselves are the daemon's). */
  dropAll(): void {
    for (const id of [...this.streams.keys()]) this.drop(id);
    this.host.debugStreamActive = false;
    this.stash.clear();
    this.foreign.clear();
    this.adopting.clear();
    this.memos.clear();
  }
}

const breakpointKey = (b: IdeBreakpoint): string => `${b.path}:${b.line}`;

/** Launch again what session `snap` ran: its run configuration, else its program. */
function launchMemoOf(snap: Snap): IdeDebugLaunchMemo {
  const sl = snap.launch;
  if (snap.config_id) return { configId: snap.config_id };
  return sl ? { language: snap.language, launch: { program: sl.program, args: sl.args, build_flags: sl.build_flags, cwd: sl.cwd ?? undefined, test_name: sl.test_name ?? undefined, attach_port: sl.attach_port ?? undefined, env: sl.env, env_file: sl.env_file, inherit_shell_env: sl.inherit_shell_env, sdk_path: sl.sdk_path } } : {};
}
