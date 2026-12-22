// Shared run-monitoring shapes and words (lib/components/run/*): the agents
// working now, their time and silence, the checks' honest provenance. No
// feature imports — Factory's work items and Workflows' runs both feed these
// structurally (their own types carry the same field names). Pure (node:test).
import { elapsed, type WordTone } from '../../statusWords.ts';

export type RunGlyph = 'success' | 'failed' | 'needs' | 'running' | 'queued' | 'idle';

/** One agent working on a run. */
export interface RunAgent {
  id: string;
  role: string;
  provider: string;
  model: string | null;
  task_title: string | null;
  status: 'starting' | 'working' | 'waiting' | 'quiet' | 'stalled' | 'done' | 'failed';
  activity: string | null;
  last_message: string | null;
  quiet_secs: number;
  active_secs: number;
  budget_secs: number | null;
  session_id: string | null;
}

/** One check: what was run, by whom, and what it proved. */
export interface RunCheck {
  id: string;
  title: string;
  kind: 'command' | 'screenshot' | 'manual';
  command: string | null;
  status: 'pending' | 'running' | 'passed' | 'failed' | 'blocked' | 'waived';
  run_by: 'agent' | 'otto' | null;
  /** An agent judged it by reading: no command ran. */
  judged?: boolean;
  exit_code: number | null;
  duration_secs: number | null;
  output_tail: string | null;
  preexisting: boolean;
  blocked_reason: string | null;
}

/** One decision a run waits on. */
export interface RunGateAction {
  id: string;
  label: string;
  style: 'primary' | 'default' | 'ghost' | 'danger';
  needs_answer?: boolean;
  effect?: string;
}
export interface RunGate {
  id: string;
  title: string;
  body: string;
  actions: RunGateAction[];
  created_at: string;
}

/** One line of a run's activity log. */
export interface RunLogEntry {
  at: string;
  by: 'you' | 'otto' | 'agent' | 'system';
  by_name: string | null;
  text: string;
}

/** One step of a stage rail. */
export interface RunStageRow {
  id: string;
  label: string;
  word: string;
  tone: WordTone;
  glyph: RunGlyph;
  /** Wall time or another short fact ("12m"). */
  meta?: string | null;
  /** One or two sentences (clamped to two lines). */
  summary?: string | null;
}

/** Wall / working time: "45s", "38m", "1h 12m"; "—" when unknown. */
export function formatDuration(secs: number | null | undefined): string {
  if (secs == null || !Number.isFinite(secs)) return '—';
  return elapsed(Math.max(0, secs) * 1000);
}

export const agentIsLive = (a: Pick<RunAgent, 'status'>): boolean => a.status !== 'done' && a.status !== 'failed';

/** "6m of 20m" (or "6m" with no budget). */
export function agentTime(a: Pick<RunAgent, 'active_secs' | 'budget_secs'>): string {
  const used = formatDuration(a.active_secs);
  return a.budget_secs ? `${used} of ${formatDuration(a.budget_secs)}` : used;
}

/** "Quiet for 4m" after a minute of silence, "Stalled · quiet for 12m"; null while it is active. */
export function quietLabel(a: Pick<RunAgent, 'status' | 'quiet_secs'>): string | null {
  if (a.status === 'stalled') return `Stalled · quiet for ${formatDuration(a.quiet_secs)}`;
  if (!agentIsLive(a) || a.quiet_secs < 60) return null;
  return `Quiet for ${formatDuration(a.quiet_secs)}`;
}

const AGENT_WORDS: Record<RunAgent['status'], string> = {
  starting: 'Starting', working: 'Working', waiting: 'Waiting', quiet: 'Quiet', stalled: 'Stalled', done: 'Done', failed: 'Failed',
};
export const agentWord = (a: Pick<RunAgent, 'status'>): string => AGENT_WORDS[a.status] ?? a.status;

