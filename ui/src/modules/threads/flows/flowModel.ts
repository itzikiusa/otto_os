// Thread Flows' pure half: semantic status tones, shortcut matching, the
// live-event patcher and preset config helpers. Pure, so
// unit/thread-flows.test.ts loads it (its one import, lib/plural, is pure too).
import type {
  FlowAgentStatus,
  FlowCheckEvidence,
  FlowFindingSeverity,
  FlowFindingStatus,
  FlowPreset,
  FlowPresetCheck,
  FlowPresetConfig,
  FlowQuestionStatus,
  FlowCheckMethod,
  FlowCheckPriority,
  FlowCheckStatus,
  FlowRole,
  FlowRunSnapshot,
  FlowRunStatus,
  FlowStepStatus,
  FlowTaskStatus,
  PromptImage,
  ReviewScore,
  SecurityRunConfig,
  ThreadFlowCheck,
  ThreadFlowRun,
  ThreadFlowStep,
} from '../../../lib/api/types';
import type { IconName } from '../../../lib/components/Icon.svelte';
import type { ComposerSlashCommand } from '../../../lib/slashActions';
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

export const CHECK_STATUS: Record<FlowCheckStatus, StatusMeta> = {
  pending: { label: 'Not checked yet', tone: 'neutral' },
  passed: { label: 'Passed', tone: 'success' },
  failed: { label: 'Failing', tone: 'danger' },
  needs_decision: { label: 'Needs you', tone: 'warning' },
  skipped: { label: 'Skipped', tone: 'muted' },
  not_relevant: { label: 'Not relevant', tone: 'muted' },
};

export const PRIORITY: Record<FlowCheckPriority, StatusMeta> = {
  high: { label: 'High', tone: 'danger' },
  medium: { label: 'Med', tone: 'warning' },
  low: { label: 'Low', tone: 'neutral' },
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
export const checkMeta = (s: string): StatusMeta => meta(CHECK_STATUS, s);
export const priorityMeta = (s: string): StatusMeta => meta(PRIORITY, s);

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
  { role: 'verifier', label: 'Verifier' },
  { role: 'fixer', label: 'Fixer' },
  { role: 'summarizer', label: 'Summarizer' },
];

const ROLE_LABEL: Record<string, string> = { conductor: 'Conductor', scanner: 'Scanner', ...Object.fromEntries(FLOW_ROLES.map((r) => [r.role, r.label])) };
/** The checklist verifier runs as a skeptic agent; its jobs (`Verify · verifier-…`,
 *  `triage-…`, a metric's `baseline-…` / `…-measure` / `…-combined`) say it is the verifier. */
export function isVerifierAgent(a: { role: string; label: string }): boolean {
  const job = a.label.split(' · ').slice(1).join(' · ');
  return a.role === 'skeptic' && /^(verifier|triage|baseline)-|-(measure|combined)$/.test(job);
}
/** An agent's role as people read it: "Verifier" for the checklist verifier, not "Skeptic". */
export function agentRole(a: { role: string; label: string }): string {
  return isVerifierAgent(a) ? 'Verifier' : (ROLE_LABEL[a.role] ?? a.role.replace(/_/g, ' '));
}

const ICONS: Record<string, IconName> = {
  sparkle: 'sparkle', zap: 'zap', pr: 'pr', check: 'check', bug: 'bug', split: 'split',
  shield: 'shield', repeat: 'refresh', book: 'book', rocket: 'send', target: 'target', swap: 'swap',
};
/** A preset's `icon` as an Icon name (unknown → split). */
export function presetIcon(icon: string | null | undefined): IconName {
  return ICONS[icon ?? ''] ?? 'split';
}

/** What the new-thread strip hands the stage (FlowPresetBar.svelte). The
 *  stage's ONE send path runs `check` first (before a worktree is made), then
 *  its worktree + folder checks, then `launch` with the checked folder. */
export interface FlowBarHandle {
  /** A preset is picked: the stage's send launches it. */
  active(): boolean;
  /** The message has work in it beyond the shortcut (else it says so). */
  check(message: string): boolean;
  /** Capture workspace + preset + options BEFORE async worktree/folder checks. */
  prepare?(message: string, workspaceId: string, attachments?: readonly PromptImage[]): ((dir: string) => Promise<boolean>) | null;
  launch(message: string, dir: string, attachments?: readonly PromptImage[]): Promise<boolean>;
}

