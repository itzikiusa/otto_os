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

const base = (id: string) => `/jenkins/controllers/${encodeURIComponent(id)}/log`;
export const qs = (o: Record<string, string | number | boolean | undefined | null>): string =>
  new URLSearchParams(
    Object.entries(o)
      .filter(([, v]) => v !== undefined && v !== null && v !== '' && v !== false)
      .map(([k, v]) => [k, String(v)]),
  ).toString();

/** One build's log routes. */
export function logApi(controller: string, job: string, number: number) {
  const url = (route: string, o: Record<string, string | number | boolean | undefined | null> = {}) =>
    `${base(controller)}/${route}?${qs({ job, number, ...o })}`;
  return {
    // Each outline call may continue the download for up to ≈ 2 s: the long lane.
    outline: (signal?: AbortSignal) => api.long.get<JenkinsLogOutline>(url('outline'), signal),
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

export type LogApi = ReturnType<typeof logApi>;

/** The download's file name, as the daemon names it. */
export function downloadName(job: string, number: number, stage?: string, filtered = false): string {
  const last = job.split('/').pop() || 'build';
  const safe = (s: string) => s.replace(/[^A-Za-z0-9._-]+/g, '_');
  return `${safe(last)}-${number}${stage ? `-${safe(stage)}` : ''}${filtered ? '-filtered' : ''}.log`;
}
