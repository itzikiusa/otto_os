// The words and the numbers of remote work, pure (unit/remoteWork.test.ts).
import type {
  RemoteComputer, RemoteHostFolder, RemoteRun, RemoteRunState, RemoteWorkerStatus,
} from '../api/types';
import type { BadgeTone } from '../status';
import { formatBytes } from '../metric-format.ts';
import { plural } from '../plural.ts';
import { safeJsonParseArray } from '../safeJson.ts';

/** macOS before 14, or no video encoder in the hardware. */
export const CANT_SHARE = 'This Mac can’t show its screens to another one. That needs macOS 14 or later, and a Mac with a built-in video encoder.';

/** While macOS asks the person here. */
export const CONFIRM_HERE = 'Confirm on this Mac with Touch ID or your password.';

export interface Word {
  label: string;
  tone: BadgeTone;
  /** Moving right now. */
  live: boolean;
}

/** A folder on this Mac: its name, whose it is, and what deleting it means. */
export function folderText(
  f: Pick<RemoteHostFolder, 'kind' | 'client_name' | 'repo_name'>,
): { name: string; about: string; warning: string } {
  const who = f.client_name || 'a computer no longer in the list';
  const repo = f.repo_name || 'a project';
  switch (f.kind) {
    case 'snapshot': return {
      name: `${repo}, sent from this Mac`,
      about: 'A copy kept to send only what changed',
      warning: `The copy of ${repo} that Otto keeps to send only what changed is deleted. Your project is not touched. The next run sends all files again.`,
    };
    case 'runs': return {
      name: `Outputs of ${who}`,
      about: 'Output and result files of commands that ran here',
      warning: `Output and result files of the ended commands of ${who} are deleted from this Mac. What was already brought back stays there; the rest is lost.`,
    };
    case 'repository': return {
      name: repo,
      about: `From ${who}, with its build caches`,
      warning: `The copy of ${repo} from ${who} and its build caches are deleted from this Mac. The next run sends everything again and builds from the start.`,
    };
  }
}

export function runEnded(state: RemoteRunState): boolean {
  return state === 'done' || state === 'failed' || state === 'cancelled' || state === 'lost';
}

type RunLike = Pick<RemoteRun, 'state' | 'exit_code' | 'cancelling' | 'reconnecting_since'>;

/** A run in one word. A command that ended with another code than 0 failed,
 *  whatever Otto's part of it did. */
export function runWord(run: RunLike): Word {
  if (!runEnded(run.state)) {
    if (run.cancelling) return { label: 'Canceling', tone: 'warn', live: true };
    if (run.reconnecting_since) return { label: 'Reconnecting', tone: 'warn', live: true };
  }
  switch (run.state) {
    case 'preparing': return { label: 'Preparing', tone: 'info', live: true };
    case 'sending': return { label: 'Sending', tone: 'info', live: true };
    case 'queued': return { label: 'Waiting its turn', tone: 'neutral', live: false };
    case 'running': return { label: 'Running', tone: 'info', live: true };
    case 'collecting': return { label: 'Bringing files back', tone: 'info', live: true };
    case 'done':
      return run.exit_code === 0
        ? { label: 'Succeeded', tone: 'ok', live: false }
        : { label: `Failed · exit ${run.exit_code ?? '?'}`, tone: 'bad', live: false };
    case 'failed': return { label: 'Not completed', tone: 'bad', live: false };
    case 'cancelled': return { label: 'Canceled', tone: 'neutral', live: false };
    default: return { label: 'Unknown result', tone: 'warn', live: false };
  }
}

/** A command that failed with the words macOS uses when a sandbox refuses. It
 *  may be another reason, and a success needs no hint. Xcode's tools
 *  can say them about their `xcrun_db` cache, and work: that line gives no hint. */
export function sandboxMayBeWhy(run: Pick<RemoteRun, 'state' | 'exit_code'>, output: string): boolean {
  return run.state === 'done' && run.exit_code !== 0
    && output.split('\n').some((l) => /operation not permitted/i.test(l) && !l.includes('xcrun_db'));
}

/** The paragraph of the guide that lists what a command can't do there. */
export const SANDBOX_GUIDE = `#/walkthroughs/phone-and-remote/${encodeURIComponent('What the sandbox stops there')}`;

/** How long it ran (or runs) in seconds; null before it started. */
export function runSeconds(run: Pick<RemoteRun, 'started_at' | 'finished_at'>, now: number): number | null {
  const from = run.started_at ? Date.parse(run.started_at) : NaN;
  if (!Number.isFinite(from)) return null;
  const to = run.finished_at ? Date.parse(run.finished_at) : now;
  return Number.isFinite(to) ? Math.max(0, (to - from) / 1000) : null;
}

