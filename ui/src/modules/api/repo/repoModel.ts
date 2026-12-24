// Words and small decisions of "API from a repository". Pure, so unit tests
// cover them without a page.
import type {
  RepoChange,
  RepoCollection,
  RepoJob,
  RepoLook,
  RepoOpRow,
  RepoOrigin,
  RepoReport,
  RepoStage,
  RepoTryPlan,
  RepoTryResult,
} from '../../../lib/api/types';
import { plural } from '../../../lib/plural.ts';

export const STAGES: readonly { id: RepoStage; label: string }[] = [
  { id: 'opening', label: 'Opening the folder' },
  { id: 'docs', label: 'Looking for documentation in the Vault' },
  { id: 'reading', label: 'Reading routes, bodies, responses and logins' },
  { id: 'checking', label: 'Checking the document and its examples' },
];

export { isOver, justEnded } from './repoJobs.ts';

/** Where a step of the reading stands. */
export function stepState(step: RepoStage, now: RepoStage): 'done' | 'now' | 'later' {
  const at = STAGES.findIndex((s) => s.id === now);
  const mine = STAGES.findIndex((s) => s.id === step);
  if (at < 0) return 'done';
  return mine < at ? 'done' : mine === at ? 'now' : 'later';
}

/** "42%, 1200 of 2900 files", or null while nothing can be counted. */
export function readLine(job: Pick<RepoJob, 'stage' | 'percent' | 'files_done' | 'files_total'>): string | null {
  if (job.stage !== 'reading' || job.percent === null) return null;
  return `${job.percent}%, ${job.files_done} of ${plural(job.files_total, 'file')}`;
}

const ORIGIN: Record<RepoOrigin, string> = {
  repo_spec: 'the repository’s own spec',
  code: 'the code',
  docs: 'the documentation',
  agent: 'an agent',
  unknown: 'nowhere yet',
};
export const originWords = (o: RepoOrigin): string => ORIGIN[o];

/** "30 from the code · 8 from the documentation · 4 with something unknown". */
export function countsLine(counts: Record<RepoOrigin, number>): string {
  const out: string[] = [];
  for (const o of ['repo_spec', 'code', 'docs', 'agent'] as const) {
    if (counts[o]) out.push(`${counts[o]} from ${ORIGIN[o]}`);
  }
  if (counts.unknown) out.push(`${counts.unknown} with something unknown`);
  return out.join(' · ');
}

/** The parts of a request an agent filled in and the person accepted. */
export function agentParts(row: RepoOpRow): string[] {
  const out: string[] = [];
  if (row.request === 'agent') out.push('body');
  if (row.response === 'agent') out.push('response');
  if (row.auth === 'agent') out.push('login');
  return out;
}

export interface StateWords {
  label: string;
  tone: 'ok' | 'warn';
}

export function stateWords(row: RepoOpRow): StateWords {
  switch (row.state) {
    case 'checked': {
      const more = [
        ...(agentParts(row).length ? [`${agentParts(row).join(' and ')} from an agent`] : []),
        ...(row.edited.length ? ['edited by you'] : []),
      ];
      return { label: ['Checked', ...more].join(', '), tone: 'ok' };
    }
    case 'body_unknown':
      return { label: 'Body not known', tone: 'warn' };
    case 'response_unknown':
      return { label: 'Response not known', tone: 'warn' };
    case 'login_unknown':
      return { label: 'Login not known', tone: 'warn' };
    case 'not_in_code':
      return { label: 'Not found in the code', tone: 'warn' };
    case 'removed':
      return { label: 'Removed from the code', tone: 'warn' };
  }
}

export const needsLook = (row: RepoOpRow): boolean => row.state !== 'checked';

/** "/offers [www.a.example]": the path with the host or the patterns that keep
 *  two routes of one method and path apart. */
export const routeText = (row: RepoOpRow): string =>
  row.key.startsWith(`${row.method} `) ? row.key.slice(row.method.length + 1) : row.path;

/** "NewOrder, Order": what goes in and what comes back. */
export function shapes(row: RepoOpRow): string {
  return [row.body, row.returns].filter(Boolean).join(', ') || '—';
}

/** "orders.py:28" (the whole path is the tooltip). */
export function placeLabel(file: string, line: number | null): string {
  const name = file.slice(file.lastIndexOf('/') + 1);
  return line ? `${name}:${line}` : name;
}

