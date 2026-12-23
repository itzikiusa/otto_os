// The editor's run overlay (pure): one run's step states laid over the
// canvas cards — a glyph AND a word (never colour alone), the step's live
// activity line, its elapsed time and a "Needs you" mark — plus the run's own
// word for the banner and the run picker's labels. The words are the run
// page's (runs/runWords.ts), so a step reads the same in both places.
import type { IconName } from '../../../lib/components/Icon.svelte';
import type { ActiveWorkflowRun, NodeRunState, NodeStatus, WorkflowGraph, WorkflowRun } from '../../../lib/api/types';
import { elapsed } from '../../../lib/statusWords.ts';
import { fallbackState, runWord, stepDuration, stepWord, type StepGlyph } from '../runs/runWords.ts';

export type OverlayTone = '' | 'success' | 'warning' | 'danger';

export interface NodeOverlay {
  status: NodeStatus;
  icon: IconName;
  /** "Working", "Done", "Failed", "Not run"… */
  word: string;
  tone: OverlayTone;
  /** "2m", "38s" — empty before the step starts. */
  time: string;
  /** What the step is doing now, else its one-line result. */
  line: string;
  needsYou: boolean;
}

const GLYPH_ICONS: Record<StepGlyph, IconName> = {
  pending: 'dot', clock: 'clock', working: 'play', needs: 'hand', done: 'check', failed: 'warning', dash: 'minus',
};

/** The live activity line: a newer daemon's `activity.activity`, else the phase text. */
function activityLine(n: NodeRunState): string {
  const a = n.activity as (NodeRunState['activity'] & { activity?: unknown }) | null | undefined;
  const text = typeof a?.activity === 'string' && a.activity.trim() ? a.activity : (a?.phase ?? '');
  return text.trim();
}

function firstLine(s: string | null | undefined): string {
  return (s ?? '').split('\n').map((l) => l.trim()).find(Boolean) ?? '';
}

/** One step's overlay. `runState` is the run's state, so a never-reached
 *  step of a finished run says "Not run". */
export function nodeOverlay(n: NodeRunState, opts: { now: number; kind?: string; runState?: ReturnType<typeof fallbackState>; approvalNodeId?: string | null }): NodeOverlay {
  const w = stepWord(n, { now: opts.now, run: opts.runState, kind: opts.kind, showDuration: false });
  const running = n.status === 'running';
  const needsYou = running && (n.phase === 'needs_you' || opts.approvalNodeId === n.node_id);
  const started = n.started_at ? Date.parse(n.started_at) : NaN;
  const time = n.duration_ms != null && !running ? stepDuration(n.duration_ms)
    : running && Number.isFinite(started) && opts.now >= started ? elapsed(opts.now - started) : '';
  const line = running
    ? (n.phase === 'waiting' ? (n.wait?.text ?? '') : needsYou ? (n.attention?.text ?? 'Waiting for your approval') : activityLine(n))
    : n.status === 'error' ? firstLine(n.brief) || firstLine(n.error) : firstLine(n.brief);
  const word = needsYou ? 'Needs you' : w.word.replace(/\s+\d.*$/, '') || 'Not started';
  const tone: OverlayTone = needsYou ? 'warning' : n.status === 'error' ? 'danger' : n.status === 'success' ? 'success' : '';
  return { status: n.status, icon: needsYou ? 'hand' : GLYPH_ICONS[w.glyph], word, tone, time, line: line.slice(0, 140), needsYou };
}

/** Every drawn step's overlay, keyed by node id. Steps the run never recorded
 *  (added after the run's version) get none. */
export function runOverlay(run: WorkflowRun, graph: WorkflowGraph, now: number): Record<string, NodeOverlay> {
  const kinds = new Map(graph.nodes.map((n) => [n.id, n.kind]));
  const runState = run.overview?.state ?? fallbackState(run.status, run.waiting_approval);
  const out: Record<string, NodeOverlay> = {};
  for (const n of run.nodes) {
    if (!kinds.has(n.node_id)) continue;
    out[n.node_id] = nodeOverlay(n, { now, kind: kinds.get(n.node_id), runState, approvalNodeId: run.waiting_approval ? run.approval_node_id : null });
  }
  return out;
}

export function isLiveRun(status: string): boolean {
  return status === 'pending' || status === 'running';
}

/** The run's word for the banner: "Working 3m", "Needs you", "Failed". */
export function runBannerWord(run: Pick<WorkflowRun, 'status' | 'overview' | 'waiting_approval' | 'started_at'>, now: number): { word: string; tone: OverlayTone } {
  const ov = run.overview ?? { state: fallbackState(run.status, run.waiting_approval), attention: [] };
  const w = runWord(ov, { startedAt: run.started_at, now, raw: run.status });
  return { word: w.word, tone: (w.tone || '') as OverlayTone };
}

/** Which run the canvas shows when the editor opens: the run it was opened
 *  from, else this workflow's newest live run, else none. */
export function initialOverlayRun(
  workflowId: string,
  active: readonly Pick<ActiveWorkflowRun, 'run_id' | 'workflow_id' | 'status' | 'started_at'>[],
  fromRun: { workflowId: string; runId: string } | null,
): string | null {
  if (fromRun?.workflowId === workflowId) return fromRun.runId;
  const live = active.filter((r) => r.workflow_id === workflowId && isLiveRun(r.status));
  live.sort((a, b) => Date.parse(b.started_at) - Date.parse(a.started_at));
  return live[0]?.run_id ?? null;
}

/** A run picker row: "Failed · 3h ago" (the caller passes `ago`). */
export function runPickLabel(r: Pick<WorkflowRun, 'status' | 'overview' | 'started_at'>, now: number, ago: (iso: string) => string): string {
  const { word } = runBannerWord({ ...r, waiting_approval: false }, now);
  return `${word.replace(/(\s·)?\s+\d.*$/, '')} · started ${ago(r.started_at)}`;
}
