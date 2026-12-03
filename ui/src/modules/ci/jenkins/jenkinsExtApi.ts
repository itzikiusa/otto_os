// Extended Jenkins console API wrappers using additive query parameters on
// existing `/jenkins/controllers/{id}/*` routes so both the daemon and mocked
// E2E stand-ins answer without 404s.
import { api } from '../../../lib/api/client';
import type {
  JenkinsBuildDetail,
  JenkinsBuildView,
  JenkinsJob,
  JenkinsJobView,
  JenkinsLog,
  JenkinsQueueState,
  JenkinsStageLog,
  JenkinsStatus,
  JenkinsTestSummary,
} from '../../../lib/api/types';

export interface JenkinsJobExt extends JenkinsJob {
  children?: JenkinsJobExt[];
  children_has_more?: boolean;
  children_next_offset?: number;
}

export interface JenkinsJobPage {
  jobs: JenkinsJobExt[];
  has_more: boolean;
  next_offset?: number;
}

export interface JenkinsStatusExt extends JenkinsStatus {
  summary_only?: boolean;
  queue_count?: number;
  agents_online?: number;
  agents_total?: number;
  queue_has_more?: boolean;
  agents_has_more?: boolean;
}

export interface JenkinsBuildCauseInfo {
  short_description: string;
  class?: string;
  original_number?: number;
}

export interface JenkinsBuildCauses {
  number: number;
  building: boolean;
  causes: JenkinsBuildCauseInfo[];
}

export interface JenkinsJobViewExt extends JenkinsJobView {
  can_build_error?: string;
  build_causes?: JenkinsBuildCauses[];
}

export interface JenkinsTestSummaryExt extends JenkinsTestSummary {
  failures_loaded?: boolean;
  next_suite_offset?: number;
  truncated?: boolean;
}

export interface JenkinsBuildDetailExt extends JenkinsBuildDetail {
  extras_loaded?: boolean;
}

export interface JenkinsBuildViewExt extends Omit<JenkinsBuildView, 'detail' | 'tests'> {
  detail: JenkinsBuildDetailExt;
  tests?: JenkinsTestSummaryExt | null;
}

export interface JenkinsLogExt extends JenkinsLog {
  omitted_bytes?: number;
}

export interface JenkinsStageLogExt extends JenkinsStageLog {
  next_offset?: number;
  truncated?: boolean;
  incremental?: boolean;
  omitted_bytes?: number;
}

export interface JenkinsBuildExtrasResp {
  changes: JenkinsBuildDetail['changes'];
  artifacts: JenkinsBuildDetail['artifacts'];
}

const ctl = (id: string) => `/jenkins/controllers/${encodeURIComponent(id)}`;
const q = (o: Record<string, string | number | boolean | undefined>) =>
  new URLSearchParams(
    Object.entries(o)
      .filter(([, v]) => v !== undefined)
      .map(([k, v]) => [k, String(v)]),
  ).toString();