/** The IDE on that line; null for a path that leaves the repository. */
export function placeRoute(root: string, file: string, line: number | null): string | null {
  const rel = file.replace(/^\.\/+/, '');
  if (!root || !rel || rel.split('/').includes('..')) return null;
  const abs = rel.startsWith('/') ? rel : `${root.replace(/\/+$/, '')}/${rel}`;
  const q = new URLSearchParams({ root, file: abs });
  if (line && line > 0) q.set('line', String(line));
  return `ide?${q.toString()}`;
}

/** "src/orders.py:28" as an agent cites it. */
export function parsePlace(text: string): { file: string; line: number | null } {
  const m = /^(.+):(\d+)$/.exec(text);
  return m ? { file: m[1], line: Number(m[2]) } : { file: text, line: null };
}

export const shortCommit = (sha: string | null): string => (sha ? sha.slice(0, 7) : '');

export interface CheckLine {
  /** One of each kind in a list. */
  id: 'routes' | 'notes' | 'unread' | 'documented' | 'from_code' | 'spec' | 'environment' | 'requests';
  ok: boolean;
  text: string;
  /** What exactly, for the lines that name several. */
  detail?: string[];
}

/** The reader's words for a route only the documentation has. Its place is in
 *  the document, not in the repository. */
const DOCUMENTED_ONLY = 'Documented, but not found in the code';
export const documentedOnly = (look: RepoLook): boolean => look.reason === DOCUMENTED_ONLY;

/** What the places that need a look are, the two kinds apart. */
export function lookLines(looks: readonly RepoLook[]): CheckLine[] {
  const documented = looks.filter(documentedOnly).length;
  const unread = looks.length - documented;
  const out: CheckLine[] = [];
  if (unread) out.push({ id: 'unread', ok: false, text: `${plural(unread, 'place')} in the code may hold a route Otto could not read` });
  if (documented) out.push({ id: 'documented', ok: false, text: `${plural(documented, 'documented route')} ${documented === 1 ? 'was' : 'were'} not found in the code` });
  return out;
}

function routesLine(report: RepoReport, rows: readonly RepoOpRow[]): CheckLine {
  const missing = rows.filter((r) => r.state === 'removed' || r.state === 'not_in_code');
  if (report.truncated) {
    return { id: 'routes', ok: false, text: `The repository is too large to read whole. ${plural(report.files_scanned, 'file')} were read, so routes may be missing.` };
  }
  if (missing.length) {
    return {
      id: 'routes',
      ok: false,
      text: `${plural(missing.length, 'request')} ${missing.length === 1 ? 'has' : 'have'} no route in the code`,
      detail: missing.map((r) => r.key),
    };
  }
  const unread = lookLines(report.needs_look).find((l) => l.id === 'unread');
  if (unread) return unread;
  if (!rows.length) return { id: 'routes', ok: false, text: 'No route was found in the code' };
  return { id: 'routes', ok: true, text: 'Every request has a route in the code' };
}

/** Why something is missing, where the reader knows. */
function whyLines(notes: readonly string[]): CheckLine[] {
  if (!notes.length) return [];
  return [{ id: 'notes', ok: false, ...(notes.length === 1 ? { text: notes[0] } : { text: `${notes.length} reasons why something may be missing`, detail: [...notes] }) }];
}

/** What a reading of code is worth, with the number a person should look at. */
export const limitsText = (looks: number): string =>
  `Read from the code. Some routes or details may be missing.${looks ? ` ${looks} ${looks === 1 ? 'needs' : 'need'} a look.` : ''}`;

/** The lines above a collection's table, worst news included. */
export function checkLines(report: RepoReport, rows: readonly RepoOpRow[]): CheckLine[] {
  const out = [routesLine(report, rows), ...whyLines(report.notes ?? []), ...lookLines(report.needs_look).filter((l) => l.id === 'documented')];
  if (report.spec_file && report.only_in_code.length) {
    out.push({
      id: 'from_code',
      ok: false,
      text: `${plural(report.only_in_code.length, 'route')} ${report.only_in_code.length === 1 ? 'is' : 'are'} missing from ${report.spec_file} and came from the code`,
      detail: report.only_in_code,
    });
  }
  const wrong = [...report.spec_errors, ...report.example_errors];
  out.push(wrong.length
    ? { id: 'spec', ok: false, text: report.spec_errors.length ? 'The spec is not valid yet' : `${plural(report.example_errors.length, 'example')} ${report.example_errors.length === 1 ? 'does' : 'do'} not match the schema`, detail: wrong }
    : { id: 'spec', ok: true, text: 'The spec is valid and every example matches its schema' });
  return out;
}