// ── Shortcuts ────────────────────────────────────────────────────────────

const MODS = ['ctrl', 'alt', 'shift', 'meta'] as const;
const MOD_ALIAS: Record<string, (typeof MODS)[number]> = { control: 'ctrl', ctrl: 'ctrl', alt: 'alt', option: 'alt', opt: 'alt', shift: 'shift', meta: 'meta', cmd: 'meta', command: 'meta' };
const MOD_GLYPH: Record<string, string> = { ctrl: '⌃', alt: '⌥', shift: '⇧', meta: '⌘' };
/** Slash words the composer itself acts on (slashActions.parseInteractiveSlashInput) —
 *  a preset can't take them. `/review` is the one a flow owns (the built-in PR review). */
const RESERVED = new Set(['model', 'effort', 'thinking', 'plan', 'code', 'mode', 'permissions', 'status', 'cost', 'usage', 'stats', 'diff', 'changes', 'files', 'terminal', 'new', 'clear', 'new-beside', 'btw']);

export const isChord = (s: string | null | undefined): boolean => !!s && s.includes('+');

/** `feat` / `/Feat ` → `/feat`; '' stays ''. Chords canonicalize their
 *  modifier order: `Shift+Option+F` → `alt+shift+f`. */
export function normalizeShortcut(raw: string | null | undefined): string {
  const s = (raw ?? '').trim().toLowerCase();
  if (!s) return '';
  if (s.includes('+') && s.length > 1) {
    const parts = s.split('+').map((p) => p.trim()).filter(Boolean);
    const mods = new Set(parts.map((p) => MOD_ALIAS[p]).filter(Boolean));
    const keys = parts.filter((p) => !MOD_ALIAS[p]);
    return [...MODS.filter((m) => mods.has(m)), ...keys].join('+');
  }
  return `/${s.replace(/^\/+/, '').replace(/\s+/g, '-')}`;
}

/** A key event as a canonical chord (`alt+shift+f`), or null unless it is ⌥,
 *  or ⇧ with ⌃/⌘, plus a letter or digit — so ⌘C/⌘V/⌘A/⌘K and ⌥⌫ stay the
 *  editor's and the app's. Keys come from `code`, so ⌥F (types “ƒ” on a Mac) reads `f`. */
export function chordFromEvent(e: { key: string; code?: string; ctrlKey: boolean; altKey: boolean; shiftKey: boolean; metaKey: boolean }): string | null {
  const code = /^(?:Key([A-Z])|Digit(\d))$/.exec(e.code ?? '');
  if (!code || !(e.altKey || (e.shiftKey && (e.ctrlKey || e.metaKey)))) return null;
  return [e.ctrlKey && 'ctrl', e.altKey && 'alt', e.shiftKey && 'shift', e.metaKey && 'meta', (code[1] ?? code[2]).toLowerCase()].filter(Boolean).join('+');
}

/** How a shortcut reads on a pill: `/feat` stays, `alt+shift+f` → `⌥⇧F`. */
export function shortcutLabel(s: string | null | undefined): string {
  const n = normalizeShortcut(s);
  if (!isChord(n)) return n;
  return n.split('+').map((p) => MOD_GLYPH[p] ?? p.toUpperCase()).join('');
}

/** Why a shortcut can't be saved, or null. `selfId` is the preset being edited. */
export function shortcutProblem(raw: string, presets: readonly FlowPreset[], selfId: string | null): string | null {
  const s = normalizeShortcut(raw);
  if (!s) return null;
  if (isChord(s)) {
    const parts = s.split('+');
    const keys = parts.filter((p) => !(MODS as readonly string[]).includes(p));
    const mods = parts.includes('alt') || (parts.includes('shift') && (parts.includes('ctrl') || parts.includes('meta')));
    if (!mods || keys.length !== 1 || !/^[a-z0-9]$/.test(keys[0])) return 'A key combo is ⌥ (or ⇧ with ⌃/⌘) plus a letter or digit, like alt+shift+f.';
  } else if (!/^\/[a-z0-9][a-z0-9_-]{0,23}$/.test(s)) return 'Use / plus up to 24 letters, digits, - or _, or a key combo like alt+shift+f.';
  else if (RESERVED.has(s.slice(1))) return `${s} is a built-in composer command.`;
  const clash = presets.find((p) => p.id !== selfId && normalizeShortcut(p.shortcut) === s);
  return clash ? `${s} already opens “${clash.name}”.` : null;
}

