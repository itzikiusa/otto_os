// Factory's pure model: the queue's groups and filters, the board's columns,
// the state words (never colour alone), the item page's default stage, and
// the time / cost / agent lines. Import-free apart from the shared word and
// number helpers, so node:test covers it (unit/factoryModel.test.ts).
import type { WordTone } from '../../lib/statusWords.ts';
import { formatDuration } from '../../lib/components/run/runFormat.ts';
import { formatCount, formatUsd } from '../../lib/metric-format.ts';
import { plural } from '../../lib/plural.ts';
import type { FlowSpend } from '../../lib/api/types/thread-flows.ts';
import type {
  FactoryAutonomy,
  FactoryControlAction,
  FactoryCost,
  FactoryDepth,
  FactoryEstimate,
  FactoryFinding,
  FactoryItemDetail,
  FactoryItemSummary,
  FactoryKind,
  FactoryPrRef,
  FactoryStage,
  FactoryState,
  StageStatus,
} from '../../lib/api/types/factory.ts';

/** A pull request's state as its Git host reports it now. The daemon records
 *  only what it opened, so the Ship view asks the host. An answer about another
 *  pull request (the repository was re-pointed) changes nothing. */
export function prStateOnHost(pr: FactoryPrRef, host: { url: string; state: string; draft?: boolean | null }): FactoryPrRef['state'] {
  if (host.url !== pr.url) return pr.state;
  if (host.state === 'merged') return 'merged';
  if (host.state === 'declined') return 'closed';
  if (host.draft == null) return pr.state;
  return host.draft ? 'draft' : 'open';
}

/** The six stages offered in slice 1 (`deploy` exists in the type only). */
export const STAGES: readonly FactoryStage[] = ['spec', 'plan', 'build', 'verify', 'review', 'ship'];
export const STAGE_LABEL: Record<FactoryStage, string> = {
  spec: 'Spec', plan: 'Plan', build: 'Build', verify: 'Verify', review: 'Review', ship: 'Ship', deploy: 'Deploy',
};
export const KIND_LABEL: Record<FactoryKind, string> = { feature: 'Feature', bug: 'Bug', performance: 'Performance', chore: 'Chore' };
export const DEPTH_LABEL: Record<FactoryDepth, string> = { quick: 'Quick', standard: 'Standard', deep: 'Deep' };
export const AUTONOMY_LABEL: Record<FactoryAutonomy, string> = {
  ask_every_gate: 'Ask at every gate',
  ask_before_ship: 'Ask before shipping',
  hands_off: 'Hands-off until a PR is ready',
};

/** The glyph a state draws (lib/components/StatusGlyph's vocabulary). */
export type StateGlyph = 'success' | 'failed' | 'needs' | 'running' | 'queued' | 'idle';
export interface StateWord { word: string; tone: WordTone; glyph: StateGlyph }

const STATE_WORDS: Record<FactoryState, StateWord> = {
  queued: { word: 'Queued', tone: '', glyph: 'queued' },
  running: { word: 'Working', tone: '', glyph: 'running' },
  needs_you: { word: 'Needs you', tone: 'warning', glyph: 'needs' },
  waiting: { word: 'Waiting', tone: '', glyph: 'queued' },
  failing: { word: 'Failing', tone: 'danger', glyph: 'failed' },
  paused: { word: 'Paused', tone: '', glyph: 'idle' },
  done: { word: 'Done', tone: 'success', glyph: 'success' },
  stopped: { word: 'Stopped', tone: '', glyph: 'idle' },
  failed: { word: 'Failed', tone: 'danger', glyph: 'failed' },
};
export function stateWord(state: FactoryState): StateWord {
  return STATE_WORDS[state] ?? { word: state, tone: '', glyph: 'idle' };
}

/** Queued, but out of the start queue: nothing starts it but a person. */
export function isHeld(it: Pick<FactoryItemSummary, 'state' | 'now'> & Partial<Pick<FactoryItemSummary, 'held' | 'position'>>): boolean {
  return it.state === 'queued' && (it.held ?? (!it.position && it.now !== 'Starting'));
}
const HELD: StateWord = { word: 'On hold', tone: '', glyph: 'idle' };
/** An item's state word: its state, and "On hold" for one that waits outside the queue. */
export function itemWord(it: Parameters<typeof isHeld>[0]): StateWord {
  return isHeld(it) ? HELD : stateWord(it.state);
}