export function environmentLine(c: Pick<RepoCollection, 'environment_name' | 'missing_vars'>): CheckLine {
  if (!c.environment_name) return { id: 'environment', ok: false, text: 'No environment holds the address yet' };
  if (c.missing_vars.length) return { id: 'environment', ok: false, text: `Fill in ${c.missing_vars.join(', ')} for ${c.environment_name}` };
  return { id: 'environment', ok: true, text: `Address and login set up for ${c.environment_name}` };
}

/** The lines above a saved collection: its reading, its environment, and what
 *  needs a look, with the same number as the tab of that name. */
export function collectionLines(c: RepoCollection): CheckLine[] {
  const looks = c.operations.filter(needsLook).length;
  const out = [...checkLines(c.report, c.operations), environmentLine(c)];
  const places = c.report.needs_look.length;
  if (looks && places) {
    const documented = c.report.needs_look.filter(documentedOnly).length;
    const parts = [plural(looks, 'request')];
    if (places > documented) parts.push(`${plural(places - documented, 'place')} in the code`);
    if (documented) parts.push(plural(documented, 'documented route'));
    const last = parts.pop();
    out.push({ id: 'requests', ok: false, text: `${looks + places} things need a look: ${parts.join(', ')} and ${last}` });
  } else if (looks) {
    out.push({ id: 'requests', ok: false, text: `${plural(looks, 'request')} ${looks === 1 ? 'needs' : 'need'} a look` });
  }
  return out;
}

/** What a person should know before saving; empty when nothing is unusual. */
export function readNotes(report: RepoReport, dirty: boolean): string[] {
  const out: string[] = [];
  if (report.spec_file) out.push(`Started from ${report.spec_file} in the repository.`);
  if (report.docs) out.push(`Gaps were filled from ${report.docs.path} in the Vault “${report.docs.vault}”.`);
  if (report.docs_error) out.push(`The Vault documentation was not used: ${report.docs_error}`);
  if (dirty) out.push('Includes changes that are not committed yet.');
  if (report.secrets_hidden) out.push(`${plural(report.secrets_hidden, 'example value')} looked like a secret and ${report.secrets_hidden === 1 ? 'was' : 'were'} left out.`);
  return out;
}

const KINDS: Record<RepoChange['kind'], string> = {
  added: 'New',
  changed: 'Changed',
  removed: 'Removed from the code',
  deleted_by_you: 'You deleted this request',
};
export const changeKind = (kind: RepoChange['kind']): string => KINDS[kind];

/** What applying one line does, in a sentence. */
export function changeWords(c: RepoChange): string {
  if (c.kind === 'added') return 'Adds the request';
  if (c.kind === 'removed') return 'Marks the request as removed and keeps it';
  if (c.kind === 'deleted_by_you') return 'Adds it back';
  const parts = [
    ...(c.updates.length ? [`Updates ${c.updates.join(', ')}`] : []),
    ...(c.keeps.length ? [`${c.updates.length ? 'keeps' : 'Keeps'} your ${c.keeps.join(', ')}`] : []),
  ];
  return parts.join('; ');
}

/** Ticked at first: everything but the requests the person deleted. */
export const defaultPicks = (changes: readonly RepoChange[]): string[] =>
  changes.filter((c) => c.kind !== 'deleted_by_you').map((c) => c.key);

/** Whether the picked requests may be sent: a target nobody can call "not
 *  production" needs the person's own tick (the daemon refuses without it). */
export const mayTry = (plan: Pick<RepoTryPlan, 'origin' | 'refused' | 'unsure'>, ticked: boolean): boolean =>
  !!plan.origin && !plan.refused && (!plan.unsure || ticked);

export function resultWords(r: RepoTryResult): StateWords {
  if (r.needs_confirm) return { label: 'Not sent: the login is new to this host', tone: 'warn' };
  if (r.error) return { label: r.error, tone: 'warn' };
  const status = r.status === null ? 'No answer' : String(r.status);
  if (r.redirects_to) return { label: `${status}, redirects to ${r.redirects_to}, not followed`, tone: 'warn' };
  if (r.fits === false) return { label: `${status}, differs from the spec${r.note ? `: ${r.note}` : ''}`, tone: 'warn' };
  const ok = r.status !== null && r.status < 400;
  return { label: [status, r.fits ? 'matches the spec' : (r.note ?? '')].filter(Boolean).join(', '), tone: ok ? 'ok' : 'warn' };
}