function findByShortcut(presets: readonly FlowPreset[], pred: (p: FlowPreset) => boolean): FlowPreset | null {
  let fallback: FlowPreset | null = null;
  for (const p of presets) {
    if (!pred(p)) continue;
    if (p.workspace_id != null) return p;
    fallback ??= p;
  }
  return fallback;
}

/** The preset a pressed key combo opens, else null. Workspace shortcuts take precedence over global ones. */
export function matchChord(chord: string | null, presets: readonly FlowPreset[]): FlowPreset | null {
  return chord ? findByShortcut(presets, (p) => isChord(p.shortcut) && normalizeShortcut(p.shortcut) === chord) : null;
}

/** The presets' slash shortcuts as composer `/` commands: listed FIRST in the
 *  popup (a built-in with the same name drops out), and the composer leaves
 *  their token alone on send, so `/review …` always starts the flow. */
export function flowSlashCommands(presets: readonly FlowPreset[]): ComposerSlashCommand[] {
  const byToken = new Map<string, FlowPreset>();
  for (const p of presets) {
    if (!p.shortcut || isChord(p.shortcut)) continue;
    const token = normalizeShortcut(p.shortcut).slice(1);
    const prev = byToken.get(token);
    if (!prev || (prev.workspace_id == null && p.workspace_id != null)) byToken.set(token, p);
  }
  return [...byToken.entries()].map(([name, p]) => ({
    name, description: `${p.name} flow`, hint: '[what to do]', source: 'interactive' as const, group: 'Flow presets',
  }));
}

