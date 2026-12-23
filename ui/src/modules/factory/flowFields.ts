// The full Flow editor's field list: every key of `FlowPresetConfig`
// (crates/otto-flows/src/types.rs) with its group, its words, its range and
// Otto's default. unit/factoryFlowFields.test.ts reads the Rust struct and
// fails when a field has no editor here. Also the pure config arithmetic of
// "Customize": what an edit changed (`diffConfig`), and one value's reset.
// Import-free apart from types and number words, so node:test covers it.
import type { FactoryConfigPatch, FactoryDepth, FlowPresetConfig, FlowRole } from '../../lib/api/types';
import { formatCount } from '../../lib/metric-format.ts';
import { plural } from '../../lib/plural.ts';

export type FieldGroup = 'steps' | 'models' | 'limits' | 'behavior' | 'checks' | 'instructions';
export const FIELD_GROUPS: readonly { id: FieldGroup; label: string }[] = [
  { id: 'steps', label: 'Steps' },
  { id: 'models', label: 'Models' },
  { id: 'limits', label: 'Limits' },
  { id: 'behavior', label: 'Behavior' },
  { id: 'checks', label: 'Checks' },
  { id: 'instructions', label: 'Instructions' },
];

/** `custom`: its group draws its own editor (steps, models, lists, checks). */
export type FieldKind = 'count' | 'number' | 'minutes' | 'tokens' | 'toggle' | 'choice' | 'custom';
export interface FieldMeta {
  /** A config key, or `turn_budgets.<role>`. */
  key: string;
  group: FieldGroup;
  section?: string;
  label: string;
  /** One plain sentence. */
  hint: string;
  kind: FieldKind;
  /** In the unit the person types (minutes for `minutes`). */
  min?: number;
  max?: number;
  unit?: string;
  choices?: readonly { value: string; label: string }[];
  /** Otto's default; null = follows the depth or "none" (`nullWord`). */
  def?: unknown;
  /** What an empty box means ("No limit"); a depth-driven field shows the depth's number instead. */
  nullWord?: string;
  /** What 0 means ("no limit"). */
  zeroWord?: string;
  nullable?: boolean;
}

const DEPTH_CHOICES = [
  { value: 'quick', label: 'Quick' },
  { value: 'standard', label: 'Standard' },
  { value: 'deep', label: 'Deep' },
] as const;

