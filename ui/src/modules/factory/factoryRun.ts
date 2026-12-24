// What a work item's page reads from the run behind it: which attempt a stage
// or a task is on and why it goes again, what the reviewers of each round
// gave, why a check failed, and how to bring a finished branch home. Pure, so
// node:test covers it (unit/factoryRun.test.ts).
import type { FactoryCheck, FactoryItemDetail, FactoryPrRepo, FactoryStage, FactoryTask, FlowPlanChange, FlowPresetConfig, FlowRunSnapshot, FlowTaskOutcome, ReviewScore, ThreadFlowCheck } from '../../lib/api/types';
import { plural } from '../../lib/plural.ts';

// ── Repositories ──────────────────────────────────────────────────────────

/** Whether a run may get more repositories: the daemon's own rule (`repos::picks` in otto-flows). */
export const picksRepos = (c: FlowPresetConfig | null | undefined): boolean =>
  !!c?.planner_picks_repos && !c.read_only && !c.keep_only_measured_wins && !c.explore_on_miss && !c.security
  && !c.steps?.some((s) => s.enabled && s.key === 'record_cases');

// ── Attempts ──────────────────────────────────────────────────────────────

export interface Attempt {
  n: number;
  /** null = not known (a resumed run gets more). */
  of: number | null;
  /** Why it goes again: "check “The tests pass” failed". */
  why: string;
  /** `why` is the daemon's own sentence. */
  told?: boolean;
}
/** "Attempt 3 of 4, because check “The tests pass” failed", or "Attempt 2: Its review asked for changes". */
export const attemptLine = (a: Attempt): string => `Attempt ${a.n}${a.of ? ` of ${a.of}` : ''}${a.told ? ':' : ', because'} ${a.why.replace(/\.$/, '')}`;
/** The most tries, when known; a resumed run may go past it. */
const within = (n: number, max: number | null | undefined): number | null => (max && n <= max ? max : null);
/** What the daemon counted, for a retry that no check of the run explains (an agent that stopped, a review). */
const counted = (x: { attempt?: number; retry_reason?: string | null; max_attempts?: number | null } | undefined): Attempt | null =>
  x?.attempt && x.attempt > 1 && x.retry_reason ? { n: x.attempt, of: within(x.attempt, x.max_attempts), why: x.retry_reason, told: true } : null;

const failed = (titles: readonly string[]): string =>
  titles.length === 1 ? `check “${titles[0]}” failed` : `${titles.length} checks failed: ${titles.map((t) => `“${t}”`).join(', ')}`;
const most = (ns: readonly number[]): number => ns.reduce((a, b) => Math.max(a, b), 0);
/** Failures in a row at the end of a check's runs inside its own task (round 0). */
function failsInTask(c: ThreadFlowCheck): number {
  let n = 0;
  for (const e of c.evidence.toReversed()) {
    if (e.round !== 0 || e.passed) break;
    n++;
  }
  return n;
}

/** The attempt a task is on, once its checks or its review sent it back. */
export function taskAttempt(run: FlowRunSnapshot | null | undefined, task: Pick<FactoryTask, 'id' | 'status' | 'attempt' | 'retry_reason' | 'max_attempts'>): Attempt | null {
  if (task.status !== 'running') return null;
  const t = run?.tasks.find((x) => x.id === task.id);
  if (!run || !t) return counted(task);
  const bad = run.checks.filter((c) => c.task_ids.length === 1 && c.task_ids[0] === t.id).map((c) => ({ c, n: failsInTask(c) })).filter((x) => x.n > 0);
  const n = bad.length ? most(bad.map((x) => x.n)) + 1 : t.fix_attempts ? t.fix_attempts + 1 : 1;
  if (n === 1) return counted(task);
  return { n, of: within(n, task.max_attempts), why: bad.length ? failed(bad.map((x) => x.c.title)) : 'its review asked for changes' };
}