/** Who ran a check, honestly: only a command the daemon ran is "Run by Otto". */
export function checkRunBy(c: Pick<RunCheck, 'run_by'> & Partial<Pick<RunCheck, 'command' | 'kind' | 'status' | 'judged'>>): string {
  if (c.judged) return 'Judged by an agent';
  // Nothing to run: an agent read the code, or a person decided.
  if (c.kind === 'manual' && !c.command) return c.run_by ? (c.status === 'pending' ? 'An agent judges it' : 'Judged by an agent') : c.status === 'passed' ? 'Checked by a person' : 'Not checked yet';
  if (c.run_by === 'otto') return 'Run by Otto';
  if (c.run_by === 'agent') return 'Run by the agent, observed by Otto';
  return 'Not run yet';
}

const CHECK_WORDS: Record<RunCheck['status'], { word: string; tone: WordTone; glyph: RunGlyph }> = {
  pending: { word: 'Not run', tone: '', glyph: 'idle' },
  running: { word: 'Running', tone: '', glyph: 'running' },
  passed: { word: 'Passed', tone: 'success', glyph: 'success' },
  failed: { word: 'Failed', tone: 'danger', glyph: 'failed' },
  blocked: { word: 'Blocked', tone: 'warning', glyph: 'needs' },
  waived: { word: 'Waived', tone: '', glyph: 'idle' },
};
/** A check that ran but has no verdict yet is not "Not run": its exit code is already in the row. */
export const checkWord = ({ status: s, run_by, exit_code }: Pick<RunCheck, 'status'> & Partial<Pick<RunCheck, 'run_by' | 'exit_code'>>) =>
  s === 'pending' && (run_by || exit_code != null)
    ? { ...CHECK_WORDS.pending, word: 'Not judged yet' }
    : (CHECK_WORDS[s] ?? { word: s, tone: '' as WordTone, glyph: 'idle' as RunGlyph });

const BY: Record<RunLogEntry['by'], string> = { you: 'You', otto: 'Otto', agent: 'Agent', system: 'Otto' };
/** Who wrote a log line: the name when known, else You / Otto / Agent. */
export const logAuthor = (e: Pick<RunLogEntry, 'by' | 'by_name'>): string => (e.by === 'you' ? 'You' : e.by_name || BY[e.by] || e.by);

/** A run's stored report as Markdown a person reads: without the bare
 *  "Markdown" line and rule an agent may put before it, and with what a failed
 *  run is told to do next in the words of its button (older reports said to
 *  start a new run, which was never needed). */
export function reportMarkdown(md: string): string {
  return md
    .trim()
    .replace(/^(?:`{3,})?markdown[ \t]*(?:\r?\n|$)/i, '')
    .trim()
    .replace(/^(?:-{3,}|\*{3,})[ \t]*(?:\r?\n|$)/, '')
    .trim()
    .replace(/Fix the cause above and start a new run;/g, 'Fix the cause above, then press Continue;');
}

/** An engine job's label as people read it. The engine names a job "<step> ·
 *  <key>" ("Plan & Architecture · planner-0"): a key that says who works reads
 *  as that, any other machine key (ids, digests, rounds) leaves the step. */
export function agentTitle(label: string): string {
  const at = label.indexOf(' · ');
  if (at < 0) return label;
  const step = label.slice(0, at);
  const job = label.slice(at + 3).trim();
  const planner = /^planner-(\d+)$/.exec(job);
  if (planner) return `${step} · Planner${planner[1] === '0' ? '' : ` ${Number(planner[1]) + 1}`}`;
  const scanner = /^discovery-\d+-(\d+)$/.exec(job);
  if (scanner) return `${step} · Scanner ${scanner[1]}`;
  const lens = /^lens-\d+-(.+)$/.exec(job);
  if (lens) return `${step} · ${lens[1].replace(/[-_]/g, ' ')}`;
  if (/^(verifier|triage)-/.test(job)) return `${step} · Verifier`;
  return /^\S*[-_:]\S*$/.test(job) ? step : label;
}
