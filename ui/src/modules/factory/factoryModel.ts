// Factory's pure model: the queue's groups and filters, the board's columns,
// the state words (never colour alone), the item page's default stage, and
// the time / cost / agent lines. Import-free apart from the shared word and
// number helpers, so node:test covers it (unit/factoryModel.test.ts).
import type { WordTone } from '../../lib/statusWords.ts';
import { formatCount, formatUsd } from '../../lib/metric-format.ts';
import type {
  FactoryAutonomy,
  FactoryCost,
  FactoryDepth,
  FactoryEstimate,
  FactoryFinding,
  FactoryItemDetail,
  FactoryItemSummary,
  FactoryKind,
  FactoryStage,
  FactoryState,
  StageStatus,
} from '../../lib/api/types/factory.ts';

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

export const FINISHED: ReadonlySet<FactoryState> = new Set(['done', 'stopped', 'failed']);
export const isFinished = (s: FactoryState): boolean => FINISHED.has(s);

// ── Queue ────────────────────────────────────────────────────────────────

export type QueueGroupId = 'needs' | 'progress' | 'waiting' | 'finished' | 'stopped';
export const QUEUE_GROUPS: readonly { id: QueueGroupId; label: string }[] = [
  { id: 'needs', label: 'Needs you' },
  { id: 'progress', label: 'In progress' },
  { id: 'waiting', label: 'Waiting' },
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
    case 'waiting':
    case 'paused':
    case 'queued':
      return 'waiting';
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
  // Queued items stand in the order they will start.
  if (a.position && b.position) return a.position - b.position;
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

export interface QueueFilter { repo: string | null; mine: boolean; me: string | null; q: string }
export function filterItems(items: readonly FactoryItemSummary[], f: QueueFilter): FactoryItemSummary[] {
  const q = f.q.trim().toLowerCase();
  return items.filter((it) => {
    if (f.repo && it.repo_id !== f.repo) return false;
    if (f.mine && f.me && it.created_by !== f.me) return false;
    if (q && !`${it.key} ${it.title} ${it.now} ${it.repo_name ?? ''}`.toLowerCase().includes(q)) return false;
    return true;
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
export function trackText(stages: readonly { stage: FactoryStage; status: StageStatus }[]): string {
  return stages
    .filter((s) => s.stage !== 'deploy')
    .map((s) => `${STAGE_LABEL[s.stage]} ${stageStatusWord(s.status).word.toLowerCase()}`)
    .join(', ');
}

/** Where a queued item stands: "2nd in the queue · Waiting for a free slot: 3 of 3 running". */
export function queueLine(it: Partial<Pick<FactoryItemSummary, 'position' | 'queue_reason'>>): string | null {
  if (it.position) return [`${ordinal(it.position)} in the queue`, it.queue_reason].filter(Boolean).join(' · ');
  return it.queue_reason?.trim() || null;
}
function ordinal(n: number): string {
  const t = n % 100;
  return `${n}${t > 10 && t < 14 ? 'th' : (['th', 'st', 'nd', 'rd'][n % 10] ?? 'th')}`;
}

/** A queue row's "now" line, saying the wait once: the daemon's `now`, plus
 *  what it waits on — unless `now` already names it, or `now` is itself a
 *  "Waiting…" line, which the more specific `waiting_on` replaces. */
export function nowLine(it: Pick<FactoryItemSummary, 'now' | 'waiting_on'> & Partial<Pick<FactoryItemSummary, 'state' | 'position' | 'queue_reason'>>): string {
  const queue = it.state === 'queued' ? queueLine(it) : null;
  if (queue) return queue;
  const w = it.waiting_on?.trim();
  if (!w || it.now.toLowerCase().includes(w.toLowerCase())) return it.now;
  if (!it.now.trim() || /^waiting\b/i.test(it.now.trim())) return `Waiting on ${w}`;
  return `${it.now} · Waiting on ${w}`;
}

// ── Numbers ──────────────────────────────────────────────────────────────

export { formatDuration, agentTime, quietLabel, agentIsLive, checkRunBy } from '../../lib/components/run/runFormat.ts';

/** "≈$1.40" when estimated, "$1.40" when exact, "12.3k tokens" with no price. */
export function costLabel(c: FactoryCost | null | undefined): string {
  if (!c) return '';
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

/** What the Result view may offer: only what the daemon accepts for the
 *  item's state. A failed run resumes from its failed step (flows resume only
 *  Paused or Failed runs); a done or stopped run cannot be restarted. */
export function resultRetry(d: Pick<FactoryItemDetail, 'state' | 'flow_run_id'>): { action: 'retry'; label: string } | null {
  return d.state === 'failed' ? { action: 'retry', label: d.flow_run_id ? 'Retry from the failed step' : 'Try again' } : null;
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
    created_by, created_at, updated_at, finished_at, elapsed_secs, active_secs, cost, pr, rev, flow_name, position, queue_reason } = d;
  return { id, key, workspace_id, title, kind, source, repo_id, repo_name, stage, state, now, waiting_on, open_gates, stages,
    created_by, created_at, updated_at, finished_at, elapsed_secs, active_secs, cost, pr, rev,
    // The detail names its flow in full; the row carries the name.
    flow_name: flow_name ?? d.flow?.name ?? null, position, queue_reason };
}