/** Checks of the whole change that failed and are being fixed or run again. */
function retried(run: FlowRunSnapshot): ThreadFlowCheck[] {
  return run.checks.filter((c) => c.attempts > 0 && (c.status === 'failed' || c.status === 'pending') && c.evidence.at(-1)?.passed === false);
}
/** The attempt a stage is on. Build and Verify share the rounds of the whole change. */
export function stageAttempt(run: FlowRunSnapshot | null | undefined, item: Pick<FactoryItemDetail, 'stage' | 'plan'> & Partial<Pick<FactoryItemDetail, 'stage_info'>>, stage: FactoryStage): Attempt | null {
  if (item.stage !== stage || run?.run.finished_at) return null;
  const told = counted(item.stage_info?.find((s) => s.stage === stage));
  if (!run || (stage !== 'build' && stage !== 'verify')) return told;
  // Otto checks a finished repository while others are built: what fails there waits for its fix.
  const open = new Set(run.tasks.filter((t) => t.status !== 'done' && t.status !== 'skipped').map((t) => t.id));
  const again = retried(run).filter((c) => stage === 'verify' || c.task_ids.some((id) => open.has(id)));
  if (again.length) {
    const n = most(again.map((c) => c.attempts)) + 1;
    const of = most(again.map((c) => c.rounds_allowed));
    // Every round is used: it waits for a decision, not for another attempt.
    return n > of ? null : { n, of, why: failed(again.map((c) => c.title)) };
  }
  if (stage !== 'build') return told;
  const tasks = item.plan.tasks.map((t) => taskAttempt(run, t)).filter((a) => a !== null);
  return tasks.sort((a, b) => b.n - a.n)[0] ?? told;
}

/** Results Verify already has before it began: tasks ran their own checks, and Otto those of finished repositories. */
export function earlyResults(checks: readonly Pick<FactoryCheck, 'status'>[]): string | null {
  const ran = checks.filter((c) => c.status === 'passed' || c.status === 'failed');
  if (!ran.length) return null;
  const bad = ran.filter((c) => c.status === 'failed').length;
  return bad ? `${bad} of ${plural(checks.length, 'check')} failing so far` : `${ran.length} of ${plural(checks.length, 'check')} passed so far`;
}

/** What a check expects, in the plan's words. */
export function expected(run: FlowRunSnapshot | null | undefined, checkId: string): string | null {
  return run?.checks.find((c) => c.id === checkId)?.expect?.trim() || null;
}

/** Why a check failed, from its last run: the reason, never what was expected. */
export function whyFailed(run: FlowRunSnapshot | null | undefined, checkId: string): string | null {
  const c = run?.checks.find((x) => x.id === checkId);
  const e = c?.evidence.at(-1);
  if (!c || !e || e.passed) return null;
  const code = e.exit_code != null && !/exit(ed)?\b.*\d/i.test(e.summary) ? `“${e.command ?? c.command}” ended with exit code ${e.exit_code}. ` : '';
  const tries = c.attempts > 1 ? ` It failed ${c.attempts} times.` : '';
  return `${code}${e.summary.trim()}${tries}`.trim() || null;
}

// ── Review ────────────────────────────────────────────────────────────────

export interface ReviewRoundRow { round: number; lenses: { lens: string; score: number | null; note: string }[] }
/** Who read the change in each round and the score each gave, latest first. */
export function reviewRoundRows(run: Pick<FlowRunSnapshot, 'run'> | null | undefined): ReviewRoundRow[] {
  const by = new Map<number, ReviewScore[]>();
  for (const s of run?.run.review_scores ?? []) by.set(s.round, [...(by.get(s.round) ?? []), s]);
  return [...by].sort(([a], [b]) => b - a).map(([round, ss]) => ({ round, lenses: ss.map((s) => ({ lens: lensName(s.lens), score: s.score ?? null, note: s.note ?? '' })) }));
}
export const lensName = (lens: string): string => lens.replaceAll('_', ' ').replaceAll('-', ' ');
/** Why the review ended, without the daemon's "Stopped after review round 1:". */
export function reviewEnd(summary: string | null | undefined): string | null {
  const m = /^Stopped after review round \d+:\s*(.+)$/s.exec(summary?.trim() ?? '');
  return m ? m[1].replace(/^./, (c) => c.toUpperCase()) : null;
}

// ── The plan and its repositories ─────────────────────────────────────────