export const FIELDS: readonly FieldMeta[] = [
  { key: 'steps', group: 'steps', label: 'Steps', hint: 'What the flow does, in order.', kind: 'custom' },

  { key: 'roles', group: 'models', label: 'Models per role', hint: 'Which agent, model and effort each role runs on.', kind: 'custom' },
  { key: 'extra_planners', group: 'models', label: 'Extra planners', hint: 'More planners that work side by side on steps marked “Several planners”; the lead merges their plans.', kind: 'custom', def: [] },

  { key: 'max_parallel_agents', group: 'limits', section: 'Parallel work', label: 'Parallel agents', hint: 'How many agents may work at the same time.', kind: 'count', min: 1, max: 32, def: 3 },
  { key: 'max_worktrees', group: 'limits', section: 'Parallel work', label: 'Worktrees', hint: 'How many agents may write code at the same time, each in its own copy.', kind: 'count', min: 1, max: 32, def: 3 },
  { key: 'session_mode', group: 'limits', section: 'Parallel work', label: 'Agent threads', hint: 'A fresh thread per task keeps context small; reusing one keeps what it learned.', kind: 'choice', choices: [{ value: 'new', label: 'New for each task' }, { value: 'reuse', label: 'Reuse' }], def: 'new' },
  { key: 'review_fix_iterations', group: 'limits', section: 'Rounds', label: 'Review and fix rounds', hint: 'How often reviewers look again after their findings are fixed.', kind: 'count', min: 0, max: 20, zeroWord: 'no fix rounds', def: 2 },
  { key: 'verify_fix_rounds', group: 'limits', section: 'Rounds', label: 'Verify and fix rounds', hint: 'How often a failing check is retried before it asks you.', kind: 'count', min: 0, max: 20, def: 3 },
  { key: 'depth', group: 'limits', section: 'Budgets', label: 'Depth', hint: 'Quick only lowers this flow’s numbers, Deep only raises them. It also says how long a run is expected to take.', kind: 'choice', choices: DEPTH_CHOICES, def: 'standard' },
  { key: 'run_budget_secs', group: 'limits', section: 'Budgets', label: 'Time for the whole run', hint: 'The run pauses with its result when it has worked this long. Leave empty for no limit.', kind: 'minutes', min: 0, max: 100_000, zeroWord: 'no limit', nullable: true, nullWord: 'No limit', def: null },
  { key: 'run_budget_tokens', group: 'limits', section: 'Budgets', label: 'New tokens for the whole run', hint: 'Input not served from cache, plus output. The run pauses when they are used. Leave empty for no limit.', kind: 'tokens', min: 0, zeroWord: 'no limit', nullable: true, nullWord: 'No limit', def: null },
  { key: 'max_total_tokens', group: 'limits', section: 'Budgets', label: 'Hard token cap', hint: 'Counts every token, cached ones too. Leave empty for none.', kind: 'tokens', min: 1000, nullable: true, nullWord: 'No cap', def: null },
  { key: 'turn_budgets.planner', group: 'limits', section: 'Expected time per agent turn', label: 'Planner and scanner', hint: 'How long you expect one turn to take. A longer one is asked about, never cut.', kind: 'minutes', min: 0, max: 10_080, zeroWord: 'not known', nullable: true, nullWord: 'Not known', def: null },
  { key: 'turn_budgets.plan_reviewer', group: 'limits', section: 'Expected time per agent turn', label: 'Plan reviewer', hint: 'Checks the plan against the code.', kind: 'minutes', min: 0, max: 10_080, zeroWord: 'not known', nullable: true, nullWord: 'Not known', def: null },
  { key: 'turn_budgets.builder', group: 'limits', section: 'Expected time per agent turn', label: 'Builder and fixer', hint: 'Writes code for one task.', kind: 'minutes', min: 0, max: 10_080, zeroWord: 'not known', nullable: true, nullWord: 'Not known', def: null },
  { key: 'turn_budgets.verifier', group: 'limits', section: 'Expected time per agent turn', label: 'Verifier and skeptic', hint: 'Runs the checks and challenges findings.', kind: 'minutes', min: 0, max: 10_080, zeroWord: 'not known', nullable: true, nullWord: 'Not known', def: null },
  { key: 'turn_budgets.reviewer', group: 'limits', section: 'Expected time per agent turn', label: 'Reviewer', hint: 'Reviews a task or the whole change through one lens.', kind: 'minutes', min: 0, max: 10_080, zeroWord: 'not known', nullable: true, nullWord: 'Not known', def: null },
  { key: 'turn_budgets.summary', group: 'limits', section: 'Expected time per agent turn', label: 'Summary and lead', hint: 'Writes the result and answers questions.', kind: 'minutes', min: 0, max: 10_080, zeroWord: 'not known', nullable: true, nullWord: 'Not known', def: null },
  { key: 'default_step_budget_secs', group: 'limits', section: 'Expected time per agent turn', label: 'Any turn of a step', hint: 'For steps that set no time of their own. A longer turn is asked about, never cut.', kind: 'minutes', min: 0, max: 10_080, zeroWord: 'not known', def: 0 },
  { key: 'min_free_disk_gb', group: 'limits', section: 'This Mac', label: 'Keep free disk space', hint: 'No new agent starts below this.', kind: 'number', min: 0, max: 100_000, unit: 'GB', def: 20 },
  { key: 'max_ram_percent', group: 'limits', section: 'This Mac', label: 'Stop adding agents at memory use', hint: 'No new agent starts above this.', kind: 'number', min: 1, max: 100, unit: '%', def: 92 },
  { key: 'use_heavy_lock', group: 'limits', section: 'This Mac', label: 'Queue heavy builds and tests', hint: 'One big build at a time; waiting does not use up an agent’s time.', kind: 'toggle', def: true },

  { key: 'pause_after_planning', group: 'behavior', section: 'Questions and pauses', label: 'Pause after planning', hint: 'Wait for you to read the plan and its checks before any code changes.', kind: 'toggle', def: false },
  { key: 'delegate_questions_to_ai', group: 'behavior', section: 'Questions and pauses', label: 'Let the lead answer questions', hint: 'Routine questions are answered for you. Approvals and blockers still ask you.', kind: 'toggle', def: false },
  { key: 'question_auto_answer_secs', group: 'behavior', section: 'Questions and pauses', label: 'Answer for me after', hint: 'If you have not answered by then, the lead goes with its own recommendation.', kind: 'minutes', min: 0, max: 10_080, zeroWord: 'waits for you', nullable: true, nullWord: 'Waits for you', def: null },
  { key: 'planner_picks_repos', group: 'behavior', section: 'Code and review', label: 'The plan can add repositories', hint: 'You pick one repository; the plan adds the others that must change, each on its own branch. Work items start with this on.', kind: 'toggle', def: false },
  { key: 'read_only', group: 'behavior', section: 'Code and review', label: 'Read only', hint: 'Agents report; they change no code.', kind: 'toggle', def: false },
  { key: 'review_lenses', group: 'behavior', section: 'Code and review', label: 'Review lenses', hint: 'One reviewer looks at the change through each of these.', kind: 'custom', def: ['correctness', 'security', 'performance', 'architecture', 'tests', 'usability'] },
  { key: 'require_build_gate_before_review', group: 'behavior', section: 'Code and review', label: 'Build must pass before review', hint: 'Reviewers never look at code that does not build.', kind: 'toggle', def: true },
  { key: 'delta_only_rereviews', group: 'behavior', section: 'Code and review', label: 'Review only what changed again', hint: 'From the second round on, reviewers read just the fixes. Saves tokens.', kind: 'toggle', def: true },
  { key: 'enforce_skill_evals', group: 'behavior', section: 'Code and review', label: 'Check that skills were followed', hint: 'Each task shows it used the skills it was given.', kind: 'toggle', def: true },
  { key: 'shared_context_digest', group: 'behavior', section: 'Code and review', label: 'Share one summary of the repository', hint: 'Made once per run instead of every agent reading everything. Saves tokens.', kind: 'toggle', def: true },
  { key: 'capture_before_after', group: 'behavior', section: 'Measuring and searching', label: 'Compare before and after', hint: 'Measure first, measure again at the end, and show both.', kind: 'toggle', def: false },
  { key: 'discovery_passes', group: 'behavior', section: 'Measuring and searching', label: 'Search passes', hint: 'How many times agents look for candidates (slow spots, defects).', kind: 'count', min: 1, max: 10, def: 1 },
  { key: 'finding_target', group: 'behavior', section: 'Measuring and searching', label: 'Candidates to look for', hint: 'Leads to collect before the work is planned.', kind: 'count', min: 0, max: 500, zeroWord: 'no target', def: 0 },
  { key: 'speedup_target', group: 'behavior', section: 'Measuring and searching', label: 'Speedup goal', hint: 'Needs a recorded replay to measure against. Empty takes it from the request.', kind: 'number', min: 1.01, max: 10_000, unit: '×', nullable: true, nullWord: 'From the request', def: null },
  { key: 'explore_on_miss', group: 'behavior', section: 'Measuring and searching', label: 'Keep exploring when a target is missed', hint: 'A missed target goes back to the planner for another idea.', kind: 'toggle', def: false },
  { key: 'explore_rounds', group: 'behavior', section: 'Measuring and searching', label: 'Exploring rounds', hint: 'How many times it may go back for another idea.', kind: 'count', min: 0, max: 20, def: 4 },
  { key: 'keep_only_measured_wins', group: 'behavior', section: 'Measuring and searching', label: 'Keep only measured wins', hint: 'A change stays only when its measured gain is large enough.', kind: 'toggle', def: false },
  { key: 'min_gain_pct', group: 'behavior', section: 'Measuring and searching', label: 'Smallest gain worth keeping', hint: 'Used by “Keep only measured wins”.', kind: 'number', min: 0, max: 1000, unit: '%', def: 5 },
  { key: 'security', group: 'behavior', section: 'Security review', label: 'Security targets', hint: 'Live targets, accounts and the checks a security review runs.', kind: 'custom', def: null },

  { key: 'checks', group: 'checks', label: 'Checks every run starts with', hint: 'The plan links each to its tasks, and may set one aside with a reason.', kind: 'custom', def: [] },
  { key: 'max_checks_per_task', group: 'checks', section: 'How checks run', label: 'Checks per task', hint: 'How many checks for an agent to judge the plan may give one task. Checks with a command are not counted.', kind: 'count', min: 1, max: 100, nullable: true, def: null },
  { key: 'checks_run_by_daemon', group: 'checks', section: 'How checks run', label: 'Otto runs the commands itself', hint: 'Otto runs each command once per version of the code, instead of asking an agent. Factory items have this on.', kind: 'toggle', def: false },

  { key: 'skills', group: 'instructions', label: 'Skills', hint: 'Every task uses these skills.', kind: 'custom', def: [] },
  { key: 'instructions', group: 'instructions', label: 'Instructions', hint: 'Every agent of the flow reads this.', kind: 'custom', def: '' },
];

