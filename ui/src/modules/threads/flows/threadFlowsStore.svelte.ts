// Thread Flows' live store: presets, and one FlowRunSnapshot per run the
// Threads UI shows. Zero polling: every `thread_flow_updated` event is applied
// to its snapshot at once (flowModel.applyFlowEvent returns a new object —
// the raw state is replaced, never mutated); an event it can't apply, and a
// socket resync (events may have been lost), refetch that run's snapshot.
// Loaded only with the lazy flow components, so page:threads never carries it.
import { appLive, onLive, type LiveEvent } from '../../../lib/live';
import { loadErrorText } from '../../../lib/loadError';
import * as flowsApi from '../../../lib/api/thread-flows';
import type { FlowControlAction, FlowPreset, FlowRunSnapshot, StartThreadFlowReq } from '../../../lib/api/types';
import { applyFlowEvent, type FlowEvent } from './flowModel';

class ThreadFlowsStore {
  presets = $state.raw<FlowPreset[]>([]);
  presetsLoading = $state(false);
  presetsError = $state<string | null>(null);
  /** runId → snapshot. */
  snapshots = $state.raw<Record<string, FlowRunSnapshot>>({});
  /** root session id → its latest run id. */
  bySession = $state.raw<Record<string, string>>({});
  /** sessionId → lookup status ('loading' | 'error:…') for Flow Monitor feedback. */
  sessionLookup = $state.raw<Record<string, { loading: boolean; error: string | null }>>({});
  /** The Flow Monitor's open view (the banner's badges jump to one). */
  monitorTab = $state<'tasks' | 'questions' | 'review' | 'summary'>('tasks');
  /** runId → how many findings the Review tab showed last (its "new" count). */
  seenFindings = $state.raw<Record<string, number>>({});
  private presetsFor: string | null | undefined = undefined;
  /** Sessions whose runs were looked up (sessionId → workspaceId). */
  private watched = new Map<string, string>();
  /** Plain non-reactive in-flight & failed lookup sets so reading them never
   *  subscribes a caller's $effect to `sessionLookup` (prevents auto-retry loops). */
  private lookupsInFlight = new Set<string>();
  private failedLookups = new Map<string, string>();
  private loading = new Map<string, Promise<FlowRunSnapshot | null>>();
  /** Events that arrived while their run was being (re)fetched: replayed in
   *  order onto the fetched snapshot, which may predate them. */
  private pending = new Map<string, FlowEvent[]>();
  private offs: (() => void)[] = [];

  /** Subscribe once, on first use. */
  private live(): void {
    if (this.offs.length) return;
    this.offs.push(
      onLive(['thread_flow_updated'], (ev) => this.onEvent(ev)),
      appLive.onResync(() => this.resync()),
    );
  }

  snapshotFor(sessionId: string | null | undefined): FlowRunSnapshot | null {
    const id = sessionId ? this.bySession[sessionId] : undefined;
    return id ? (this.snapshots[id] ?? null) : null;
  }

  /** Apply one event (exported for tests through the instance). */
  onEvent(raw: LiveEvent): void {
    const ev = raw as unknown as FlowEvent;
    if (typeof ev.run_id !== 'string') return;
    this.pending.get(ev.run_id)?.push(ev);
    const cur = this.snapshots[ev.run_id];
    if (!cur) {
      // A run we don't hold yet: fetch it when it belongs to a thread on screen.
      if (ev.root_session_id && this.watched.has(ev.root_session_id)) void this.loadRun(ev.run_id);
      return;
    }
    const next = applyFlowEvent(cur, ev);
    if (next === null) void this.loadRun(ev.run_id);
    else if (next !== cur) this.put(next);
  }

  private put(snap: FlowRunSnapshot): void {
    this.snapshots = { ...this.snapshots, [snap.run.id]: snap };
    const sid = snap.run.root_session_id;
    if (sid && this.bySession[sid] !== snap.run.id) {
      const prev = this.snapshots[this.bySession[sid] ?? ''];
      // The newest run of a thread wins.
      if (!prev || prev.run.created_at <= snap.run.created_at) this.bySession = { ...this.bySession, [sid]: snap.run.id };
    }
  }

  /** Refetch one run (coalesced). Null when it failed. */
  loadRun(id: string): Promise<FlowRunSnapshot | null> {
    this.live();
    const busy = this.loading.get(id);
    if (busy) return busy;
    this.pending.set(id, []);
    const p = flowsApi
      .getFlowRun(id)
      .then((fetched) => {
        let s = fetched;
        for (const ev of this.pending.get(id) ?? []) s = applyFlowEvent(s, ev) ?? s;
        this.put(s);
        return s;
      })
      .catch(() => null)
      .finally(() => {
        this.loading.delete(id);
        this.pending.delete(id);
      });
    this.loading.set(id, p);
    return p;
  }

