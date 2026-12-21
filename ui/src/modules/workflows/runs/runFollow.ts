// Following a live run (the run page's "Now" strip and "Follow live"): every
// agent at work right now — steps, the threads they opened, their sub-agents —
// with what it is doing, its time against its limit and how long it has been
// quiet; which step the pane follows (the one it already follows while that
// one is still live, so the pane never jumps mid-read); and when to hold the
// pane still because the person is reading. Pure; unit-tested in
// ui/unit/workflowRunFollow.test.ts.
import type { NodeActivity, NodeRunState, RunState, WorkflowGraph } from '../../../lib/api/types';
import { elapsed } from '../../../lib/statusWords.ts';
import { liveActivity, stepRowTiming } from './runWords.ts';
import { defaultSelection, entrySteps, RESULT, type StepEntry, type StepItem } from './stepOrder.ts';

/** A step is "quiet" once it reported no progress for longer than this. */
export const QUIET_AFTER_MS = 60_000;
/** The pane holds still this long after the person last scrolled, clicked or typed in it. */
export const HOLD_AFTER_INPUT_MS = 5_000;

const t = (iso: string | null | undefined): number => (iso ? Date.parse(iso) || 0 : 0);

/** How long a running step has said nothing, once that is over a minute
 *  (its last progress or its last words, whichever is newer); null when it
 *  is not quiet or the daemon does not say. */
export function quietMs(a: Pick<NodeActivity, 'last_progress_at'> & Partial<Pick<NodeActivity, 'live'>> | null | undefined, now: number): number | null {
  const last = Math.max(t(a?.last_progress_at), t(a?.live?.last_activity_at));
  if (!last) return null;
  const ms = now - last;
  return ms > QUIET_AFTER_MS ? ms : null;
}

/** "Quiet for 4m". */
export function quietWords(ms: number): string {
  return `Quiet for ${elapsed(ms)}`;
}

/** A step's own time limit (its `timeout_s` parameter), seconds; null when unset. */
export function stepLimitS(graph: WorkflowGraph | null | undefined, nodeId: string): number | null {
  const v = (graph?.nodes.find((n) => n.id === nodeId)?.params as Record<string, unknown> | null | undefined)?.timeout_s;
  return typeof v === 'number' && v > 0 ? v : null;
}

/** One agent at work, as the Now strip lists it. */
export interface NowAgent {
  key: string;
  nodeId: string;
  /** The thread row to open under the step (a reviewer, a sub-thread); null = the step itself. */
  childId: string | null;
  label: string;
  /** The step it belongs to, for a sub-agent's row. */
  stepName: string | null;
  provider: string | null;
  activity: string;
  /** "4m of 10m", "38s". */
  time: string;
  quietMs: number | null;
  holdReason: string | null;
  needsYou: boolean;
}

const liveChild = (s: string) => s === 'running' || s === 'needs_you';

/** Every agent working right now, in the steps' order: a running step, then
 *  the threads it opened and its sub-agents. Steps still waiting for a slot
 *  or queued are not at work and are left out, and so is what waits on the
 *  person (the Needs-you stack shows it). */
export function nowAgents(steps: readonly StepItem[], now: number, graph?: WorkflowGraph | null): NowAgent[] {
  const out: NowAgent[] = [];
  for (const s of steps) {
    const n = s.node;
    if (n.status !== 'running' || n.phase === 'queued' || n.phase === 'waiting') continue;
    const provider = n.thread?.provider ?? null;
    // A step waiting on the person is in the Needs-you stack, not at work
    // (its threads and sub-agents still at work are listed below).
    if (n.phase !== 'needs_you' && !n.attention) out.push({
      key: s.id,
      nodeId: s.id,
      childId: null,
      label: s.name,
      stepName: null,
      provider,
      activity: liveActivity(n.activity),
      time: stepRowTiming(n, now, stepLimitS(graph, s.id)),
      quietMs: quietMs(n.activity, now),
      holdReason: n.activity?.hold_reason?.trim() || null,
      needsYou: false,
    });
    for (const c of n.children ?? []) {
      if (!liveChild(c.status) || c.status === 'needs_you') continue;
      out.push({
        key: `${s.id}:c:${c.id}`,
        nodeId: s.id,
        childId: c.id,
        label: c.label,
        stepName: s.name,
        provider: c.provider || null,
        activity: c.note ?? '',
        time: c.started_at ? elapsed(now - t(c.started_at)) : '',
        quietMs: null,
        holdReason: null,
        needsYou: false,
      });
    }
    for (const a of n.activity?.subagents ?? []) {
      if (a.status !== 'running') continue;
      out.push({
        key: `${s.id}:a:${a.id}`,
        nodeId: s.id,
        childId: null,
        label: a.description || 'Sub-agent',
        stepName: s.name,
        provider,
        activity: '',
        time: a.started_at ? elapsed(now - t(a.started_at)) : '',
        quietMs: null,
        holdReason: null,
        needsYou: false,
      });
    }
  }
  return out;
}

export type Selection = { node: string; child: string | null };

const stillLive = (n: NodeRunState): boolean => n.status === 'running';

/** What the pane shows while "Follow live" is on: the step (or thread) it
 *  already follows as long as that one is still at work — a second agent
 *  starting never pulls the pane away — else the run's default for its state
 *  (the newest live step, the waiting one, the failure, the Result). */
export function followTarget(prev: Selection | null, state: RunState, entries: readonly StepEntry[], failedNodeId?: string): Selection {
  if (prev && prev.node !== RESULT) {
    const s = entries.flatMap(entrySteps).find((x) => x.id === prev.node);
    if (s && stillLive(s.node)) {
      if (!prev.child) return prev;
      const c = s.node.children?.find((x) => x.id === prev.child || x.thread_id === prev.child);
      if (c && liveChild(c.status)) return prev;
      return { node: prev.node, child: null };
    }
  }
  return defaultSelection(state, entries, failedNodeId);
}

/** Hold the followed pane still: the person scrolled, clicked or typed in
 *  it a moment ago, or has text selected in it. */
export function holdFollow(o: { lastInputAt: number; now: number; selecting: boolean }): boolean {
  return o.selecting || (o.lastInputAt > 0 && o.now - o.lastInputAt < HOLD_AFTER_INPUT_MS);
}

/** The steps a pause stops (and that start over on Resume), by name: the
 *  daemon's `pause_restarts` (step ids with work in flight) when it sends
 *  them, else every running step that is not queued or waiting. */
export function inFlightSteps(steps: readonly StepItem[], pauseRestarts?: readonly string[] | null): string[] {
  if (pauseRestarts) return pauseRestarts.map((id) => steps.find((s) => s.id === id)?.name ?? id);
  return steps.filter((s) => s.node.status === 'running' && s.node.phase !== 'queued' && s.node.phase !== 'waiting').map((s) => s.name);
}