/** "1,204 files · 2.1 MB sent": what was in the folder, and what the network
 *  carried. */
export function sentLine(run: Pick<RemoteRun, 'sent_files' | 'transfer_bytes'>): string {
  if (!run.sent_files) return '';
  return `${countFiles(run.sent_files)} · ${formatBytes(run.transfer_bytes)} sent`;
}

export function countFiles(n: number): string {
  return `${n.toLocaleString('en-US')} ${n === 1 ? 'file' : 'files'}`;
}

export function computerWord(c: Pick<RemoteComputer, 'state'>): Word {
  switch (c.state) {
    case 'online': return { label: 'Online', tone: 'ok', live: false };
    case 'offline': return { label: 'Not reachable', tone: 'neutral', live: false };
    case 'identity_changed': return { label: 'Identity changed', tone: 'bad', live: false };
    default: return { label: 'Refuses this Mac', tone: 'warn', live: false };
  }
}

/** Those a command can be sent to: one that this Mac may only control says 0
 *  jobs. One that doesn't answer says nothing, and stays. */
export function runComputers<T extends { status: Pick<RemoteWorkerStatus, 'max_jobs'> | null }>(list: readonly T[]): T[] {
  return list.filter((c) => c.status?.max_jobs !== 0);
}

/** "8 cores, load 2.1 · 1 of 2 running · 120 GB free". */
export function loadLine(s: RemoteWorkerStatus): string {
  if (!s.max_jobs) return 'Runs no commands for this Mac. Allow it there, in Settings → Remote computers.';
  const parts = [`${plural(s.load.cores, 'core')}${s.load.load1 == null ? '' : `, load ${s.load.load1.toFixed(1)}`}`];
  parts.push(s.running ? `${s.running} of ${s.max_jobs} running` : 'nothing running');
  if (s.queued) parts.push(`${s.queued} waiting`);
  if (s.load.memory_pressure && s.load.memory_pressure !== 'normal') parts.push(`memory pressure ${s.load.memory_pressure}`);
  if (s.load.disk_free_bytes != null) parts.push(`${formatBytes(s.load.disk_free_bytes)} free`);
  return parts.join(' · ');
}

/** What people type as result files: one per line, or with commas. */
export function resultNames(text: string): string[] {
  return [...new Set(text.split(/[\n,]/).map((t) => t.trim()).filter(Boolean))];
}

/** Output kept on the page. The whole of it can be saved. */
export const OUTPUT_KEPT = 400_000;

/** Add a piece; the start is dropped at a line once it is too long. */
export function addOutput(text: string, piece: string, kept = OUTPUT_KEPT): string {
  const all = text + piece;
  if (all.length <= kept) return all;
  const cut = all.length - kept;
  const line = all.indexOf('\n', cut);
  return all.slice(line < 0 || line - cut > 4000 ? cut : line + 1);
}

// CSI, OSC (title, link) and the short escapes.
const ESCAPES = /\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)|[@-Z\\-_])/g;

/** The last frame of a line that a progress bar wrote over with `\r`. */
function lastFrame(line: string): string {
  const l = line.endsWith('\r') ? line.slice(0, -1) : line;
  return l.slice(l.lastIndexOf('\r') + 1);
}

/** Output as plain text: no escape codes, and of a progress bar only the last
 *  frame. */
export function plainOutput(text: string): string {
  if (!/[\r\x1b]/.test(text)) return text;
  return text.replace(ESCAPES, '').split('\n').map(lastFrame).join('\n');
}

/** Pairs of four, as people compare them: "AB12 CD34 …". */
export function groupedFingerprint(fp: string): string {
  return fp.replace(/[^0-9a-f]/gi, '').toUpperCase().replace(/(.{4})(?=.)/g, '$1 ');
}

/** The commands last run per folder, newest first. */
export interface LastCommand {
  folder: string;
  command: string;
  results: string;
}

export function rememberCommand(list: readonly LastCommand[], next: LastCommand, max = 30): LastCommand[] {
  return [next, ...list.filter((l) => l.folder !== next.folder)].slice(0, max);
}

export function parseLastCommands(raw: string | null): LastCommand[] {
  return safeJsonParseArray<LastCommand | null>(raw, []).filter((l): l is LastCommand =>
    !!l && typeof l.folder === 'string' && typeof l.command === 'string' && typeof l.results === 'string');
}