const STAGE_STATUS_WORDS: Record<StageStatus, StateWord> = {
  pending: { word: 'Not started', tone: '', glyph: 'idle' },
  running: { word: 'Working', tone: '', glyph: 'running' },
  needs_you: { word: 'Needs you', tone: 'warning', glyph: 'needs' },
  failing: { word: 'Failing', tone: 'danger', glyph: 'failed' },
  done: { word: 'Done', tone: 'success', glyph: 'success' },
  skipped: { word: 'Skipped', tone: '', glyph: 'idle' },
};
export function stageStatusWord(s: StageStatus, ended = false): StateWord {
  // Nothing is still trying once the item has ended.
  if (s === 'failing' && ended) return STATE_WORDS.failed;
  return STAGE_STATUS_WORDS[s] ?? { word: s, tone: '', glyph: 'idle' };
}

type StageCell = { stage: FactoryStage; status: StageStatus };
/** What the track and the lifecycle show per stage. A person stopped the item:
 *  the stage it was in is "Stopped", and the ones after it never started; the
 *  daemon marks all of them skipped (or failing). */
export function shownStages(it: { state: FactoryState; stage: FactoryStage; stages: readonly StageCell[] }): { stage: FactoryStage; status: StageStatus | 'stopped'; word: StateWord }[] {
  const track = it.stages.filter((s) => s.stage !== 'deploy');
  const open = (s: StageCell | undefined): boolean => !!s && s.status !== 'done';
  const at = it.state !== 'stopped' ? null : (open(track.find((s) => s.stage === it.stage)) ? it.stage : (track.find(open)?.stage ?? null));
  const from = track.findIndex((s) => s.stage === at);
  return track.map((s, i) => {
    if (at === null || i < from || s.status === 'done') return { ...s, word: stageStatusWord(s.status, isFinished(it.state)) };
    if (i === from) return { ...s, status: 'stopped', word: STATE_WORDS.stopped };
    return { ...s, status: 'pending', word: STAGE_STATUS_WORDS.pending };
  });
}

/** Paused by a restart of Otto, not by a person: it keeps its slot and waits for a Resume. */
export const isInterrupted = (it: Pick<FactoryItemSummary, 'state' | 'paused_by'>): boolean => it.state === 'paused' && it.paused_by === 'restart';
/** The item waits for a person before it goes on (the badge counts it). */
export const asksYou = (it: Pick<FactoryItemSummary, 'state' | 'paused_by'>): boolean => it.state === 'needs_you' || isInterrupted(it) || (it.state === 'paused' && it.paused_by === 'limit');

export const FINISHED: ReadonlySet<FactoryState> = new Set(['done', 'stopped', 'failed']);
export const isFinished = (s: FactoryState): boolean => FINISHED.has(s);

// ── Queue ────────────────────────────────────────────────────────────────

export type QueueGroupId = 'needs' | 'progress' | 'waiting' | 'held' | 'finished' | 'stopped';
export const QUEUE_GROUPS: readonly { id: QueueGroupId; label: string }[] = [
  { id: 'needs', label: 'Needs you' },
  { id: 'progress', label: 'In progress' },
  { id: 'waiting', label: 'Waiting' },
  { id: 'held', label: 'On hold' },
  { id: 'stopped', label: 'Stopped or failed' },
  { id: 'finished', label: 'Finished this week' },
];
const WEEK_MS = 7 * 86_400_000;

/** Where a row sits in the queue; null = finished more than a week ago. */
export function queueGroup(it: FactoryItemSummary, nowMs: number): QueueGroupId | null {
  switch (it.state) {
    case 'needs_you':
      return 'needs';
    case 'running':
    case 'failing':
      return 'progress';
    case 'paused':
      return asksYou(it) ? 'needs' : 'waiting';
    case 'waiting':
      return 'waiting';
    case 'queued':
      return isHeld(it) ? 'held' : 'waiting';
    case 'stopped':
    case 'failed':
      return 'stopped';
    case 'done': {
      const at = Date.parse(it.finished_at ?? it.updated_at);
      return Number.isFinite(at) && nowMs - at > WEEK_MS ? null : 'finished';
    }
    default:
      return 'waiting';
  }
}

/** Failing first inside a group, then the most recently changed. */
function rowOrder(a: FactoryItemSummary, b: FactoryItemSummary): number {
  const fa = a.state === 'failing' ? 0 : 1;
  const fb = b.state === 'failing' ? 0 : 1;
  if (fa !== fb) return fa - fb;
  // Queued items stand in the order they will start, after the started ones.
  const pa = a.position ?? 0;
  const pb = b.position ?? 0;
  if (pa !== pb) return pa - pb;
  return b.updated_at < a.updated_at ? -1 : b.updated_at > a.updated_at ? 1 : 0;
}

