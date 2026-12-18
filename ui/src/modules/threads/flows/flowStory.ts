// The flow's story (docs/features/thread-flows.md, "The story"): the run in
// the order it happened, built from the snapshot alone. Each worker thread is
// one entry (every flow turn in it, oldest first) under the stage that opened
// it; questions, check decisions, review scores and pull requests sit between
// them by time. Pure: unit/flowStory.test.ts loads it.
import type { FlowRunSnapshot, ThreadFlowAgent, ThreadFlowCheck, ThreadFlowQuestion, ThreadFlowStep } from '../../../lib/api/types';
import { reviewRounds, type ReviewRound } from './flowModel';

export interface StoryEntry {
  kind: 'thread';
  /** The worker thread, or the turn's own id before it has one. */
  key: string;
  sessionId: string | null;
  /** The flow's turns in this thread, oldest first. */
  turns: ThreadFlowAgent[];
  at: string;
  round: number | null;
  /** A flow turn is running in this thread now. */
  live: boolean;
  activeSecs: number;
  tokens: number;
}

export type StoryEvent =
  | { kind: 'question'; key: string; at: string; round: number | null; question: ThreadFlowQuestion }
  | { kind: 'decision'; key: string; at: string; round: number | null; check: ThreadFlowCheck }
  | { kind: 'scores'; key: string; at: string; round: number; scores: ReviewRound };

export type StoryItem = StoryEntry | StoryEvent;

export interface StoryStage {
  /** Null: turns no stage claims (an older run's labels). */
  step: ThreadFlowStep | null;
  key: string;
  title: string;
  items: StoryItem[];
}

export interface FlowStory {
  prompt: string;
  at: string;
  stages: StoryStage[];
  /** After every stage: the pull requests. */
  tail: { key: string; at: string; title: string; url: string; number: number }[];
}

const LIVE_AGENT = new Set(['queued', 'running', 'waiting_lock', 'waiting_input', 'stalled']);
/** A flow turn still running in its thread: the engine will read that thread's reply. */
export const turnLive = (a: ThreadFlowAgent): boolean => !a.finished_at && LIVE_AGENT.has(a.status);

/** The round in the engine's job key (`Review · lens-2-security`, `Verify · verifier-3-…`). */
export function agentRound(label: string): number | null {
  const m = /· (?:lens|verify|verifier|leftovers|fix-tasks|triage|check-fixes|explore)-(\d+)(?:-|$)/.exec(label);
  return m ? Number(m[1]) : null;
}

const time = (s: string | null | undefined): number => (s ? Date.parse(s) : NaN);

/** The stage that ran a turn: its label starts with the stage's title; the time window settles a tie. */
function stageOf(steps: readonly ThreadFlowStep[], label: string, at: string): ThreadFlowStep | null {
  const t = time(at);
  const inWindow = (s: ThreadFlowStep) => time(s.started_at) <= t && (!s.finished_at || t <= time(s.finished_at));
  const named = steps.filter((s) => label.startsWith(`${s.title} · `));
  return (named.length === 1 ? named[0] : (named.length ? named : steps).find(inWindow)) ?? null;
}

function stageAt(steps: readonly ThreadFlowStep[], at: string): ThreadFlowStep | null {
  const t = time(at);
  return steps.findLast((s) => time(s.started_at) <= t) ?? null;
}

