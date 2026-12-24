// Flow runs' live store: the flows (presets), and one FlowRunSnapshot per run
// Factory shows. Zero polling: every `thread_flow_updated` event is applied
// to its snapshot at once (flowModel.applyFlowEvent returns a new object —
// the raw state is replaced, never mutated); an event it can't apply, and a
// socket resync (events may have been lost), refetch that run's snapshot.
// Loaded only with the lazy run pages, so no page's first paint carries it.
import { appLive, onLive, type LiveEvent } from '../../../lib/live';
import { withStepWords } from '../../../lib/flowWords';
import { loadErrorText } from '../../../lib/loadError';
import { syncResource } from '../../../lib/resourceSync';
import * as flowsApi from '../../../lib/api/thread-flows';
import type { AddFlowCheckReq, AnswerFlowWaitReq, FlowControlAction, FlowPreset, FlowRunSnapshot, StartThreadFlowReq, ThreadFlowCheck, UpdateFlowCheckReq } from '../../../lib/api/types';
import { applyFlowEvent, type FlowEvent, type MonitorTab } from './flowModel';

/** The run page's views that share a tab with another one. */
export type FlowView = 'run' | 'graph' | 'history' | 'report';
const VIEW_TAB: Record<FlowView, MonitorTab> = { run: 'overview', graph: 'tasks', history: 'agents', report: 'summary' };

class ThreadFlowsStore {
  presets = $state.raw<FlowPreset[]>([]);
  presetsLoading = $state(false);
  presetsError = $state<string | null>(null);
  /** runId → snapshot. */
  snapshots = $state.raw<Record<string, FlowRunSnapshot>>({});
  /** runId → why its last (re)fetch failed; cleared by the next good one. */
  runErrors = $state.raw<Record<string, string>>({});
  /** runId → the run page's open tab. Only a person's navigation changes it, never an event. */
  monitorTabs = $state.raw<Record<string, MonitorTab>>({});
  /** `${runId}:${tab}` → the second view of that tab is open (Graph, History, Report). */
  private alternates = $state.raw<Record<string, boolean>>({});
  /** `${runId}:${questionId}` → an answer typed but not sent yet. */
  answerDrafts = $state.raw<Record<string, string>>({});
  /** runId → how many findings the Review tab showed last (its "new" count). */
  seenFindings = $state.raw<Record<string, number>>({});
  private presetsFor: string | null | undefined = undefined;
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

  tabFor(runId: string | null | undefined): MonitorTab {
    return (runId && this.monitorTabs[runId]) || 'overview';
  }
  setTab(runId: string, tab: MonitorTab): void {
    if (this.monitorTabs[runId] !== tab) this.monitorTabs = { ...this.monitorTabs, [runId]: tab };
  }

  /** The tab shows its second view: Tasks its graph, Steps the history, Summary the report. */
  alternate(runId: string, tab: MonitorTab): boolean {
    return this.alternates[`${runId}:${tab}`] === true;
  }
  setAlternate(runId: string, tab: MonitorTab, on: boolean): void {
    if (this.alternate(runId, tab) !== on) this.alternates = { ...this.alternates, [`${runId}:${tab}`]: on };
  }
  /** Open one view of a run, on the tab that holds it. */
  show(runId: string, view: FlowView): void {
    const tab = VIEW_TAB[view];
    if (view !== 'run') this.setAlternate(runId, tab, true);
    this.setTab(runId, tab);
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
    if (!cur) return; // a run nobody opened
    const next = applyFlowEvent(cur, ev);
    if (next === null) void this.loadRun(ev.run_id);
    else if (next !== cur) this.put(next);
  }

  private put(snap: FlowRunSnapshot): void {
    const steps = withStepWords(snap.steps);
    this.snapshots = { ...this.snapshots, [snap.run.id]: steps === snap.steps ? snap : { ...snap, steps } };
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

  /** Events may have been lost: refetch every held run, retry a failed flow list. */
  resync(): void {
    for (const id of Object.keys(this.snapshots)) void this.loadRun(id);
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

  /** What to do about something the run waits for; the answer is the run as it is now. */
  async decideWait(runId: string, waitId: string, req: AnswerFlowWaitReq): Promise<void> {
    this.put(await flowsApi.answerFlowWait(runId, waitId, req));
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