export const jenkinsExtApi = {
  async jobsPage(
    id: string,
    opts: { folder?: string; depth?: number; offset?: number; limit?: number; signal?: AbortSignal } = {},
  ): Promise<JenkinsJobPage> {
    const res = await api.get<JenkinsJobExt[] | JenkinsJobPage>(
      `${ctl(id)}/jobs?${q({
        folder: opts.folder,
        depth: opts.depth,
        offset: opts.offset,
        limit: opts.limit,
        paged: true,
      })}`,
      opts.signal,
    );
    if (Array.isArray(res)) {
      return { jobs: res, has_more: false };
    }
    return {
      jobs: res.jobs ?? [],
      has_more: !!res.has_more,
      next_offset: res.next_offset,
    };
  },

  statusSummary: (id: string, signal?: AbortSignal) =>
    api.bg.get<JenkinsStatusExt>(`${ctl(id)}/status?${q({ summary: true })}`, signal),

  statusDetails: (
    id: string,
    opts: {
      queue_offset?: number;
      queue_limit?: number;
      agent_offset?: number;
      agent_limit?: number;
      signal?: AbortSignal;
    } = {},
  ) =>
    api.get<JenkinsStatusExt>(
      `${ctl(id)}/status?${q({
        queue_offset: opts.queue_offset,
        queue_limit: opts.queue_limit,
        agent_offset: opts.agent_offset,
        agent_limit: opts.agent_limit,
      })}`,
      opts.signal,
    ),

  queueItem: (id: string, item: number, signal?: AbortSignal) =>
    api.bg.get<JenkinsQueueState>(`${ctl(id)}/queue/${item}`, signal),

  job: (id: string, job: string, signal?: AbortSignal) =>
    api.get<JenkinsJobViewExt>(`${ctl(id)}/job?${q({ job })}`, signal),

  jobCanBuildProbe: (id: string, job: string, signal?: AbortSignal) =>
    api.get<JenkinsJobViewExt>(`${ctl(id)}/job?${q({ job, probe_only: true })}`, signal),

  jobBuildCauses: (id: string, job: string, limit = 15, signal?: AbortSignal) =>
    api.bg.get<JenkinsJobViewExt>(
      `${ctl(id)}/job?${q({ job, include_causes: true, causes_limit: limit })}`,
      signal,
    ),

  buildHeader: (id: string, job: string, number: number, signal?: AbortSignal) =>
    api.get<JenkinsBuildViewExt>(
      `${ctl(id)}/build?${q({ job, number, mode: 'header', tests: 'counts' })}`,
      signal,
    ),

  buildLive: (id: string, job: string, number: number, signal?: AbortSignal) =>
    api.bg.get<JenkinsBuildViewExt>(`${ctl(id)}/build?${q({ job, number, mode: 'live' })}`, signal),

  buildStages: (id: string, job: string, number: number, signal?: AbortSignal) =>
    api.get<{ stages: JenkinsBuildView['stages']; stages_error?: string }>(
      `${ctl(id)}/build?${q({ job, number, mode: 'stages' })}`,
      signal,
    ),

  buildTests: (id: string, job: string, number: number, suiteOffset = 0, signal?: AbortSignal) =>
    api.get<{ tests?: JenkinsTestSummaryExt | null; tests_error?: string }>(
      `${ctl(id)}/build?${q({ job, number, mode: 'tests', suite_offset: suiteOffset })}`,
      signal,
    ),

  async buildExtras(
    id: string,
    job: string,
    number: number,
    signal?: AbortSignal,
  ): Promise<JenkinsBuildExtrasResp> {
    const res = await api.get<{
      changes?: JenkinsBuildDetail['changes'];
      artifacts?: JenkinsBuildDetail['artifacts'];
      detail?: JenkinsBuildDetail;
    }>(`${ctl(id)}/build?${q({ job, number, mode: 'extras' })}`, signal);
    return {
      changes: res.changes ?? res.detail?.changes ?? [],
      artifacts: res.artifacts ?? res.detail?.artifacts ?? [],
    };
  },

  log: (id: string, job: string, number: number, start: number, signal?: AbortSignal) =>
    api.get<JenkinsLogExt>(`${ctl(id)}/log?${q({ job, number, start })}`, signal),

  stageLog: (
    id: string,
    job: string,
    number: number,
    node: string,
    start?: number,
    signal?: AbortSignal,
  ) =>
    api.get<JenkinsStageLogExt>(
      `${ctl(id)}/stage-log?${q({ job, number, node, start: start && start > 0 ? start : undefined })}`,
      signal,
    ),

  rebuild: (id: string, job: string, number: number, confirm_name: string) =>
    api.post<{ queue_id?: number } | null>(`${ctl(id)}/rebuild`, { job, number, confirm_name }),

  replayFollow: (id: string, job: string, number: number, next: number, signal?: AbortSignal) =>
    api.bg.get<{ queue_id?: number; number?: number }>(
      `${ctl(id)}/replay/follow?${q({ job, number, next })}`,
      signal,
    ),
};