export interface QueueGroup { id: QueueGroupId; label: string; items: FactoryItemSummary[] }
/** The non-empty groups in queue order ("Needs you" once, at the top). */
export function groupQueue(items: readonly FactoryItemSummary[], nowMs: number): QueueGroup[] {
  const by = new Map<QueueGroupId, FactoryItemSummary[]>();
  for (const it of items) {
    const g = queueGroup(it, nowMs);
    if (!g) continue;
    const list = by.get(g) ?? [];
    list.push(it);
    by.set(g, list);
  }
  return QUEUE_GROUPS.flatMap(({ id, label }) => {
    const list = by.get(id);
    return list?.length ? [{ id, label, items: [...list].sort(rowOrder) }] : [];
  });
}

/** Every word of `q` occurs in `text`, in any order. */
export function matchesWords(text: string, q: string): boolean {
  const t = text.toLowerCase();
  return q.toLowerCase().split(/\s+/).every((w) => t.includes(w));
}

export interface QueueFilter { repo: string | null; mine: boolean; me: string | null; q: string }
export function filterItems(items: readonly FactoryItemSummary[], f: QueueFilter): FactoryItemSummary[] {
  return items.filter((it) => {
    if (f.repo && it.repo_id !== f.repo) return false;
    if (f.mine && f.me && it.created_by !== f.me) return false;
    return matchesWords(`${it.key} ${it.title} ${it.repo_name ?? ''} ${KIND_LABEL[it.kind]} ${it.flow_name ?? ''} ${itemWord(it).word} ${it.now}`, f.q);
  });
}

/** Distinct repositories of the list (for the filter), by name. */
export function reposOf(items: readonly FactoryItemSummary[]): { id: string; name: string }[] {
  const seen = new Map<string, string>();
  for (const it of items) if (it.repo_id && !seen.has(it.repo_id)) seen.set(it.repo_id, it.repo_name ?? it.repo_id);
  return [...seen].map(([id, name]) => ({ id, name })).sort((a, b) => a.name.localeCompare(b.name));
}

// ── Board ────────────────────────────────────────────────────────────────

export type BoardColumnId = 'spec_plan' | 'build' | 'verify' | 'review' | 'ship';
export const BOARD_COLUMNS: readonly { id: BoardColumnId; label: string }[] = [
  { id: 'spec_plan', label: 'Spec & plan' },
  { id: 'build', label: 'Build' },
  { id: 'verify', label: 'Verify' },
  { id: 'review', label: 'Review' },
  { id: 'ship', label: 'Ship' },
];
export function boardColumn(stage: FactoryStage): BoardColumnId {
  if (stage === 'spec' || stage === 'plan') return 'spec_plan';
  if (stage === 'deploy') return 'ship';
  return stage;
}
/** Board columns of the items still in the queue (finished > a week ago leave). */
export function boardColumns(items: readonly FactoryItemSummary[], nowMs: number): { id: BoardColumnId; label: string; items: FactoryItemSummary[] }[] {
  const cols = BOARD_COLUMNS.map((c) => ({ ...c, items: [] as FactoryItemSummary[] }));
  for (const it of items) {
    if (!queueGroup(it, nowMs)) continue;
    cols.find((c) => c.id === boardColumn(it.stage))!.items.push(it);
  }
  for (const c of cols) c.items.sort((a, b) => (a.state === 'needs_you' ? 0 : 1) - (b.state === 'needs_you' ? 0 : 1) || rowOrder(a, b));
  return cols;
}

// ── Track ────────────────────────────────────────────────────────────────

/** The six-step track's text alternative: "Spec done, Plan done, Build working, …". */
export function trackText(stages: readonly { stage: FactoryStage; word: StateWord }[]): string {
  return stages.map((s) => `${STAGE_LABEL[s.stage]} ${s.word.word.toLowerCase()}`).join(', ');
}

/** What a restart left behind, in one line. */
export const INTERRUPTED_LINE = 'Otto restarted while it ran. Resume it to go on.';
/** What "On hold" means, in one line. */
export const HELD_LINE = 'Waits until you start it';

// ── The start queue ──────────────────────────────────────────────────────