const BY_KEY = new Map(FIELDS.map((f) => [f.key, f]));
const metaOf = (of: string | FieldMeta): FieldMeta | undefined => (typeof of === 'string' ? BY_KEY.get(of) : of);

export const ROLE_INFO: readonly { role: FlowRole; label: string; hint: string }[] = [
  { role: 'planner', label: 'Lead and planner', hint: 'Reads the code, writes the plan and leads the run' },
  { role: 'collector', label: 'Fact collector', hint: 'Looks up code, history, settings, data and logs before the plan' },
  { role: 'scanner', label: 'Scanner', hint: 'Searches the code for candidates' },
  { role: 'plan_reviewer', label: 'Plan reviewer', hint: 'Challenges the plan before work starts' },
  { role: 'implementer', label: 'Builder', hint: 'Writes the code, one task each' },
  { role: 'verifier', label: 'Verifier', hint: 'Runs the checks and records the proof' },
  { role: 'task_reviewer', label: 'Task reviewer', hint: 'Reviews one finished task' },
  { role: 'lens_reviewer', label: 'Reviewer', hint: 'Reviews the whole change, one agent per review lens' },
  { role: 'skeptic', label: 'Skeptic', hint: 'Tries to disprove each finding' },
  { role: 'fixer', label: 'Fixer', hint: 'Fixes failing checks and findings' },
  { role: 'summarizer', label: 'Summarizer', hint: 'Writes the result' },
];
const ROLE_LABEL = new Map(ROLE_INFO.map((r) => [r.role as string, r.label]));

