// Thread Flows' pure half: semantic status tones, shortcut matching, the
// live-event patcher and preset config helpers. Pure, so
// unit/thread-flows.test.ts loads it (its one import, lib/plural, is pure too).
import type {
  FlowAgentStatus,
  FlowFindingSeverity,
  FlowFindingStatus,
  FlowPreset,
  FlowPresetConfig,
  FlowQuestionStatus,
  FlowRole,
  FlowRunSnapshot,
  FlowRunStatus,
  FlowStepStatus,
  FlowTaskStatus,
  ThreadFlowRun,
} from '../../../lib/api/types';
import type { IconName } from '../../../lib/components/Icon.svelte';
import { plural } from '../../../lib/plural';

/** A badge tone; each maps to one token pair in FlowBadge.svelte. */
export type Tone = 'neutral' | 'info' | 'warning' | 'accent' | 'danger' | 'success' | 'muted';
export interface StatusMeta {
  label: string;
  tone: Tone;
  /** Animated (in review, running). */
  pulse?: boolean;
}

export const TASK_STATUS: Record<FlowTaskStatus, StatusMeta> = {
  pending: { label: 'Not started', tone: 'neutral' },
  in_progress: { label: 'Implementing', tone: 'info' },
  needs_input: { label: 'Needs input', tone: 'warning' },
  ready_for_review: { label: 'Ready for review', tone: 'accent' },
  in_review: { label: 'Reviewing', tone: 'accent', pulse: true },
  needs_fixes: { label: 'Needs fixes', tone: 'danger' },
  done: { label: 'Done', tone: 'success' },
  skipped: { label: 'Skipped', tone: 'muted' },
};

export const FINDING_STATUS: Record<FlowFindingStatus, StatusMeta> = {
  unverified: { label: 'Unverified', tone: 'warning' },
  verified: { label: 'Verified', tone: 'danger' },
  refuted: { label: 'Refuted', tone: 'muted' },
  deduped: { label: 'Duplicate', tone: 'muted' },
  assigned: { label: 'Assigned', tone: 'info' },
  fixed: { label: 'Fixed', tone: 'accent' },
  reverified: { label: 'Re-verified', tone: 'success' },
};

export const SEVERITY: Record<FlowFindingSeverity, StatusMeta> = {
  blocker: { label: 'Blocker', tone: 'danger' },
  major: { label: 'Major', tone: 'warning' },
  minor: { label: 'Minor', tone: 'info' },
  note: { label: 'Note', tone: 'neutral' },
};

export const AGENT_STATUS: Record<FlowAgentStatus, StatusMeta> = {
  queued: { label: 'Queued', tone: 'neutral' },
  running: { label: 'Running', tone: 'info', pulse: true },
  waiting_lock: { label: 'Waiting for lock', tone: 'warning' },
  waiting_input: { label: 'Needs input', tone: 'warning' },
  stalled: { label: 'Stalled', tone: 'danger' },
  done: { label: 'Done', tone: 'success' },
  failed: { label: 'Failed', tone: 'danger' },
  cancelled: { label: 'Canceled', tone: 'muted' },
};

export const RUN_STATUS: Record<FlowRunStatus, StatusMeta> = {
  queued: { label: 'Queued', tone: 'neutral' },
  running: { label: 'Running', tone: 'info', pulse: true },
  waiting_input: { label: 'Needs your input', tone: 'warning' },
  paused: { label: 'Paused', tone: 'neutral' },
  completed: { label: 'Completed', tone: 'success' },
  failed: { label: 'Failed', tone: 'danger' },
  cancelled: { label: 'Canceled', tone: 'muted' },
};

export const STEP_STATUS: Record<FlowStepStatus, StatusMeta> = {
  pending: { label: 'Pending', tone: 'neutral' },
  running: { label: 'Running', tone: 'info', pulse: true },
  waiting_input: { label: 'Needs input', tone: 'warning' },
  completed: { label: 'Done', tone: 'success' },
  skipped: { label: 'Skipped', tone: 'muted' },
  failed: { label: 'Failed', tone: 'danger' },
};

export const QUESTION_STATUS: Record<FlowQuestionStatus, StatusMeta> = {
  open: { label: 'Open', tone: 'warning' },
  answered_user: { label: 'Answered', tone: 'success' },
  answered_ai: { label: 'Answered by AI', tone: 'accent' },
  dismissed: { label: 'Dismissed', tone: 'muted' },
};

const meta = <K extends string>(map: Record<K, StatusMeta>, k: string): StatusMeta =>
  (map as Record<string, StatusMeta>)[k] ?? { label: k.replace(/_/g, ' '), tone: 'neutral' };
export const taskMeta = (s: string): StatusMeta => meta(TASK_STATUS, s);
export const findingMeta = (s: string): StatusMeta => meta(FINDING_STATUS, s);
export const severityMeta = (s: string): StatusMeta => meta(SEVERITY, s);
export const agentMeta = (s: string): StatusMeta => meta(AGENT_STATUS, s);
export const runMeta = (s: string): StatusMeta => meta(RUN_STATUS, s);
export const stepMeta = (s: string): StatusMeta => meta(STEP_STATUS, s);
export const questionMeta = (s: string): StatusMeta => meta(QUESTION_STATUS, s);

