// The log engine's routes (docs/contracts/api.md "Jenkins log engine"):
// outline → a stage's blocks (paged) → a block's body / a window of lines;
// search, filter and the streamed download. All reads.
import { api } from '../../../../lib/api/client';
import type {
  JenkinsLogBlockBody,
  JenkinsLogBlocks,
  JenkinsLogFilter,
  JenkinsLogLines,
  JenkinsLogOutline,
  JenkinsLogSearch,
} from '../../../../lib/api/types';

export interface LogFilterQuery {
  errors?: boolean;
  warnings?: boolean;
  stage?: number;
  kind?: string;
  contains?: string;
  case?: boolean;
}

export const qs = (o: Record<string, string | number | boolean | undefined | null>): string =>
  new URLSearchParams(
    Object.entries(o)
      .filter(([, v]) => v !== undefined && v !== null && v !== '' && v !== false)
      .map(([k, v]) => [k, String(v)]),
  ).toString();

/** One log's routes: `base` is the provider's log path, `id` the query that
 *  names the log (Jenkins: job + build number; GitHub Actions: repo + job id). */
export function logApiAt(base: string, id: Record<string, string | number>) {
  const url = (route: string, o: Record<string, string | number | boolean | undefined | null> = {}) =>
    `${base}/${route}?${qs({ ...id, ...o })}`;
  return {
    // Each outline call may continue the download for up to ≈ 2 s: the long lane.
    // `kept`: a running build held in memory answers what it has now and reads Jenkins behind.
    outline: (signal?: AbortSignal, kept = false) => api.long.get<JenkinsLogOutline>(url('outline', { kept: kept ? 1 : null }), signal),
    blocks: (stage: number, offset: number, limit: number, signal?: AbortSignal) =>
      api.get<JenkinsLogBlocks>(url('blocks', { stage, offset, limit }), signal),
    block: (block: number, force: boolean, signal?: AbortSignal) =>
      api.get<JenkinsLogBlockBody>(url('block', { block, force }), signal),
    lines: (from: number, count: number, signal?: AbortSignal) =>
      api.get<JenkinsLogLines>(url('lines', { from, count }), signal),
    search: (q: string, matchCase: boolean, offset: number, limit: number, signal?: AbortSignal) =>
      api.get<JenkinsLogSearch>(url('search', { q, case: matchCase, offset, limit }), signal),
    filter: (f: LogFilterQuery, offset: number, limit: number, signal?: AbortSignal) =>
      api.get<JenkinsLogFilter>(url('filter', { ...f, offset, limit }), signal),
    /** The streamed download (whole log, one stage, or a filter's result). */
    downloadPath: (f: LogFilterQuery = {}) => url('download', { ...f }),
  };
}

export type LogApi = ReturnType<typeof logApiAt>;

/** One Jenkins build's log routes. */
export const logApi = (controller: string, job: string, number: number): LogApi =>
  logApiAt(`/jenkins/controllers/${encodeURIComponent(controller)}/log`, { job, number });

const safe = (s: string) => s.replace(/[^A-Za-z0-9._-]+/g, '_');
/** A Jenkins build's download stem: the job's last name and the build number. */
export const buildStem = (job: string, number: number): string => `${safe(job.split('/').pop() || 'build')}-${number}`;

/** The download's file name, as the daemon names it. */
export function downloadName(stem: string, stage?: string, filtered = false): string {
  return `${safe(stem)}${stage ? `-${safe(stage)}` : ''}${filtered ? '-filtered' : ''}.log`;
}

/** What the log view shows: one log of one provider. */
export interface LogSource {
  /** Its kept view state's key (logViewState). */
  key: string;
  api: LogApi;
  /** The download's file name stem. */
  stem: string;
  /** "Open in Jenkins" / "Open in GitHub". */
  open: { label: string; url: string };
  /** The repository's remote when the provider knows it (else read from the log's git blocks). */
  remote?: string;
  /** What the log's sections are called ("stage", or "step" for a GitHub job). */
  part?: string;
  /** Exact selected build, attempt, and checkout revision provenance (OT-25.17, OT-25.18). */
  binding?: {
    readonly buildId: string;
    readonly revision: string;
    readonly attempt: number;
    readonly provider?: 'github_actions' | 'jenkins';
  };
  /** Optional cross-attempt log search callback when multiple attempts exist for the same revision (OT-25.19). */
  crossAttemptSearch?: (
    query: string,
    matchCase: boolean,
    signal: AbortSignal,
  ) => Promise<import('../../insights/logEvidence').CrossAttemptLogSearchResult>;
  /** Optional 1-based line target to reveal once this log source's outline loads (OT-25.19). */
  initialLine?: {
    readonly line: number;
    readonly stage?: number;
    readonly block?: number;
    readonly seq: number;
  } | null;
  /** Switch to an attempt and jump to a specific job and line when the user clicks a cross-attempt search hit (OT-25.19). */
  onSelectAttemptHit?: (
    attempt: number,
    lineNumber: number,
    jobId?: string | number,
    stageId?: number,
    blockId?: number,
  ) => void;
}