// ── What a depth fills in (otto-flows presets.rs `depth_defaults`) ─────────

/** Counts used where the flow leaves them empty. */
export const DEPTH_FILL: Record<FactoryDepth, Record<string, number>> = {
  quick: { max_checks_per_task: 2 },
  standard: { max_checks_per_task: 4 },
  deep: { max_checks_per_task: 8 },
};
/** How long a run of a depth is expected to work. It ends nothing. */
export const DEPTH_EXPECTED_SECS: Record<FactoryDepth, number> = { quick: 3600, standard: 10_800, deep: 28_800 };
const DEPTH_WORD: Record<FactoryDepth, string> = { quick: 'Quick', standard: 'Standard', deep: 'Deep' };

// ── Words for values ──────────────────────────────────────────────────────

/** 5400 → "1 h 30 min", 90 → "1.5 min". */
export function durationWords(secs: number): string {
  const min = Math.round(secs / 6) / 10;
  if (min < 60) return `${min} min`;
  const h = Math.floor(min / 60);
  const rest = Math.round(min - h * 60);
  return rest ? `${h} h ${rest} min` : `${h} h`;
}

function valueWords(f: FieldMeta, v: unknown): string {
  if (v === 0 && f.zeroWord) return f.zeroWord.replace(/^./, (c) => c.toUpperCase());
  switch (f.kind) {
    case 'toggle':
      return v ? 'On' : 'Off';
    case 'choice':
      return f.choices?.find((c) => c.value === v)?.label ?? String(v);
    case 'minutes':
      return durationWords(Number(v));
    case 'tokens':
      return `${formatCount(Number(v))} tokens`;
    case 'count':
    case 'number':
      return f.unit === '%' || f.unit === '×' ? `${v}${f.unit}` : f.unit ? `${v} ${f.unit}` : String(v);
    default:
      return listWords(f.key, v);
  }
}