/** The items that hold a slot now, how many of them wait for a person, and the workspace's limit; null = not known. */
export interface Slots { running: number; max: number; asks?: number }
export const isFull = (s: Slots | null | undefined): boolean => !!s && s.running >= s.max;
/** Who holds the slots: "2 working, 1 waiting for you (holds a slot)". */
export function slotLine(s: Slots): string {
  const asks = Math.min(s.asks ?? 0, s.running);
  const working = s.running - asks;
  return [working || !asks ? `${working} working` : '', asks ? `${asks} waiting for you (${asks === 1 ? 'holds a slot' : 'each holds a slot'})` : ''].filter(Boolean).join(', ');
}
/** What "Start now" does to the limit, when it goes over it. */
export function overLimit(s: Slots | null | undefined): string | null {
  if (!s || !isFull(s)) return null;
  return `This goes over the limit of ${s.max}: ${slotLine(s)}.`;
}

export interface ItemAction {
  id: 'start' | 'run_next' | 'hold' | 'queue' | 'continue' | 'resume' | 'start_over';
  /** The daemon's verb. */
  control: FactoryControlAction;
  label: string;
  hint: string;
}
/** The action that gets an item going again (drawn with the play glyph). */
export const isGo = (a: Pick<ItemAction, 'id'>): boolean => a.id === 'start' || a.id === 'continue' || a.id === 'resume';
const START_OVER: ItemAction = { id: 'start_over', control: 'start_over', label: 'Start over', hint: 'Runs the same request again from the beginning, on a new branch. The earlier branch stays.' };
/** What moves an item that does not run: a waiting, held, paused, stopped or failed one. */
export function startActions(it: Pick<FactoryItemSummary, 'state' | 'now' | 'stages'> & Partial<Pick<FactoryItemDetail, 'held' | 'position' | 'flow_run_id' | 'can_continue' | 'can_start_over'>>, slots?: Slots | null): ItemAction[] {
  if (it.state === 'failed') {
    const run = it.flow_run_id !== undefined ? !!it.flow_run_id : it.stages.some((s) => s.status !== 'pending');
    return [
      ...(it.can_continue === false ? [] : [{ id: 'continue', control: 'retry', ...(run
        ? { label: 'Continue', hint: 'Runs the failed step again and goes on from there. Finished work is kept.' }
        : { label: 'Try again', hint: 'It never started. Starts it now, with its set-up as it is.' }) } satisfies ItemAction]),
      ...(run && it.can_start_over ? [START_OVER] : []),
    ];
  }
  if (it.state === 'paused') return [{ id: 'resume', control: 'resume', label: 'Resume', hint: 'Goes on from the step it was in.' }];
  // A stopped run can't go on: the way forward is a new one.
  if (it.state === 'stopped') return it.can_start_over === false ? [] : [START_OVER];
  if (it.state !== 'queued' || (!it.position && !isHeld(it))) return [];
  const start: ItemAction = { id: 'start', control: 'resume', label: 'Start now', hint: overLimit(slots) ?? 'Starts it now, ahead of the queue.' };
  if (isHeld(it)) return [start, { id: 'queue', control: 'queue', label: 'Put in the queue', hint: 'It starts by itself when a slot is free.' }];
  return [
    start,
    ...((it.position ?? 0) > 1 ? [{ id: 'run_next', control: 'run_next', label: 'Run next', hint: 'Moves it to the front: it takes the next free slot.' } satisfies ItemAction] : []),
    { id: 'hold', control: 'hold', label: 'Hold', hint: 'Takes it out of the queue until you put it back or start it.' },
  ];
}

/** Why it waits. "3 of 2 running" beside "0 working" puzzles: say so when one that waits for a person holds a slot. */
export function queueReason(reason: string | null | undefined, slots?: Slots | null): string | null {
  const r = reason?.trim() || null;
  return r && slots?.asks && /^waiting for a free slot\b/i.test(r) ? `Waiting for a free slot: ${slotLine(slots)}` : r;
}
/** Where a queued item stands: "2nd in the queue · Waiting for a free slot: 3 of 3 running". */
export function queueLine(it: Partial<Pick<FactoryItemSummary, 'position' | 'queue_reason'>>, slots?: Slots | null): string | null {
  const reason = queueReason(it.queue_reason, slots);
  if (it.position) return [`${ordinal(it.position)} in the queue`, reason].filter(Boolean).join(' · ');
  return reason;
}
function ordinal(n: number): string {
  const t = n % 100;
  return `${n}${t > 10 && t < 14 ? 'th' : (['th', 'st', 'nd', 'rd'][n % 10] ?? 'th')}`;
}

