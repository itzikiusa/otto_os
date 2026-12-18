// Report-level engine lists do not prove a check completed on each language.
// A companion file is local evidence only. It never changes the saved report.
import { safeJsonParseResult } from '../../../lib/safeJson.ts';

const families = {
  sca: 'Dependencies (SCA)', sast: 'Source (SAST)', dast: 'Running app (DAST)',
  secrets: 'Secrets', configuration: 'Configuration', history: 'History', edge: 'Edge / CDN',
} as const;
export const coverageStates = {
  complete: 'Complete', partial: 'Partial', failed: 'Failed', skipped: 'Skipped', unavailable: 'Unavailable',
} as const;
interface CoverageRow {
  repository: string;
  language: string;
  family: keyof typeof families;
  producer: string;
  version: string | null;
  status: keyof typeof coverageStates;
  findings: number | null;
}
export interface SavedCoverage {
  version: 1;
  report: string;
  rows: CoverageRow[];
}
export function coverageFamily(row: CoverageRow): string {
  return families[row.family];
}

// Use the file format's duplicate check for identity. A new producer version,
// result, or position in the file does not make a different requested check.
function coverageKey({ repository, language, family, producer }: CoverageRow): string {
  return JSON.stringify([repository, language, family, producer]);
}

export function omittedChecks(previous: SavedCoverage | null, current: SavedCoverage): CoverageRow[] {
  if (!previous || previous.report !== current.report) return [];
  const listed = new Set(current.rows.map(coverageKey));
  return previous.rows.filter(row => !listed.has(coverageKey(row)));
}

function object(v: unknown): v is Record<string, unknown> {
  return !!v && typeof v === 'object' && !Array.isArray(v);
}
function label(v: unknown): v is string {
  return typeof v === 'string' && v.length > 0 && v.trim() === v && !/[\u0000-\u001f]/.test(v);
}

export function readCoverage(text: string, report: string, roots: readonly string[]): SavedCoverage {
  const parsed = safeJsonParseResult<unknown>(text);
  if (!parsed.ok) throw new Error('Choose a valid JSON file.');
  const data: unknown = parsed.value;
  if (!object(data) || data.version !== 1 || !Array.isArray(data.rows) || !data.rows.length)
    throw new Error('Choose a version 1 coverage file with at least one requested check.');
  if (!report || data.report !== report) throw new Error('This file belongs to a different report.');
  const missing = new Set(roots);
  const allowed = new Set(roots);
  const seen = new Set<string>();
  const rows = data.rows.map((row: unknown, i: number): CoverageRow => {
    const invalid = (why: string) => new Error('Row ' + (i + 1) + ' — ' + why + '.');
    if (!object(row)) throw invalid('expected a check');
    const { repository, language, family, producer, version, status, findings } = row;
    if (!label(repository) || !allowed.has(repository)) throw invalid('repository outside the recorded scope');
    if (!label(language) || !label(producer) || !label(family) || !Object.hasOwn(families, family)
        || !label(status) || !Object.hasOwn(coverageStates, status)) throw invalid('unknown check or state');
    const ran = status === 'complete' || status === 'partial';
    if (!label(version) && (version !== null || ran)) throw invalid('missing producer version');
    if (ran ? !(Number.isSafeInteger(findings) && Number(findings) >= 0) : findings !== null)
      throw invalid('provide a nonnegative count for completed or partial checks and null otherwise');
    const check = { repository, language, family: family as CoverageRow['family'], producer, version,
      status: status as CoverageRow['status'], findings: findings as number | null };
    const key = coverageKey(check);
    if (seen.has(key)) throw invalid('duplicate requested check');
    seen.add(key);
    missing.delete(repository);
    return check;
  });
  if (missing.size) {
    const noun = missing.size === 1 ? 'repository' : 'repositories';
    throw new Error(`The coverage file omits ${missing.size} recorded ${noun}.`);
  }
  return { version: 1, report, rows };
}
