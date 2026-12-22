// Thread Flows' live store: presets, and one FlowRunSnapshot per run the
// Threads UI shows. Zero polling: every `thread_flow_updated` event is applied
// to its snapshot at once (flowModel.applyFlowEvent returns a new object —
// the raw state is replaced, never mutated); an event it can't apply, and a
// socket resync (events may have been lost), refetch that run's snapshot.
// Loaded only with the lazy flow components, so page:threads never carries it.
import { appLive, onLive, type LiveEvent } from '../../../lib/live';
import { loadErrorText } from '../../../lib/loadError';
import { syncResource } from '../../../lib/resourceSync';
import * as flowsApi from '../../../lib/api/thread-flows';
import type { AddFlowCheckReq, FlowControlAction, FlowPreset, FlowRunSnapshot, FlowRunStatus, StartThreadFlowReq, ThreadFlowCheck, ThreadFlowRun, UpdateFlowCheckReq } from '../../../lib/api/types';
import { runtimeThreads } from '../../threads/runtime/runtimeThreads.svelte';
import { applyFlowEvent, defaultMonitorTab, type FlowEvent, type MonitorTab } from './flowModel';
import { flowRunState } from './flowRunState.svelte';

const sessionRef = (r: ThreadFlowRun) => ({
  runId: r.id, rootSessionId: r.root_session_id ?? null, status: r.status, presetName: r.preset_name, createdAt: r.created_at, updatedAt: r.updated_at,
});

class ThreadFlowsStore {
  presets = $state.raw<FlowPreset[]>([]);
  presetsLoading = $state(false);
  presetsError = $state<string | null>(null);
  /** runId → snapshot. */
  snapshots = $state.raw<Record<string, FlowRunSnapshot>>({});
  /** session id (a flow's root thread, or one of its worker threads) → its run id. */
  bySession = $state.raw<Record<string, string>>({});
  /** sessionId → lookup status ('loading' | 'error:…') for Flow Monitor feedback. */
  sessionLookup = $state.raw<Record<string, { loading: boolean; error: string | null }>>({});
  /** runId → why its last (re)fetch failed; cleared by the next good one. */
  runErrors = $state.raw<Record<string, string>>({});
  /** runId → the Flow Monitor's open view (the banner's badges jump to one). */
  monitorTabs = $state.raw<Record<string, MonitorTab>>({});
  /** `${runId}:${questionId}` → an answer typed but not sent yet. */
  answerDrafts = $state.raw<Record<string, string>>({});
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
  /** Workspaces whose recent runs seeded the threads' flow status (`seedActiveRuns`). */
  private seeded = new Set<string>();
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

  tabFor(runId: string | null | undefined): MonitorTab {
    return (runId && this.monitorTabs[runId]) || defaultMonitorTab(runId ? this.snapshots[runId] : null);
  }
  setTab(runId: string, tab: MonitorTab): void {
    if (this.monitorTabs[runId] !== tab) this.monitorTabs = { ...this.monitorTabs, [runId]: tab };
  }

  answerDraft(runId: string, questionId: string): string {
    return this.answerDrafts[`${runId}:${questionId}`] ?? '';
  }
  setAnswerDraft(runId: string, questionId: string, text: string): void {
    const key = `${runId}:${questionId}`;
    const next = { ...this.answerDrafts };
    if (text) next[key] = text;
    else delete next[key];
    this.answerDrafts = next;
  }

  errorFor(runId: string | null | undefined): string | null {
    return (runId && this.runErrors[runId]) || null;
  }

  /** Apply one event (exported for tests through the instance). */
  onEvent(raw: LiveEvent): void {
    const ev = raw as unknown as FlowEvent;
    if (typeof ev.run_id !== 'string') return;
    this.pending.get(ev.run_id)?.push(ev);
    const cur = this.snapshots[ev.run_id];
    if (!cur) {
      const sid = ev.root_session_id;
      // A run we don't hold: its thread's row still shows the live status
      // (unless the thread's held run — newer — speaks for it)…
      if (sid && !this.bySession[sid] && ev.kind === 'run' && typeof ev.payload?.status === 'string') {
        flowRunState.sync(sid, {
          runId: ev.run_id, rootSessionId: sid, status: ev.payload.status as FlowRunStatus,
          presetName: typeof ev.payload.preset_name === 'string' ? ev.payload.preset_name : undefined,
          createdAt: typeof ev.payload.created_at === 'string' ? ev.payload.created_at : undefined,
          updatedAt: typeof ev.payload.updated_at === 'string' ? ev.payload.updated_at : undefined,
        }, true);
      }
      // …and it is fetched when it belongs to a thread on screen.
      if (sid && this.watched.has(sid)) void this.loadRun(ev.run_id);
      return;
    }
    const next = applyFlowEvent(cur, ev);
    if (next === null) void this.loadRun(ev.run_id);
    else if (next !== cur) this.put(next);
  }