/** A queue row's "now" line, saying the wait once: the daemon's `now`, plus
 *  what it waits on — unless `now` already names it, or `now` is itself a
 *  "Waiting…" line, which the more specific `waiting_on` replaces. */
export function nowLine(it: Pick<FactoryItemSummary, 'now' | 'waiting_on'> & Partial<Pick<FactoryItemSummary, 'state' | 'paused_by' | 'held' | 'position' | 'queue_reason'>>, slots?: Slots | null): string {
  if (it.state && isInterrupted({ state: it.state, paused_by: it.paused_by })) return INTERRUPTED_LINE;
  if (it.state && isHeld({ ...it, state: it.state })) return HELD_LINE;
  const queue = it.state === 'queued' ? queueLine(it, slots) : null;
  if (queue) return queue;
  const w = it.waiting_on?.trim();
  if (!w || it.now.toLowerCase().includes(w.toLowerCase())) return it.now;
  if (!it.now.trim() || /^waiting\b/i.test(it.now.trim())) return `Waiting on ${w}`;
  return `${it.now} · Waiting on ${w}`;
}

// ── Numbers ──────────────────────────────────────────────────────────────

/** An item's time is the time agents worked on it; the wait shows in its tooltip. */
export const workTime = (it: Pick<FactoryItemSummary, 'active_secs'>): string => formatDuration(it.active_secs);
export const workTimeTitle = (it: Pick<FactoryItemSummary, 'active_secs' | 'elapsed_secs' | 'finished_at'>): string =>
  `Agents worked for ${formatDuration(it.active_secs)}, added up over all of them. ${formatDuration(it.elapsed_secs)} in all, waiting included${it.finished_at ? '' : ', since it was created'}.`;

export { formatDuration, agentTime, quietLabel, agentIsLive, checkRunBy } from '../../lib/components/run/runFormat.ts';

/** "≈$1.40" when estimated, "$1.40" when exact, "12.3k tokens" with no price. */
export function costLabel(c: FactoryCost | null | undefined): string {
  // Nothing was spent yet: no "≈$0".
  if (!c || (!c.usd && !c.tokens_in && !c.tokens_out)) return '';
  if (c.usd == null) {
    const t = c.tokens_in + c.tokens_out;
    return t > 0 ? `${formatCount(t)} tokens` : '';
  }
  return `${c.estimated ? '≈' : ''}${formatUsd(c.usd)}`;
}
/** Screen-reader / tooltip spelling of the same. */
export function costTitle(c: FactoryCost | null | undefined): string {
  if (!c) return '';
  const tokens = `${formatCount(c.tokens_in)} tokens in, ${formatCount(c.tokens_out)} out`;
  if (c.usd == null) return `${tokens}. No price is known for this model.`;
  return `${c.estimated ? 'Estimated from token counts' : 'Exact cost'}: ${formatUsd(c.usd)} (${tokens})`;
}

/** "211k new, 4M cached": what its agents used, the new tokens apart from what the cache served. */
export function tokensLabel(spent: readonly FlowSpend[] | null | undefined): string {
  const t = tokenSums(spent);
  const fresh = t.fresh_input + t.cache_write + t.output;
  return fresh || t.cache_read ? `${formatCount(fresh)} new, ${formatCount(t.cache_read)} cached` : '';
}
export function tokensTitle(spent: readonly FlowSpend[] | null | undefined): string {
  const t = tokenSums(spent);
  const calls = t.model_calls ? ` ${plural(t.model_calls, 'request')} to the model.` : '';
  return `Input: ${formatCount(t.fresh_input)} fresh, ${formatCount(t.cache_write)} kept in the cache, ${formatCount(t.cache_read)} read from it. Output: ${formatCount(t.output)}.${calls}`;
}
const TOKENS = ['fresh_input', 'cache_write', 'cache_read', 'output', 'model_calls'] as const;
const tokenSums = (spent: readonly FlowSpend[] | null | undefined): Record<(typeof TOKENS)[number], number> =>
  Object.fromEntries(TOKENS.map((k) => [k, (spent ?? []).reduce((n, s) => n + (s[k] ?? 0), 0)])) as Record<(typeof TOKENS)[number], number>;

/** "About 20–40 min · ≈$2.00–$5.00", or "No estimate yet". */
export function estimateLabel(e: FactoryEstimate | null | undefined): string {
  if (!e) return 'No estimate yet';
  const mins = e.mins_low === e.mins_high ? `${e.mins_low} min` : `${e.mins_low}–${e.mins_high} min`;
  const usd = e.usd_low != null && e.usd_high != null ? ` · ≈${formatUsd(e.usd_low)}–${formatUsd(e.usd_high)}` : '';
  return `About ${mins}${usd}`;
}