function listWords(key: string, v: unknown): string {
  if (Array.isArray(v)) {
    if (!v.length) return 'None';
    if (key === 'steps') return plural(v.filter((s: { enabled?: boolean }) => s.enabled).length, 'step');
    if (key === 'extra_planners') return plural(v.length, 'extra planner');
    if (key === 'checks') return plural(v.length, 'check');
    return v.join(', ');
  }
  if (key === 'security') {
    const n = (v as { targets?: unknown[] } | null)?.targets?.length ?? 0;
    return v ? (n ? plural(n, 'target') : 'Source only') : 'Not set';
  }
  if (typeof v === 'string') return v.trim() ? (v.length > 60 ? `${v.slice(0, 60)}…` : v) : 'None';
  return v == null ? 'None' : String(v);
}

function roleWords(a: { provider?: string | null; model?: string | null; effort?: string | null; account_id?: string | null } | null | undefined): string {
  if (!a || (!a.provider && !a.model && !a.effort)) return 'Default';
  return [a.provider ?? 'Default agent', a.model, a.effort, a.account_id && 'own account'].filter(Boolean).join(' · ');
}

/** What an empty box runs with: "3 h (Standard)", or the field's own word. */
export function emptyWords(of: string | FieldMeta, depth: FactoryDepth = 'standard'): string {
  const f = metaOf(of);
  if (!f) return '';
  // A field with its own word for "empty" is not filled in by the depth.
  const fill = f.nullWord ? undefined : DEPTH_FILL[depth]?.[f.key];
  if (fill !== undefined) return `${valueWords(f, fill)} (${DEPTH_WORD[depth]})`;
  return f.nullWord ?? 'None';
}

/** A field's value as people read it. */
export function fieldWords(of: string | FieldMeta, config: Partial<FlowPresetConfig>): string {
  const f = metaOf(of);
  const key = f?.key ?? (of as string);
  const v = getPath(config, key);
  if (key.startsWith('roles.')) return roleWords(v as never);
  if (!f) return v == null ? 'None' : typeof v === 'object' ? JSON.stringify(v) : String(v);
  if (v == null && f.nullable) return emptyWords(f, config.depth ?? 'standard');
  return valueWords(f, v);
}

/** "Default: 3" under a field. */
export function defaultWords(f: FieldMeta, depth: FactoryDepth = 'standard'): string {
  if (f.kind === 'custom') return '';
  return f.def == null ? emptyWords(f, depth) : valueWords(f, f.def);
}

export function fieldLabel(key: string): string {
  if (key.startsWith('roles.')) return `${ROLE_LABEL.get(key.slice(6)) ?? key.slice(6)} model`;
  const f = BY_KEY.get(key);
  if (!f) return key.replace(/_/g, ' ');
  return key.startsWith('turn_budgets.') ? `${f.label}, expected time per turn` : f.label;
}
export function groupOf(key: string): FieldGroup {
  return BY_KEY.get(key)?.group ?? BY_KEY.get(key.split('.')[0])?.group ?? 'limits';
}
export function sectionsOf(group: FieldGroup): { title: string; fields: FieldMeta[] }[] {
  const out: { title: string; fields: FieldMeta[] }[] = [];
  for (const f of FIELDS) {
    if (f.group !== group || !f.section) continue;
    const s = out.find((x) => x.title === f.section);
    if (s) s.fields.push(f);
    else out.push({ title: f.section, fields: [f] });
  }
  return out;
}

// ── Config arithmetic ─────────────────────────────────────────────────────

/** Keys whose members change one by one; everything else is replaced whole. */
const NESTED = ['roles', 'turn_budgets'] as const;
const isNested = (k: string): boolean => (NESTED as readonly string[]).includes(k);
type Obj = Record<string, unknown>;