  private put(snap: FlowRunSnapshot): void {
    this.snapshots = { ...this.snapshots, [snap.run.id]: snap };
    const sid = snap.run.root_session_id;
    const ref = sessionRef(snap.run);
    if (sid) {
      const prev = this.snapshots[this.bySession[sid] ?? ''];
      // The newest run of a thread wins.
      if (!prev || prev.run.created_at <= snap.run.created_at) {
        if (this.bySession[sid] !== snap.run.id) this.bySession = { ...this.bySession, [sid]: snap.run.id };
      }
    }
    for (const [mappedSid, mappedRunId] of Object.entries(this.bySession)) {
      if (mappedRunId === snap.run.id) {
        flowRunState.sync(mappedSid, ref);
      }
    }
  }

  /** Refetch one run (coalesced). Null when it failed (`errorFor` says why). */
  loadRun(id: string): Promise<FlowRunSnapshot | null> {
    this.live();
    const busy = this.loading.get(id);
    if (busy) return busy;
    this.pending.set(id, []);
    let again = false;
    const p = flowsApi
      .getFlowRun(id)
      .then((fetched) => {
        let s = fetched;
        for (const ev of this.pending.get(id) ?? []) {
          const next = applyFlowEvent(s, ev);
          if (next === null) again = true;
          else s = next;
        }
        this.put(s);
        if (this.runErrors[id]) {
          const { [id]: _, ...rest } = this.runErrors;
          this.runErrors = rest;
        }
        return s;
      })
      .catch((e: unknown) => {
        this.runErrors = { ...this.runErrors, [id]: loadErrorText(e) };
        return null;
      })
      .finally(() => {
        this.loading.delete(id);
        this.pending.delete(id);
        if (again) void this.loadRun(id);
      });
    this.loading.set(id, p);
    return p;
  }