  /** Find a thread's latest run (once per thread; events keep it fresh after). */
  async ensureForSession(workspaceId: string, sessionId: string, force = false): Promise<void> {
    this.live();
    if (!force && (this.watched.has(sessionId) || this.failedLookups.has(sessionId) || this.lookupsInFlight.has(sessionId))) return;
    if (this.lookupsInFlight.has(sessionId)) return;
    this.lookupsInFlight.add(sessionId);
    this.failedLookups.delete(sessionId);
    this.sessionLookup = { ...this.sessionLookup, [sessionId]: { loading: true, error: null } };
    try {
      const { runs } = await flowsApi.listFlowRuns(workspaceId, { session_id: sessionId, limit: 1 });
      const run = runs[0];
      if (run) {
        const snap = await this.loadRun(run.id);
        if (!snap) throw new Error('Couldn’t load the flow snapshot');
      }
      this.watched.set(sessionId, workspaceId);
      this.sessionLookup = { ...this.sessionLookup, [sessionId]: { loading: false, error: null } };
    } catch (e) {
      // Track failed sessions separately: normal renders stay on a stable Retry
      // state without re-requesting, while reconnect (`resync`) retries them.
      this.failedLookups.set(sessionId, workspaceId);
      this.sessionLookup = { ...this.sessionLookup, [sessionId]: { loading: false, error: loadErrorText(e) } };
    } finally {
      this.lookupsInFlight.delete(sessionId);
    }
  }

  /** Events may have been lost: refetch every held run and re-check watched/failed threads. */
  resync(): void {
    for (const id of Object.keys(this.snapshots)) void this.loadRun(id);
    for (const [sid, wid] of this.watched) if (!this.bySession[sid]) void this.ensureForSession(wid, sid, true);
    for (const [sid, wid] of [...this.failedLookups]) void this.ensureForSession(wid, sid, true);
  }

  async loadPresets(workspaceId: string | null, force = false): Promise<void> {
    this.live();
    // Once per workspace unless forced (Retry, a reset): callers are $effects,
    // and re-checking presets/presetsLoading here re-ran them into a request
    // loop whenever the load failed.
    if (!force && this.presetsFor === workspaceId) return;
    this.presetsFor = workspaceId;
    this.presetsLoading = true;
    this.presetsError = null;
    try {
      const { presets } = await flowsApi.listFlowPresets(workspaceId);
      if (this.presetsFor === workspaceId) this.presets = presets;
    } catch (e) {
      if (this.presetsFor === workspaceId) this.presetsError = loadErrorText(e);
    } finally {
      if (this.presetsFor === workspaceId) this.presetsLoading = false;
    }
  }

  /** Create (no id) or update a preset; the list updates in place. */
  async savePreset(p: FlowPreset, workspaceId: string | null): Promise<FlowPreset> {
    const body = {
      name: p.name.trim(),
      description: p.description.trim(),
      category: p.category,
      icon: p.icon,
      shortcut: p.shortcut || null,
      config: p.config,
    };
    // A built-in's override belongs to the workspace it was edited in (else it
    // would be global: root-only, and leaking into every workspace).
    const saved = p.id
      ? await flowsApi.updateFlowPreset(p.id, p.builtin ? { ...body, workspace_id: workspaceId } : body)
      : await flowsApi.createFlowPreset({ ...body, workspace_id: workspaceId });
    const i = this.presets.findIndex((x) => x.id === saved.id);
    this.presets = i < 0 ? [...this.presets, saved] : this.presets.map((x, j) => (j === i ? saved : x));
    return saved;
  }

  /** Delete a custom preset, or reset a built-in's override in this workspace (then reload: the default returns). */
  async deletePreset(p: Pick<FlowPreset, 'id' | 'builtin'>, workspaceId: string | null): Promise<boolean> {
    const r = await flowsApi.deleteFlowPreset(p.id, p.builtin ? workspaceId : null);
    if (r.reset_builtin) await this.loadPresets(this.presetsFor ?? null, true);
    else this.presets = this.presets.filter((x) => x.id !== p.id);
    return r.reset_builtin;
  }

  /** The Review tab is on screen: its findings are no longer new. */
  markFindingsSeen(runId: string, count: number): void {
    if (this.seenFindings[runId] !== count) this.seenFindings = { ...this.seenFindings, [runId]: count };
  }

  async start(workspaceId: string, req: StartThreadFlowReq): Promise<FlowRunSnapshot> {
    this.live();
    const snap = await flowsApi.startFlowRun(workspaceId, req);
    if (snap.run.root_session_id) this.watched.set(snap.run.root_session_id, workspaceId);
    this.put(snap);
    return snap;
  }

  async control(runId: string, action: FlowControlAction, stepKey?: string, adoptReply?: boolean): Promise<void> {
    this.put(
      await flowsApi.controlFlowRun(runId, {
        action,
        ...(stepKey ? { step_key: stepKey } : {}),
        ...(adoptReply ? { adopt_reply: true } : {}),
      }),
    );
  }

  async answer(runId: string, questionId: string, answer: string, dismiss = false): Promise<void> {
    const q = await flowsApi.answerFlowQuestion(runId, questionId, { answer, ...(dismiss ? { dismiss } : {}) });
    const cur = this.snapshots[runId];
    const next = cur && applyFlowEvent(cur, { run_id: runId, kind: 'question', payload: q as unknown as Record<string, unknown> });
    if (next) this.put(next);
  }
}

export const threadFlows = new ThreadFlowsStore();