// ── Item page ────────────────────────────────────────────────────────────

/** The stages, the Result, and the item's own two pages: its settings and the full run. */
export type ItemView = FactoryStage | 'result' | 'setup' | 'run';

/** Who stopped the item, from its log: "You stopped this", "Dana stopped this:
 *  not needed any more", or just that it was. */
export function stoppedLine(d: Pick<FactoryItemDetail, 'state' | 'log'>, mine: readonly (string | null | undefined)[]): string | null {
  if (d.state !== 'stopped') return null;
  const e = d.log.findLast((x) => x.by === 'you' && /^Stopped(:|$)/.test(x.text));
  if (!e) return 'This was stopped';
  const why = e.text.slice('Stopped'.length).replace(/^:\s*/, '').trim();
  const who = !e.by_name ? 'Someone' : mine.includes(e.by_name) ? 'You' : e.by_name;
  return `${who} stopped this${why ? `: ${why}` : ''}`;
}

/** The open gate the item waits on, if any. */
export function openGate(d: Pick<FactoryItemDetail, 'gates'>) {
  return d.gates.find((g) => g.status === 'open') ?? null;
}

/** What the item page opens on: the Result of a finished item; otherwise the
 *  stage that needs you, else the running (or failing) stage, else the item's stage. */
export function defaultView(d: Pick<FactoryItemDetail, 'state' | 'stage' | 'gates' | 'stage_info' | 'result'>): ItemView {
  if (d.result && isFinished(d.state)) return 'result';
  const gate = openGate(d);
  if (gate) return gate.stage;
  const needs = d.stage_info.find((s) => s.status === 'needs_you');
  if (needs) return needs.stage;
  const live = d.stage_info.find((s) => s.status === 'running' || s.status === 'failing');
  if (live) return live.stage;
  if (d.result) return 'result';
  return d.stage;
}

export const FINDING_STATE: Record<FactoryFinding['status'], string> = {
  open: 'Open', fixing: 'Being fixed', fixed: 'Fixed', dismissed: 'Dismissed', accepted: 'Accepted as a known issue',
};
const FINDING_ORDER: FactoryFinding['status'][] = ['open', 'fixing', 'accepted', 'fixed', 'dismissed'];
const SEVERITY_ORDER: FactoryFinding['severity'][] = ['critical', 'major', 'minor', 'note'];
/** Findings grouped by status, open first; most severe first inside a group. */
export function groupFindings(fs: readonly FactoryFinding[]): { status: FactoryFinding['status']; label: string; items: FactoryFinding[] }[] {
  return FINDING_ORDER.flatMap((status) => {
    const items = fs.filter((f) => f.status === status).sort((a, b) => SEVERITY_ORDER.indexOf(a.severity) - SEVERITY_ORDER.indexOf(b.severity));
    return items.length ? [{ status, label: FINDING_STATE[status], items }] : [];
  });
}

/** True when `incoming` may replace `held` (a slower, older answer never lands last). */
export function isNewer(held: { rev: number } | null | undefined, incoming: { rev: number }): boolean {
  return !held || incoming.rev >= held.rev;
}

/** Replace (or add) a row in the list, keeping the list's order. */
export function upsertRow(list: readonly FactoryItemSummary[], row: FactoryItemSummary): FactoryItemSummary[] {
  const i = list.findIndex((r) => r.id === row.id);
  if (i < 0) return [row, ...list];
  if (!isNewer(list[i], row)) return list as FactoryItemSummary[];
  const next = list.slice();
  next[i] = row;
  return next;
}

/** The list row a detail carries (the detail extends the summary). */
export function summaryOf(d: FactoryItemDetail): FactoryItemSummary {
  const { id, key, workspace_id, title, kind, source, repo_id, repo_name, stage, state, now, waiting_on, open_gates, stages,
    created_by, created_at, updated_at, finished_at, elapsed_secs, active_secs, cost, pr, rev, flow_name, position, queue_reason, held } = d;
  return { id, key, workspace_id, title, kind, source, repo_id, repo_name, stage, state, now, waiting_on, open_gates, stages,
    created_by, created_at, updated_at, finished_at, elapsed_secs, active_secs, cost, pr, rev,
    // The detail names its flow in full; the row carries the name.
    flow_name: flow_name ?? d.flow?.name ?? null, position, queue_reason, held };
}