/** A run that can still change (the banner shows controls for it). */
export function runIsLive(status: FlowRunStatus): boolean {
  return status === 'queued' || status === 'running' || status === 'waiting_input' || status === 'paused';
}

export const FLOW_ROLES: readonly { role: FlowRole; label: string }[] = [
  { role: 'planner', label: 'Planner' },
  { role: 'plan_reviewer', label: 'Plan reviewer' },
  { role: 'implementer', label: 'Implementer' },
  { role: 'task_reviewer', label: 'Task reviewer' },
  { role: 'lens_reviewer', label: 'Lens reviewer' },
  { role: 'skeptic', label: 'Skeptic' },
  { role: 'fixer', label: 'Fixer' },
  { role: 'summarizer', label: 'Summarizer' },
];

const ICONS: Record<string, IconName> = {
  sparkle: 'sparkle', zap: 'zap', pr: 'pr', check: 'check', bug: 'bug', split: 'split',
  shield: 'shield', repeat: 'refresh', book: 'book', rocket: 'send',
};
/** A preset's `icon` as an Icon name (unknown → split). */
export function presetIcon(icon: string | null | undefined): IconName {
  return ICONS[icon ?? ''] ?? 'split';
}

/** What the new-thread strip hands the stage (FlowPresetBar.svelte). */
export interface FlowBarHandle {
  /** A preset is picked: the stage's send launches it. */
  active(): boolean;
  launch(message: string, dir: string): Promise<boolean>;
}

// ── Shortcuts ────────────────────────────────────────────────────────────

/** `feat` / `/Feat ` → `/feat`; '' stays ''. Chords (`alt+shift+f`) keep their form. */
export function normalizeShortcut(raw: string | null | undefined): string {
  const s = (raw ?? '').trim().toLowerCase();
  if (!s) return '';
  if (s.includes('+')) return s;
  return `/${s.replace(/^\/+/, '').replace(/\s+/g, '-')}`;
}

/** Why a shortcut can't be saved, or null. `selfId` is the preset being edited. */
export function shortcutProblem(raw: string, presets: readonly FlowPreset[], selfId: string | null): string | null {
  const s = normalizeShortcut(raw);
  if (!s) return null;
  if (!s.includes('+') && !/^\/[a-z0-9][a-z0-9_-]{0,23}$/.test(s)) return 'Use / plus up to 24 letters, digits, - or _.';
  const clash = presets.find((p) => p.id !== selfId && normalizeShortcut(p.shortcut) === s);
  return clash ? `${s} already opens “${clash.name}”.` : null;
}

/** The preset whose slash shortcut opens the draft (`/feat add x`), else null. */
export function matchShortcut(draft: string, presets: readonly FlowPreset[]): FlowPreset | null {
  const m = /^\s*(\/[^\s/]+)(?:\s|$)/.exec(draft);
  if (!m) return null;
  const token = m[1].toLowerCase();
  return presets.find((p) => normalizeShortcut(p.shortcut) === token) ?? null;
}

/** The draft without its leading shortcut token. */
export function stripShortcut(draft: string, shortcut: string | null | undefined): string {
  const s = normalizeShortcut(shortcut);
  if (!s || s.includes('+')) return draft.trim();
  const m = /^\s*(\/[^\s/]+)(\s+|$)/.exec(draft);
  return m && m[1].toLowerCase() === s ? draft.slice(m[0].length).trim() : draft.trim();
}

// ── Live events ──────────────────────────────────────────────────────────

export interface FlowEvent {
  run_id: string;
  root_session_id?: string | null;
  kind: string;
  payload: Record<string, unknown>;
}

type Entity = { id: string };
const LIST: Record<string, 'steps' | 'tasks' | 'questions' | 'findings' | 'agents'> = {
  step: 'steps', task: 'tasks', question: 'questions', finding: 'findings', agent: 'agents',
};
const ORDER: Record<string, (a: Record<string, unknown>, b: Record<string, unknown>) => number> = {
  steps: (a, b) => Number(a.step_order ?? 0) - Number(b.step_order ?? 0),
  tasks: (a, b) => Number(a.seq ?? 0) - Number(b.seq ?? 0),
};

function upsert<T extends Entity>(list: readonly T[], row: Partial<T> & Entity, key: string): T[] {
  const i = list.findIndex((x) => x.id === row.id);
  const next = i < 0 ? [...list, row as T] : list.map((x, j) => (j === i ? ({ ...x, ...row } as T) : x));
  const cmp = ORDER[key];
  return cmp ? next.sort(cmp as (a: T, b: T) => number) : next;
}

/** The snapshot with one `thread_flow_updated` applied — a NEW object (the
 *  store assigns it, never mutating in place) — or null when the event can't
 *  be applied from its payload (the store then refetches the snapshot). */