export interface PlanChangeRow { id: string; word: string; tone: '' | 'success' | 'warning'; who: string; why: string; decision: string; did: string[] }
const CHANGE: Record<FlowPlanChange['status'], [string, PlanChangeRow['tone']]> = { requested: ['Asked for', ''], waiting: ['Waits for you', 'warning'], applied: ['Done', 'success'], refused: ['Refused', ''] };
/** One change to an open run's plan, in plain rows. */
export function planChangeRow(c: FlowPlanChange): PlanChangeRow {
  const list = (word: string, xs: readonly string[]): string[] => xs.map((x) => `${word}: ${x}`);
  const checks = (n: number, word: string): string[] => (n ? [`${plural(n, 'check')} ${word}`] : []);
  const [word, tone] = CHANGE[c.status];
  return {
    id: c.id, word, tone, who: c.asked_by.join(', '), why: c.reason, decision: c.decision,
    did: [
      ...c.repos.map((r) => `Repository ${r.name || r.path.split('/').filter(Boolean).at(-1)}${r.reason ? `: ${r.reason}` : ''}`),
      ...(c.status === 'applied' ? [] : c.wants), ...list('Added', c.added), ...list('Changed', c.edited), ...list('Dropped', c.dropped),
      ...checks(c.checks_added.length, 'added'), ...checks(c.checks_dropped.length, 'dropped'), ...c.notes,
    ],
  };
}

/** The repositories Ship lists one by one: only when the run changed several. */
export const shipRepos = (d: Pick<FactoryItemDetail, 'pr_repos'>): FactoryPrRepo[] => ((d.pr_repos?.length ?? 0) > 1 ? d.pr_repos! : []);
/** The repository "Open pull request" is about next. */
export const nextPrRepo = (d: Pick<FactoryItemDetail, 'pr_repos'>): string => (d.pr_repos?.find((r) => r.can_open) ?? d.pr_repos?.[0])?.repo ?? '';

// ── Where the work is ─────────────────────────────────────────────────────

/** A word a shell takes as it is, else in single quotes. */
export const shellWord = (s: string): string => (/^[\w@%+=:,./-]+$/.test(s) ? s : `'${s.replaceAll("'", "'\\''")}'`);
/** The commands that look at a finished branch and bring it into the checkout. */
export function bringHome(repo: string, branch: string, base: string | null): { look: string; merge: string } {
  const git = `git -C ${shellWord(repo)}`;
  return { look: `${git} diff ${shellWord(`${base ?? 'HEAD'}...${branch}`)}`, merge: `${git} merge ${shellWord(branch)}` };
}

/** What a stopped or failed run finished, task by task. */
export function tasksDone(tasks: readonly FlowTaskOutcome[] | undefined): string | null {
  if (!tasks?.length) return null;
  const n = tasks.filter((t) => t.state === 'integrated').length;
  return `${n} of ${plural(tasks.length, 'task')} finished`;
}

/** Why git or the host refused, as a person reads it; `raw` is what they said. */
export function prFailure(text: string): { words: string; raw: string | null } {
  const t = text.trim();
  const is = (re: RegExp): boolean => re.test(t);
  const words =
    is(/no (configured push destination|remote|such remote)|has no remote|does not appear to be a git repository/i) ? 'This repository has no remote to send the branch to. Add one, then try again.'
    : is(/authentication failed|permission denied|could not read (username|password)|access denied|\b(401|403)\b/i) ? 'The Git host refused the sign-in. Check the account linked to this repository on the Git page.'
    : is(/could not resolve host|timed out|connection (refused|reset)|network is unreachable/i) ? 'The Git host can’t be reached. Check the connection, then try again.'
    : is(/repository not found|\b404\b/i) ? 'The Git host doesn’t know this repository, or the linked account can’t see it.'
    : is(/push rejected|non-fast-forward|fetch first|stale info/i) ? 'The branch on the Git host has commits this one does not have.'
    : is(/hook declined|protected branch/i) ? 'The Git host does not accept this branch: a rule or a hook refused it.'
    : is(/^(fatal|error|remote|git)\b.*:|\n|\bgit push\b/im) ? 'Git could not send the branch.'
    : null;
  return words ? { words, raw: t } : { words: t, raw: null };
}