export function getPath(o: unknown, path: string): unknown {
  const [a, b] = path.split('.');
  const v = (o as Obj | null | undefined)?.[a];
  return b === undefined ? v : (v as Obj | null | undefined)?.[b];
}
/** `o` with `path` set (new objects along the way). */
export function withPath<T extends object>(o: T, path: string, value: unknown): T {
  const [a, b] = path.split('.');
  if (b === undefined) return { ...o, [a]: value };
  return { ...o, [a]: { ...((o as Obj)[a] as Obj | undefined), [b]: value } };
}

/** Equal as the daemon reads it: a missing key is null, key order is nothing. */
export function sameValue(a: unknown, b: unknown): boolean {
  if (a == null && b == null) return true;
  if (a == null || b == null || typeof a !== typeof b) return false;
  if (Array.isArray(a) || Array.isArray(b)) {
    return Array.isArray(a) && Array.isArray(b) && a.length === b.length && a.every((x, i) => sameValue(x, b[i]));
  }
  if (typeof a === 'object') {
    const keys = new Set([...Object.keys(a as Obj), ...Object.keys(b as Obj)]);
    return [...keys].every((k) => sameValue((a as Obj)[k], (b as Obj)[k]));
  }
  // NaN is what a box holding no number is worth: the same as itself.
  return Object.is(a, b);
}

/** The paths at which `edited` differs from `base`. */
export function changedPaths(base: Partial<FlowPresetConfig>, edited: Partial<FlowPresetConfig>): string[] {
  const out: string[] = [];
  for (const k of new Set([...Object.keys(base), ...Object.keys(edited)])) {
    const a = (base as Obj)[k];
    const b = (edited as Obj)[k];
    if (isNested(k)) {
      for (const m of new Set([...Object.keys((a as Obj) ?? {}), ...Object.keys((b as Obj) ?? {})])) {
        const [x, y] = [(a as Obj | undefined)?.[m], (b as Obj | undefined)?.[m]];
        if (!sameValue(k === 'roles' ? roleOf(x) : x, k === 'roles' ? roleOf(y) : y)) out.push(`${k}.${m}`);
      }
    } else if (!sameValue(a, b)) out.push(k);
  }
  return out;
}
const roleOf = (v: unknown): unknown => ({ provider: null, model: null, effort: null, ...((v as Obj | null) ?? {}) });

/** What to send for an item: only the values the person changed. */
export function diffConfig(base: Partial<FlowPresetConfig>, edited: Partial<FlowPresetConfig>): FactoryConfigPatch {
  let out: Obj = {};
  for (const p of changedPaths(base, edited)) {
    const v = getPath(edited, p);
    // The daemon merges a role field by field: an account taken out is named.
    const own = p.startsWith('roles.') && (getPath(base, p) as Obj | null | undefined)?.account_id ? { account_id: null } : {};
    out = withPath(out, p, p.startsWith('roles.') ? { ...own, ...(roleOf(v) as Obj) } : (v ?? null));
  }
  return out as FactoryConfigPatch;
}

/** The daemon's merge: objects merge, lists and values replace. */
export function applyPatch(base: FlowPresetConfig, patch: FactoryConfigPatch | null | undefined): FlowPresetConfig {
  const merge = (a: unknown, b: unknown): unknown => {
    if (!b || typeof b !== 'object' || Array.isArray(b) || !a || typeof a !== 'object' || Array.isArray(a)) return b;
    const o: Obj = { ...(a as Obj) };
    for (const [k, v] of Object.entries(b)) if (v !== undefined) o[k] = merge(o[k], v);
    return o;
  };
  return patch ? (merge(base, patch) as FlowPresetConfig) : base;
}

/** The leaf paths a patch sets, in the editor's order. */
export function patchPaths(patch: FactoryConfigPatch | null | undefined): string[] {
  const out: string[] = [];
  for (const [k, v] of Object.entries(patch ?? {})) {
    if (isNested(k) && v && typeof v === 'object') out.push(...Object.keys(v).map((m) => `${k}.${m}`));
    else out.push(k);
  }
  const order = (p: string): number => {
    const i = FIELDS.findIndex((f) => f.key === p || f.key === p.split('.')[0]);
    return i < 0 ? FIELDS.length : i;
  };
  return out.sort((a, b) => order(a) - order(b));
}