  /** Find a thread's latest run (once per thread; events keep it fresh after).
   *  A flow's worker thread (`meta.run_id`, not `flow_root`) shows its run. */
  async ensureForSession(workspaceId: string, sessionId: string, force = false): Promise<void> {
    this.live();
    if (this.lookupsInFlight.has(sessionId)) return;
    if (!force && (this.watched.has(sessionId) || this.failedLookups.has(sessionId))) return;
    this.lookupsInFlight.add(sessionId);
    this.failedLookups.delete(sessionId);
    // Watched before the lookup: a run event that lands meanwhile loads its run.
    this.watched.set(sessionId, workspaceId);
    this.sessionLookup = { ...this.sessionLookup, [sessionId]: { loading: true, error: null } };
    try {
      const meta = runtimeThreads.get(sessionId)?.meta;
      const workerRun = meta && meta.flow_root !== true && typeof meta.run_id === 'string' ? meta.run_id : null;
      const runId = workerRun ?? (await flowsApi.listFlowRuns(workspaceId, { session_id: sessionId, limit: 1 })).runs[0]?.id;
      if (runId) {
        const snap = await this.loadRun(runId);
        if (!snap) throw new Error(this.runErrors[runId] ?? 'Couldn’t load the flow snapshot');
        if (this.bySession[sessionId] !== runId && snap.run.root_session_id !== sessionId) {
          this.bySession = { ...this.bySession, [sessionId]: runId };
          flowRunState.sync(sessionId, sessionRef(snap.run));
        }
      }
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

  /** A cold sidebar: ONE lean list of the workspace's recent runs marks the
   *  threads that host a flow with its status (no snapshots); run events keep
   *  it live after. Once per workspace (a failure lets the next call retry). */
  async seedActiveRuns(workspaceId: string, force = false): Promise<void> {
    if (this.seeded.has(workspaceId) && !force) return;
    this.seeded.add(workspaceId);
    this.live();
    const before = { ...flowRunState.bySession };
    try {
      const { runs } = await flowsApi.listFlowRuns(workspaceId, { limit: 20 });
      const done = new Set<string>();
      for (const r of runs) {
        const sid = r.root_session_id;
        // Newest first: a thread's latest run wins; a held snapshot is fresher.
        if (!sid || done.has(sid)) continue;
        done.add(sid);
        if (!this.bySession[sid] && flowRunState.bySession[sid] === before[sid]) {
          flowRunState.sync(sid, sessionRef(r));
        }
      }
    } catch {
      this.seeded.delete(workspaceId);
    }
  }

  /** Events may have been lost: refetch every held run, re-check every
   *  watched thread for a newer run, retry failed lookups and preset loads. */
  resync(): void {
    for (const id of Object.keys(this.snapshots)) void this.loadRun(id);
    // Every looked-up thread is watched (failed ones too): a newer run may have started.
    for (const [sid, wid] of this.watched) void this.ensureForSession(wid, sid, true);
    for (const wid of this.seeded) void this.seedActiveRuns(wid, true);
    if (this.presetsError && this.presetsFor !== undefined) void this.loadPresets(this.presetsFor, true);
  }

  #presetsReqId = 0;
  async loadPresets(workspaceId: string | null, force = false): Promise<void> {
    this.live();
    // Once per workspace unless forced (Retry, a reset): callers are $effects,
    // and re-checking presets/presetsLoading here re-ran them into a request
    // loop whenever the load failed.
    if (!force && this.presetsFor === workspaceId) return;
    const reqId = ++this.#presetsReqId;
    // Another workspace's presets (and shortcuts) never stand in for this one's.
    if (this.presetsFor !== workspaceId) this.presets = [];
    this.presetsFor = workspaceId;
    this.presetsLoading = true;
    this.presetsError = null;
    try {
      const { presets } = await flowsApi.listFlowPresets(workspaceId);
      if (reqId === this.#presetsReqId && this.presetsFor === workspaceId) this.presets = presets;
    } catch (e) {
      if (reqId === this.#presetsReqId && this.presetsFor === workspaceId) this.presetsError = loadErrorText(e);
    } finally {
      if (reqId === this.#presetsReqId && this.presetsFor === workspaceId) this.presetsLoading = false;
    }
  }

  /** A preset was saved or deleted on another client (`resource_changed`):
   *  re-read the loaded list; a never-loaded one has nothing stale. */
  presetsChanged(): void {
    if (this.presetsFor !== undefined) void this.loadPresets(this.presetsFor, true);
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

  async direct(runId: string, message: string, rethink: boolean): Promise<void> {
    const next = await flowsApi.directFlowRun(runId, message, rethink);
    const current = this.snapshots[runId];
    // A fast worker can finish before this HTTP response reaches the UI.
    if (!current || current.run.updated_at <= next.run.updated_at) this.put(next);
    else if (!current.run.directions?.some((d) => d.id === next.run.directions?.at(-1)?.id)) await this.loadRun(runId);
  }

  async answer(runId: string, questionId: string, answer: string, dismiss = false): Promise<void> {
    const q = await flowsApi.answerFlowQuestion(runId, questionId, { answer, ...(dismiss ? { dismiss } : {}) });
    const cur = this.snapshots[runId];
    const next = cur && applyFlowEvent(cur, { run_id: runId, kind: 'question', payload: q as unknown as Record<string, unknown> });
    if (next) this.put(next);
  }

  /** Add a check (no id) or change one; the returned row is applied at once. */
  async saveCheck(runId: string, checkId: string | null, req: UpdateFlowCheckReq): Promise<void> {
    const c: ThreadFlowCheck = checkId ? await flowsApi.updateFlowCheck(runId, checkId, req) : await flowsApi.addFlowCheck(runId, req as AddFlowCheckReq);
    const cur = this.snapshots[runId];
    const next = cur && applyFlowEvent(cur, { run_id: runId, kind: 'check', payload: c as unknown as Record<string, unknown> });
    if (next) this.put(next);
  }
}

export const threadFlows = new ThreadFlowsStore();
// This window's own preset writes are applied in place above.
if (typeof window !== 'undefined') syncResource({ kinds: ['thread_flow_preset'], ignoreOwn: true, refetch: () => threadFlows.presetsChanged() });