export function applyFlowEvent(snap: FlowRunSnapshot, ev: FlowEvent): FlowRunSnapshot | null {
  if (ev.run_id !== snap.run.id) return snap;
  const p = ev.payload ?? {};
  const listKey = LIST[ev.kind];
  if (listKey) {
    if (typeof p.id !== 'string') return null;
    return { ...snap, [listKey]: upsert(snap[listKey] as Entity[], p as Entity, listKey) } as FlowRunSnapshot;
  }
  if (ev.kind === 'run') return { ...snap, run: { ...snap.run, ...(p as Partial<ThreadFlowRun>) } };
  if (ev.kind === 'metrics') return { ...snap, run: { ...snap.run, metrics: { ...snap.run.metrics, ...p } } };
  if (ev.kind === 'summary') {
    const run = { ...snap.run };
    if ('summary_markdown' in p) run.summary_markdown = (p.summary_markdown as string | null) ?? null;
    if ('comparison' in p) run.comparison = (p.comparison as ThreadFlowRun['comparison']) ?? null;
    return { ...snap, run };
  }
  return snap;
}

// ── Derived counts ───────────────────────────────────────────────────────

export interface FlowCounts {
  tasks: number;
  done: number;
  reviewing: number;
  working: number;
  openQuestions: number;
  verifiedFindings: number;
}
export function flowCounts(s: FlowRunSnapshot): FlowCounts {
  let done = 0, reviewing = 0, working = 0;
  for (const t of s.tasks) {
    if (t.status === 'done' || t.status === 'skipped') done++;
    else if (t.status === 'in_review' || t.status === 'ready_for_review') reviewing++;
    else if (t.status === 'in_progress' || t.status === 'needs_fixes') working++;
  }
  return {
    tasks: s.tasks.length,
    done,
    reviewing,
    working,
    openQuestions: s.questions.filter((q) => q.status === 'open').length,
    verifiedFindings: s.findings.filter((f) => f.status === 'verified' || f.status === 'assigned').length,
  };
}

/** `12.4k` / `1.2M` / `842`. */
export function compactNumber(n: number | null | undefined): string {
  const v = Number(n ?? 0);
  if (v >= 1e6) return `${(v / 1e6).toFixed(1).replace(/\.0$/, '')}M`;
  if (v >= 1e3) return `${(v / 1e3).toFixed(1).replace(/\.0$/, '')}k`;
  return String(Math.round(v));
}

/** `2m 05s` / `45s`. */
export function durationLabel(secs: number | null | undefined): string {
  const s = Math.max(0, Math.round(Number(secs ?? 0)));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m ${String(s % 60).padStart(2, '0')}s`;
  return `${Math.floor(m / 60)}h ${String(m % 60).padStart(2, '0')}m`;
}

// ── Preset config ────────────────────────────────────────────────────────

/** One line under a selected preset: what a launch will do. */
export function presetSummary(c: FlowPresetConfig): string {
  const on = c.steps.filter((s) => s.enabled).length;
  const parts = [plural(on, 'step')];
  if (c.read_only) parts.push('read-only');
  else parts.push(plural(c.max_parallel_agents, 'parallel agent'), plural(c.max_worktrees, 'worktree'));
  if (c.review_fix_iterations > 0) parts.push(plural(c.review_fix_iterations, 'review+fix round'));
  parts.push(c.session_mode === 'reuse' ? 'reuses sessions' : 'new sessions');
  if (c.delegate_questions_to_ai) parts.push('AI answers questions');
  return parts.join(' · ');
}

/** What the quick-launch strip changes, as a `config_override` (only the
 *  fields that differ from the preset, so the server keeps its defaults). */
export function quickOverride(
  c: FlowPresetConfig,
  q: { max_parallel_agents: number; max_worktrees: number; review_fix_iterations: number; delegate_questions_to_ai: boolean },
): Partial<FlowPresetConfig> | undefined {
  const out: Partial<FlowPresetConfig> = {};
  for (const k of ['max_parallel_agents', 'max_worktrees', 'review_fix_iterations', 'delegate_questions_to_ai'] as const) {
    if (q[k] !== c[k]) (out as Record<string, unknown>)[k] = q[k];
  }
  return Object.keys(out).length ? out : undefined;
}

/** Split a chips / links input on commas, whitespace and newlines; unique. */
export function splitList(raw: string): string[] {
  return [...new Set(raw.split(/[\s,]+/).map((s) => s.trim()).filter(Boolean))];
}

/** A preset copy for "Duplicate" / "New": custom, no shortcut clash. */
export function clonePreset(p: FlowPreset, name = `${p.name} (copy)`): FlowPreset {
  return {
    ...p,
    id: '',
    builtin: false,
    name,
    shortcut: null,
    category: p.category,
    config: JSON.parse(JSON.stringify(p.config)) as FlowPresetConfig,
  };
}

/** Clamp a numeric field into its allowed range (the editor's inputs). */
export function clampInt(v: unknown, min: number, max: number, fallback: number): number {
  const n = Math.round(Number(v));
  return Number.isFinite(n) ? Math.min(max, Math.max(min, n)) : fallback;
}