/** The patch without `path` (one value's reset). */
export function withoutPath(patch: FactoryConfigPatch, path: string): FactoryConfigPatch {
  const [a, b] = path.split('.');
  const out: Obj = { ...(patch as Obj) };
  if (b === undefined) delete out[a];
  else {
    const inner = { ...(out[a] as Obj | undefined) };
    delete inner[b];
    if (Object.keys(inner).length) out[a] = inner;
    else delete out[a];
  }
  return out as FactoryConfigPatch;
}

/** A field's value in the unit the person types. */
const typedValue = (f: FieldMeta, v: number): number => (f.kind === 'minutes' ? v / 60 : v);
const isNumeric = (f: FieldMeta): boolean => f.kind === 'count' || f.kind === 'number' || f.kind === 'minutes' || f.kind === 'tokens';
const num = (n: number): string => n.toLocaleString('en-US');

/** "1 to 20", "At least 1,000 tokens"; '' when anything goes. */
export function rangeWords(f: FieldMeta): string {
  if (!isNumeric(f)) return '';
  const unit = f.kind === 'minutes' ? ' min' : f.kind === 'tokens' ? ' tokens' : f.unit ? (f.unit === 'GB' ? ' GB' : f.unit) : '';
  if (f.max === undefined) return f.min ? `At least ${num(f.min)}${unit}` : '';
  return `${num(f.min ?? 0)} to ${num(f.max)}${unit}`;
}
/** Why a field's value can't be saved, or null. NaN = the box holds no number. */
export function fieldProblem(f: FieldMeta, v: unknown): string | null {
  if (!isNumeric(f) || (v == null && f.nullable)) return null;
  const range = rangeWords(f);
  if (typeof v !== 'number' || Number.isNaN(v)) return `Enter a number${range ? `, ${range.replace(/^At/, 'at')}` : ''}.`;
  const n = typedValue(f, v);
  if (n < (f.min ?? 0) || n > (f.max ?? 1e12)) return range ? `Out of range. Use ${range.replace(/^At/, 'at')}.` : 'This number is out of range.';
  if ((f.kind === 'count' || f.kind === 'tokens') && !Number.isInteger(n)) return 'Use a whole number.';
  return null;
}
/** A step's own time, as a field. */
export const STEP_TIME: FieldMeta = { key: 'budget_secs', group: 'steps', label: 'Time', hint: '', kind: 'minutes', min: 0, max: 10_080 };

/** Why the config can't be used (the daemon refuses the same), or null. */
export function configProblem(c: FlowPresetConfig): string | null {
  if (!c.steps.some((s) => s.enabled)) return 'Turn on at least one step.';
  const late = c.steps.find((s) => fieldProblem(STEP_TIME, s.budget_secs ?? 0));
  if (late) return `Time of “${late.title}”: ${fieldProblem(STEP_TIME, late.budget_secs)}`;
  for (const f of FIELDS) {
    const v = getPath(c, f.key);
    const why = v === undefined ? null : fieldProblem(f, v);
    if (why) return `${fieldLabel(f.key)}: ${why}`;
  }
  const lens = c.review_lenses.find((l) => !/^[a-z0-9_-]{1,80}$/.test(l));
  if (lens !== undefined) return `The lens “${lens}” can use only lowercase letters, digits, - and _.`;
  return null;
}

/** The patch behind an item's effective config: `config_changes` names the
 *  keys the item set. A whole `roles` / `turn_budgets` key means its set entries. */
export function patchFromChanges(config: FlowPresetConfig, keys: readonly string[]): FactoryConfigPatch {
  let out: Obj = {};
  for (const k of keys) {
    const v = getPath(config, k);
    if (isNested(k)) {
      for (const [m, x] of Object.entries((v as Obj | null) ?? {})) {
        if (x != null && (k !== 'roles' || !sameValue(roleOf(x), roleOf(null)))) out = withPath(out, `${k}.${m}`, x);
      }
      // `roles.planner.model` names the role: it is sent whole.
    } else out = withPath(out, k.split('.').slice(0, 2).join('.'), getPath(config, k.split('.').slice(0, 2).join('.')) ?? null);
  }
  return out as FactoryConfigPatch;
}