/** The preset whose slash shortcut opens the draft (`/feat add x`), else null. Workspace shortcuts take precedence over global ones. */
export function matchShortcut(draft: string, presets: readonly FlowPreset[]): FlowPreset | null {
  const m = /^\s*(\/[^\s/]+)(?:\s|$)/.exec(draft);
  if (!m) return null;
  const token = m[1].toLowerCase();
  return findByShortcut(presets, (p) => normalizeShortcut(p.shortcut) === token);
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
type ListKey = 'steps' | 'tasks' | 'questions' | 'findings' | 'agents' | 'checks';
const LIST: Record<string, ListKey> = {
  step: 'steps', task: 'tasks', question: 'questions', finding: 'findings', agent: 'agents', check: 'checks',
};
const ORDER: Record<string, (a: Record<string, unknown>, b: Record<string, unknown>) => number> = {
  steps: (a, b) => Number(a.step_order ?? 0) - Number(b.step_order ?? 0),
  tasks: (a, b) => Number(a.seq ?? 0) - Number(b.seq ?? 0),
  checks: (a, b) => Number(a.seq ?? 0) - Number(b.seq ?? 0),
};
/** What a NEW row must carry to render (the views read these unguarded:
 *  `owned_files.length`, `options.length`, `agentMeta(status)`…). A partial
 *  insert can't be patched in: the store refetches the snapshot instead. */
const REQUIRED: Record<ListKey, readonly string[]> = {
  steps: ['status', 'step_key', 'title'],
  tasks: ['status', 'title', 'owned_files', 'required_skills', 'skill_checks'],
  questions: ['status', 'question', 'options'],
  findings: ['status', 'severity', 'title'],
  agents: ['status', 'role', 'label'],
  checks: ['status', 'title', 'kind', 'priority', 'task_ids', 'evidence'],
};
const ARRAYS = new Set(['owned_files', 'required_skills', 'skill_checks', 'options', 'task_ids', 'evidence']);
const insertable = (key: ListKey, row: Record<string, unknown>): boolean =>
  REQUIRED[key].every((f) => (ARRAYS.has(f) ? Array.isArray(row[f]) : row[f] != null));

/** A run that can never change again (a failed one can: Continue resumes it). */
const FINAL_RUN = new Set<string>(['completed', 'cancelled']);
/** `a` is strictly older than `b`, compared as instants: as text `…00.150Z`
 *  sorts before `…00Z`, which dropped sub-second events. Unknown or
 *  unparsable never counts as older. */
export function older(a: unknown, b: unknown): boolean {
  const ta = typeof a === 'string' ? Date.parse(a) : NaN;
  const tb = typeof b === 'string' ? Date.parse(b) : NaN;
  return Number.isFinite(ta) && Number.isFinite(tb) && ta < tb;
}

function upsert<T extends Entity>(list: readonly T[], row: Partial<T> & Entity, key: string): T[] {
  const i = list.findIndex((x) => x.id === row.id);
  const next = i < 0 ? [...list, row as T] : list.map((x, j) => (j === i ? ({ ...x, ...row } as T) : x));
  const cmp = ORDER[key];
  return cmp ? next.sort(cmp as (a: T, b: T) => number) : next;
}

/** The snapshot with one `thread_flow_updated` applied — a NEW object (the
 *  store assigns it, never mutating in place) — or null when the event can't
 *  be applied from its payload (the store then refetches the snapshot): a
 *  `_clipped` payload (the daemon cut an oversized row) is never patched in.
 *  A stale event (older `updated_at`, a finished run or an answered question
 *  going back) leaves the snapshot as it is. */
export function applyFlowEvent(snap: FlowRunSnapshot, ev: FlowEvent): FlowRunSnapshot | null {
  if (ev.run_id !== snap.run.id) return snap;
  const p = ev.payload ?? {};
  if (p._clipped === true) return null;
  const listKey = LIST[ev.kind];
  if (listKey) {
    if (typeof p.id !== 'string') return null;
    const list = snap[listKey] as unknown as (Entity & Record<string, unknown>)[];
    const held = list.find((x) => x.id === p.id);
    if (!held) return insertable(listKey, p) ? ({ ...snap, [listKey]: upsert(list, p as Entity, listKey) } as FlowRunSnapshot) : null;
    if (older(p.updated_at, held.updated_at)) return snap;
    if (listKey === 'questions' && held.status !== 'open' && p.status === 'open') return snap;
    return { ...snap, [listKey]: upsert(list, p as Entity, listKey) } as FlowRunSnapshot;
  }
  if (ev.kind === 'run') {
    if (older(p.updated_at, snap.run.updated_at)) return snap;
    const run = { ...snap.run, ...(p as Partial<ThreadFlowRun>) };
    if (FINAL_RUN.has(snap.run.status)) run.status = snap.run.status;
    return { ...snap, run };
  }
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

/** The quick-launch strip's editable fields. */
export interface QuickConfig {
  skills: string;
  links: string;
  max_parallel_agents: number;
  max_worktrees: number;
  review_fix_iterations: number;
  delegate_questions_to_ai: boolean;
  pause_after_planning: boolean;
  /** Security Review: the wizard's targets, accounts and scope (absent = static review). */
  security?: SecurityRunConfig | null;
}
const KNOBS = ['max_parallel_agents', 'max_worktrees', 'review_fix_iterations', 'delegate_questions_to_ai', 'pause_after_planning'] as const;

/** The strip's values for a freshly picked preset. */
export function quickFrom(c: FlowPresetConfig): QuickConfig {
  const { max_parallel_agents, max_worktrees, review_fix_iterations, delegate_questions_to_ai, pause_after_planning } = c;
  return { skills: c.skills.join(', '), links: '', max_parallel_agents, max_worktrees, review_fix_iterations, delegate_questions_to_ai, pause_after_planning };
}

/** What the quick-launch strip changes, as a `config_override` (only the
 *  fields that differ from the preset, so the server keeps its defaults).
 *  Edited skills replace the preset's (the server ADDS the request's own
 *  `skills` to the preset's, so a removed one would come back). */
export function quickOverride(
  c: FlowPresetConfig,
  q: Pick<QuickConfig, (typeof KNOBS)[number]> & { skills?: string; security?: SecurityRunConfig | null },
): Partial<FlowPresetConfig> | undefined {
  const out: Partial<FlowPresetConfig> = {};
  if (q.security) out.security = q.security;
  for (const k of KNOBS) {
    if (q[k] !== c[k]) (out as Record<string, unknown>)[k] = q[k];
  }
  const skills = q.skills === undefined ? c.skills : splitList(q.skills);
  if (skills.join('\n') !== c.skills.join('\n')) out.skills = skills;
  return Object.keys(out).length ? out : undefined;
}

/** The picked preset was saved (Edit preset): fields the person left as the
 *  old preset had them follow the new values; the ones they changed stay. */
export function resyncQuick(q: QuickConfig, prev: FlowPresetConfig, next: FlowPresetConfig): QuickConfig {
  const out = { ...q };
  for (const k of KNOBS) if (q[k] === prev[k]) (out as Record<string, unknown>)[k] = next[k];
  if (q.skills === prev.skills.join(', ')) out.skills = next.skills.join(', ');
  return out;
}

/** The Token cap field: blank or 0 is "No cap" (null), anything else 1k…1B. */
export function tokenCap(raw: string): number | null {
  const n = Math.round(Number(raw.trim() || 0));
  return Number.isFinite(n) && n > 0 ? Math.min(1e9, Math.max(1000, n)) : null;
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

// ── Flow Monitor alerts ──────────────────────────────────────────────────

/** The Flow Monitor's views (kept per run). */
export type MonitorTab = 'checklist' | 'tasks' | 'agents' | 'questions' | 'review' | 'summary';

/** The view a run opens on until one is picked: its checklist while it runs
 *  (a run without checks, as older runs are, opens on Tasks). */
export function defaultMonitorTab(s: FlowRunSnapshot | null | undefined): MonitorTab {
  return s && runIsLive(s.run.status) && s.checks?.length ? 'checklist' : 'tasks';
}

/** What the Flow Monitor's tabs flag: checks waiting for the person, open
 *  questions, findings posted since the Review tab was last looked at
 *  (`seen` = the count then), and whether the run has ended (the Summary is ready). */
export function monitorAlerts(s: FlowRunSnapshot, seen: number | undefined): { checks: number; questions: number; newFindings: number; ended: boolean } {
  return {
    checks: (s.checks ?? []).filter(needsYou).length,
    questions: s.questions.filter((q) => q.status === 'open').length,
    newFindings: Math.max(0, s.findings.length - (seen ?? 0)),
    ended: !runIsLive(s.run.status),
  };
}

// ── Checklist ────────────────────────────────────────────────────────────

/** Stuck on a decision, or a human check nobody has answered yet. */
export const needsYou = (c: ThreadFlowCheck): boolean =>
  c.status === 'needs_decision' || (c.kind === 'human' && c.status === 'pending' && !c.decision);

const RANK: Record<string, number> = { high: 0, medium: 1, low: 2 };
const byPriority = (a: ThreadFlowCheck, b: ThreadFlowCheck): number => (RANK[a.priority] ?? 3) - (RANK[b.priority] ?? 3) || a.seq - b.seq;

export interface CheckGroups {
  needsYou: ThreadFlowCheck[];
  failing: ThreadFlowCheck[];
  pending: ThreadFlowCheck[];
  passed: ThreadFlowCheck[];
  /** Skipped or not relevant. */
  closed: ThreadFlowCheck[];
}
/** The Checklist tab's groups, each high → low priority, then in plan order. */
export function checkGroups(checks: readonly ThreadFlowCheck[]): CheckGroups {
  const g: CheckGroups = { needsYou: [], failing: [], pending: [], passed: [], closed: [] };
  for (const c of [...checks].sort(byPriority)) {
    if (needsYou(c)) g.needsYou.push(c);
    else if (c.status === 'failed') g.failing.push(c);
    else if (c.status === 'passed') g.passed.push(c);
    else if (c.status === 'skipped' || c.status === 'not_relevant') g.closed.push(c);
    else g.pending.push(c);
  }
  return g;
}

export function checkCounts(checks: readonly ThreadFlowCheck[]): Record<keyof CheckGroups | 'total', number> {
  const g = checkGroups(checks);
  return { total: checks.length, needsYou: g.needsYou.length, failing: g.failing.length, pending: g.pending.length, passed: g.passed.length, closed: g.closed.length };
}

/** The verification ladder's rungs, strongest first: chip label and the header's plural. */
export const METHOD: Record<FlowCheckMethod, { label: string; many: string }> = {
  shape: { label: 'Shape', many: 'shape' },
  static: { label: 'Static', many: 'static' },
  test: { label: 'Test', many: 'tests' },
  formal: { label: 'Formal', many: 'formal' },
  runtime: { label: 'Runtime', many: 'runtime' },
  loop: { label: 'Loop', many: 'loop' },
  judgment: { label: 'Judgment', many: 'judgment' },
};

/** The header's ladder mix: "31 checks · 4 static · 19 tests · 6 judgment". */
export function checkMix(checks: readonly ThreadFlowCheck[]): string {
  const n = (m: string) => checks.filter((c) => (c.method ?? 'test') === m).length;
  const parts = Object.entries(METHOD).filter(([m]) => n(m)).map(([m, v]) => `${n(m)} ${v.many}`);
  return [plural(checks.length, 'check'), ...parts].join(' · ');
}

/** The one Checklist filter: a status section or high priority. */
export type CheckFilter = '' | keyof CheckGroups | 'high';
export function checkFilter(checks: readonly ThreadFlowCheck[], f: CheckFilter): ThreadFlowCheck[] {
  if (f === 'high') return checks.filter((c) => c.priority === 'high');
  return f ? checkGroups(checks)[f] : [...checks];
}

/** The repositories' folders of a run over several side by side; empty otherwise. */
export function runRepos(run: { context_digest: unknown }): string[] {
  const repos = (run.context_digest as { repos?: { folder?: string }[] } | null)?.repos ?? [];
  return repos.map((r) => r.folder ?? '').filter(Boolean);
}

/** The repositories a run over several wrote to: those with a finished task (a task's group is its repository there). */
export function writtenRepos(snap: { run: { context_digest: unknown }; tasks: readonly { status: string; group?: string }[] }): string[] {
  const done = new Set(snap.tasks.filter((t) => t.status === 'done').map((t) => t.group ?? ''));
  return runRepos(snap.run).filter((r) => done.has(r));
}

export const WHOLE_CHANGE = 'Whole change';

/** Checks by the group of their linked tasks: one group when every linked
 *  task shares it, else "Whole change" (last); rows ordered needs you →
 *  failing → pending → passed → closed. Empty when the tasks have under two groups. */
export function checksByTaskGroup(checks: readonly ThreadFlowCheck[], tasks: readonly { id: string; group?: string }[]): { name: string; checks: ThreadFlowCheck[]; passed: number; failing: number }[] {
  const groupOf = new Map(tasks.map((t) => [t.id, t.group?.trim() ?? '']));
  if (new Set([...groupOf.values()].filter(Boolean)).size < 2) return [];
  const out = new Map<string, ThreadFlowCheck[]>();
  const g = checkGroups(checks);
  for (const c of [...g.needsYou, ...g.failing, ...g.pending, ...g.passed, ...g.closed]) {
    const names = new Set(c.task_ids.map((id) => groupOf.get(id) ?? ''));
    const [only] = names;
    const name = names.size === 1 && only ? only : WHOLE_CHANGE;
    out.set(name, [...(out.get(name) ?? []), c]);
  }
  return [...out]
    .sort(([a], [b]) => Number(a === WHOLE_CHANGE) - Number(b === WHOLE_CHANGE) || a.localeCompare(b))
    .map(([name, list]) => ({ name, checks: list, passed: list.filter((c) => c.status === 'passed').length, failing: list.filter((c) => c.status === 'failed' || c.status === 'needs_decision').length }));
}

/** A task group's state, in the rows' status words: passed only when every check passed. */
export const taskGroupStatus = (g: { checks: readonly unknown[]; passed: number; failing: number }): 'passed' | 'failed' | 'pending' =>
  g.failing ? 'failed' : g.passed === g.checks.length ? 'passed' : 'pending';

/** A task's linked checks: how many and how they stand. */
export function taskCheckState(checks: readonly ThreadFlowCheck[], taskId: string): { total: number; passed: number; failing: number } {
  const own = checks.filter((c) => c.task_ids.includes(taskId));
  return { total: own.length, passed: own.filter((c) => c.status === 'passed').length, failing: own.filter((c) => c.status === 'failed' || c.status === 'needs_decision').length };
}

/** A check's `source` as people read it: `record` is the Record Behaviour step's replay check. */
export const checkSource = (source: string): string => (source === 'record' ? 'Record Behaviour step' : source);

/** An evidence entry's label: round 0 on an agent-verified check is its task's own verification. */
export const evidenceRound = (c: Pick<ThreadFlowCheck, 'kind'>, round: number): string => (round === 0 && c.kind !== 'human' ? 'Task check' : `Round ${round}`);

/** Where a check's evidence file is served (`GET …/evidence/{round}/{name}`). */
export function evidencePath(c: Pick<ThreadFlowCheck, 'run_id' | 'id'>, round: number, name: string): string {
  const e = encodeURIComponent;
  return `/thread-flows/${e(c.run_id)}/checks/${e(c.id)}/evidence/${round}/${e(name)}`;
}

/** An api check's run by the daemon as Checklist rows, and its automation's link in the API client. */
export function apiEvidence(ev: FlowCheckEvidence): { href: string; steps: ApiEvidenceStep[] } | null {
  const run = ev.api;
  if (!run) return null;
  return {
    href: `#/api/automation/${encodeURIComponent(run.automation_id)}`,
    steps: run.steps.map((s) => ({
      method: s.method,
      url: s.url,
      status: s.status == null ? 'no response' : String(s.status),
      time: `${s.duration_ms} ms`,
      ok: s.ok,
      checks: (s.assertions ?? []).map((a) => ({ desc: a.desc, passed: a.passed })),
      excerpt: s.response_excerpt ?? '',
      error: s.error,
    })),
  };
}
export interface ApiEvidenceStep {
  method: string;
  url: string;
  status: string;
  time: string;
  ok: boolean;
  checks: { desc: string; passed: boolean }[];
  excerpt: string;
  error: string | null;
}

/** How the checklist shows an evidence file: a thumbnail, a sandboxed page, or a file to open. */
export function evidenceView(name: string): 'image' | 'html' | 'file' {
  if (/\.(png|jpe?g|gif|webp)$/i.test(name)) return 'image';
  return /\.html?$/i.test(name) ? 'html' : 'file';
}

export interface ReviewRound {
  round: number;
  /** The lens scores' mean to one decimal; null when no lens gave a score. */
  average: number | null;
  scores: ReviewScore[];
}

/** The run's review scores by round, latest first. */
export function reviewRounds(run: Pick<ThreadFlowRun, 'review_scores'>): ReviewRound[] {
  const byRound = new Map<number, ReviewScore[]>();
  for (const s of run.review_scores ?? []) byRound.set(s.round, [...(byRound.get(s.round) ?? []), s]);
  return [...byRound]
    .sort(([a], [b]) => b - a)
    .map(([round, scores]) => {
      const given = scores.flatMap((s) => (s.score == null ? [] : [s.score]));
      return { round, scores, average: given.length ? Math.round((10 * given.reduce((a, b) => a + b, 0)) / given.length) / 10 : null };
    });
}

const scoreText = (n: number | null): string => (n == null ? '—' : n.toFixed(1));

/** `Review round 1 · 9.3 — correctness 9.5 · tests 9.0`. */
export function reviewRoundLabel(r: ReviewRound): string {
  return `Review round ${r.round} · ${scoreText(r.average)} — ${r.scores.map((s) => `${s.lens} ${scoreText(s.score)}`).join(' · ')}`;
}

/** Why the review stopped: the fix step's closing line, once it has one. */
export function reviewStop(snap: Pick<FlowRunSnapshot, 'run' | 'steps'>): string | null {
  const kinds = snap.run.config?.steps ?? [];
  const fix = snap.steps.find((s) => kinds[s.step_order]?.kind === 'fix_loop' && s.output_summary?.startsWith('Stopped after'));
  return fix?.output_summary ?? null;
}

/** The stages a run shows: the ones it runs, and the ones its plan dropped
 *  (skipped, the reason in `output_summary`) for an "N not needed" disclosure. */
export function stagesShown(steps: readonly ThreadFlowStep[]): { shown: ThreadFlowStep[]; dropped: ThreadFlowStep[] } {
  return { shown: steps.filter((s) => s.status !== 'skipped'), dropped: steps.filter((s) => s.status === 'skipped') };
}

/** "3 of 7": the current step's place among the shown (not skipped) steps; null when none is on. */
export function stepPosition(snap: Pick<FlowRunSnapshot, 'run' | 'steps'>): string | null {
  const shown = stagesShown(snap.steps).shown;
  const i = shown.findIndex((s) => s.id === snap.run.current_step_id);
  return i < 0 ? null : `${i + 1} of ${shown.length}`;
}

/** Steps that work through the task list (Build, per-task review): their rows carry task counts. */
export const isTaskStep = (run: Pick<ThreadFlowRun, 'config'>, stepKey: string): boolean =>
  run.config.steps.some((s) => s.key === stepKey && (s.kind === 'implement' || s.kind === 'task_review'));

/** Where a run's tasks stand: done (done or skipped), queued (not started), running (the rest),
 *  and the parallel cap when it is what keeps tasks waiting — 1 under a token cap, as the engine
 *  runs it. Labels for the Tasks tab ("0/8"), the board and a task step's row; null with no tasks. */
export function taskProgress(snap: Pick<FlowRunSnapshot, 'run' | 'tasks'>) {
  const total = snap.tasks.length;
  if (!total) return null;
  const done = snap.tasks.filter((t) => t.status === 'done' || t.status === 'skipped').length;
  const queued = snap.tasks.filter((t) => t.status === 'pending').length;
  const running = total - done - queued;
  const max = snap.run.config.max_total_tokens != null ? 1 : snap.run.config.max_parallel_agents;
  const cap = queued > 0 && running + queued > max ? max : null;
  const at = cap ? ` · up to ${cap} at a time` : '';
  return {
    total, running, done, queued, cap,
    tab: `${done}/${total}`,
    summary: `${running} running · ${done} done · ${queued} queued of ${total}${at}`,
    step: `${running} of ${total} running, ${done} done${at}`,
  };
}

/** A Moonshot bet's outcome: kept, discarded, or not settled yet. */
export const BET: Record<'kept' | 'discarded' | 'open', StatusMeta> = {
  kept: { label: 'Kept', tone: 'success' },
  discarded: { label: 'Discarded', tone: 'muted' },
  open: { label: 'Not settled', tone: 'neutral' },
};
export const betOutcome = (kept: boolean | null): keyof typeof BET => (kept === true ? 'kept' : kept === false ? 'discarded' : 'open');

/** How many times better than `baseline` a value is, as "1.67×" ('' when unknown). */
export function timesLabel(value: number | null | undefined, metric: { baseline: number | null; direction: 'lower' | 'higher' } | null): string {
  if (value == null || !metric?.baseline || !value) return '';
  const x = metric.direction === 'lower' ? metric.baseline / value : value / metric.baseline;
  return Number.isFinite(x) ? `${x >= 10 ? Math.round(x) : +x.toFixed(2)}×` : '';
}

/** A Moonshot run's target metric (its first metric check) and the bets
 *  measured against it; empty when the run made no bets. */
export function betLedger(snap: FlowRunSnapshot) {
  const metric = [...(snap.checks ?? [])].filter((c) => c.metric).sort((a, b) => a.seq - b.seq)[0]?.metric ?? null;
  const bets = snap.tasks.flatMap((t) => (t.bet ? [{ task: t, bet: t.bet }] : []));
  return { metric, bets };
}

export type Trend = 'improved' | 'unchanged' | 'regressed';
export const TREND: Record<Trend, StatusMeta> = {
  improved: { label: 'Improved', tone: 'success' },
  unchanged: { label: 'Unchanged', tone: 'neutral' },
  regressed: { label: 'Regressed', tone: 'danger' },
};
/** A before/after row's verdict: a zero delta is unchanged whatever `improved` says. */
export function comparisonTrend(c: ThreadFlowComparison): Trend {
  const d = typeof c.delta === 'number' ? c.delta : Number.parseFloat(String(c.delta).replace(/[^\d.+-]/g, ''));
  if (d === 0 || String(c.baseline) === String(c.after)) return 'unchanged';
  return c.improved ? 'improved' : 'regressed';
}
type ThreadFlowComparison = NonNullable<ThreadFlowRun['comparison']>[number];

/** Why a preset's standing check cannot be saved (the daemon's own rules), or null. */
export function presetCheckProblem(c: FlowPresetCheck): string | null {
  if (!c.title.trim()) return 'Say what must be true.';
  const planned = c.kind === 'api' && (c.requests?.length ?? 0) > 0;
  if ((c.kind === 'command' || c.kind === 'api' || c.kind === 'metric') && !planned && !c.command?.trim()) return 'A command or metric check needs the command that decides it; an API check its command or its requests.';
  if (c.kind === 'metric' && (!c.metric?.name.trim() || !Number.isFinite(c.metric.target))) return 'A metric needs a name and a numeric target.';
  if (planned && c.requests?.some((r) => !r.assertions?.length)) return 'Each request needs at least one assertion, such as its status.';
  if (planned && c.requests?.some((r) => !r.url.trim().startsWith('{{base_url}}'))) return 'Each request URL starts with {{base_url}}: Otto runs it on the port it chose.';
  return null;
}