export function flowStory(snap: FlowRunSnapshot): FlowStory {
  const { run, steps, agents } = snap;
  const stages = new Map<string, StoryStage>();
  const stage = (step: ThreadFlowStep | null): StoryStage => {
    const key = step?.id ?? '';
    let s = stages.get(key);
    if (!s) stages.set(key, (s = { step, key: key || 'other', title: step?.title ?? 'Other', items: [] }));
    return s;
  };
  for (const s of steps) if (s.started_at && s.status !== 'skipped') stage(s);

  const entries = new Map<string, StoryEntry>();
  const entryStage = new Map<StoryEntry, StoryStage>();
  for (const a of [...agents].sort((x, y) => time(x.started_at) - time(y.started_at))) {
    if (a.session_id && a.session_id === run.root_session_id) continue;
    const key = a.session_id ?? a.id;
    const e = entries.get(key);
    if (e) {
      e.turns.push(a);
      continue;
    }
    const entry: StoryEntry = { kind: 'thread', key, sessionId: a.session_id, turns: [a], at: a.started_at, round: agentRound(a.label), live: false, activeSecs: 0, tokens: 0 };
    entries.set(key, entry);
    const st = stage(stageOf(steps, a.label, a.started_at));
    st.items.push(entry);
    entryStage.set(entry, st);
  }
  for (const e of entries.values()) {
    e.live = e.turns.some(turnLive);
    e.activeSecs = e.turns.reduce((n, a) => n + a.active_secs, 0);
    e.tokens = e.turns.reduce((n, a) => n + a.tokens_in + a.tokens_out, 0);
  }

  const stepByKey = new Map(steps.map((s) => [s.step_key, s]));
  for (const q of snap.questions) {
    const step = (q.step_key ? stepByKey.get(q.step_key) : undefined) ?? stageAt(steps, q.created_at);
    stage(step).items.push({ kind: 'question', key: `q:${q.id}`, at: q.created_at, round: null, question: q });
  }
  for (const c of snap.checks ?? []) {
    if (c.decision) stage(stageAt(steps, c.decision.at)).items.push({ kind: 'decision', key: `d:${c.id}`, at: c.decision.at, round: null, check: c });
  }
  // A round's scores close that round's lens reviews.
  const reviewsByRound = new Map<number, StoryEntry[]>();
  for (const e of entries.values()) {
    if (e.round !== null && e.turns[0].role === 'lens_reviewer') {
      let arr = reviewsByRound.get(e.round);
      if (!arr) { arr = []; reviewsByRound.set(e.round, arr); }
      arr.push(e);
    }
  }
  for (const r of reviewRounds(run)) {
    const reviews = reviewsByRound.get(r.round);
    if (!reviews || !reviews.length) continue;
    const ends = reviews.flatMap((e) => e.turns.map((a) => a.finished_at ?? a.started_at));
    const at = ends.reduce((a, b) => (time(b) > time(a) ? b : a));
    const home = entryStage.get(reviews[0])!;
    home.items.push({ kind: 'scores', key: `r:${r.round}`, at, round: r.round, scores: r });
  }

  const order = (s: StoryStage) => time(s.step?.started_at ?? s.items[0]?.at);
  const out = [...stages.values()].sort((a, b) => order(a) - order(b) || (a.step?.step_order ?? 1e9) - (b.step?.step_order ?? 1e9));
  // Stable: an event at the same instant as a turn stays after it.
  for (const s of out) s.items.sort((a, b) => time(a.at) - time(b.at));
  return {
    prompt: run.prompt,
    at: run.created_at,
    stages: out,
    tail: (run.pull_requests ?? []).map((p) => ({ key: `pr:${p.url}`, at: p.created_at, title: p.title, url: p.url, number: p.number })),
  };
}

/** The worker thread a plain Continue of a failed run reads a reply from:
 *  the failed step's latest worker (service.rs apply_control). A JSON report
 *  a person gets there after the failure becomes the step's result. */
export function continueReadsFrom(snap: FlowRunSnapshot): string | null {
  if (snap.run.status !== 'failed') return null;
  const step = snap.steps.find((s) => s.status === 'failed' || s.id === snap.run.current_step_id);
  const since = time(step?.started_at);
  return snap.agents.findLast((a) => a.session_id && !(time(a.started_at) < since))?.session_id ?? null;
}

/** What a person's message to a worker thread does now (null: nothing to add).
 *  While the flow's turn runs there, a steer joins that turn; a queued message
 *  runs as a turn of its own after it, and the engine then asks the thread for
 *  its report again instead of reading the reply to the person
 *  (unattended.rs `person_turn` → engine/agents.rs `FollowUp::Report`). */
export function storyComposer(entry: Pick<StoryEntry, 'live' | 'sessionId'>): string | null {
  if (!entry.sessionId) return 'No thread yet.';
  return entry.live ? 'You can write now: a steered message reaches the agent in this turn, a queued one right after it, and the flow then asks the agent for its report.' : null;
}
