// Extended Jenkins console API wrappers using additive query parameters on
// existing `/jenkins/controllers/{id}/*` routes so both the daemon and mocked
// E2E stand-ins answer without 404s.
import { jenkinsApi } from '../../../lib/api/jenkins';
import { api } from '../../../lib/api/client';
import { getKept } from '../../../lib/api/keptRead';
import type {
  JenkinsBuildDetail,
  JenkinsBuildViewExt,
  JenkinsJobExt,
  JenkinsJobPage,
  JenkinsJobViewExt,
  JenkinsQueueState,
  JenkinsStatusExt,
  JenkinsTestSummaryExt,
  JenkinsBuildView,
  JenkinsBuildExtrasResp,
  JenkinsRebuildResp,
} from '../../../lib/api/types';

const ctl = (id: string) => `/jenkins/controllers/${encodeURIComponent(id)}`;
const q = (o: Record<string, string | number | boolean | undefined>) =>
  new URLSearchParams(
    Object.entries(o)
      .filter(([, v]) => v !== undefined)
      .map(([k, v]) => [k, String(v)]),
  ).toString();

export const jenkinsExtApi = {
  /** `onFresh`: the daemon answered its saved copy; this is Jenkins' answer. */
  async jobsPage(
    id: string,
    opts: {
      folder?: string;
      depth?: number;
      offset?: number;
      limit?: number;
      signal?: AbortSignal;
      onFresh?: (fresh: Promise<JenkinsJobPage>) => void;
    } = {},
  ): Promise<JenkinsJobPage> {
    const path = `${ctl(id)}/jobs?${q({
      folder: opts.folder,
      depth: opts.depth,
      offset: opts.offset,
      limit: opts.limit,
      paged: true,
    })}`;
    const page = (res: JenkinsJobExt[] | JenkinsJobPage): JenkinsJobPage =>
      Array.isArray(res) ? { jobs: res, has_more: false } : { jobs: res.jobs ?? [], has_more: !!res.has_more, next_offset: res.next_offset };
    const onFresh = opts.onFresh;
    const res = onFresh
      ? await getKept<JenkinsJobExt[] | JenkinsJobPage>(path, (fresh) => onFresh(fresh.then(page)), opts.signal)
      : await api.get<JenkinsJobExt[] | JenkinsJobPage>(path, opts.signal);
    return page(res);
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

  /** `onFresh`: the daemon answered its saved copy; this is Jenkins' answer. */
  job: (id: string, job: string, onFresh?: (fresh: Promise<JenkinsJobViewExt>) => void, signal?: AbortSignal) =>
    onFresh
      ? getKept<JenkinsJobViewExt>(`${ctl(id)}/job?${q({ job })}`, onFresh, signal)
      : api.get<JenkinsJobViewExt>(`${ctl(id)}/job?${q({ job })}`, signal),

  jobCanBuildProbe: (id: string, job: string, signal?: AbortSignal) =>
    api.get<JenkinsJobViewExt>(`${ctl(id)}/job?${q({ job, probe_only: true })}`, signal),

  jobBuildCauses: (id: string, job: string, limit = 15, signal?: AbortSignal) =>
    api.bg.get<JenkinsJobViewExt>(
      `${ctl(id)}/job?${q({ job, include_causes: true, causes_limit: limit })}`,
      signal,
    ),

  /** `onFresh`: the daemon answered its saved copy (an unfinished build); this is Jenkins' answer. */
  buildHeader: (id: string, job: string, number: number, signal?: AbortSignal, onFresh?: (fresh: Promise<JenkinsBuildViewExt>) => void) => {
    const path = `${ctl(id)}/build?${q({ job, number, mode: 'header', tests: 'counts' })}`;
    return onFresh ? getKept<JenkinsBuildViewExt>(path, onFresh, signal) : api.get<JenkinsBuildViewExt>(path, signal);
  },

  /** Verify a selected revision against this build before opening Git. */
  verifyBuild: jenkinsApi.verifyBuild,

  /** The live poll: always Jenkins' answer (`fresh`), never a saved copy. */
  buildLive: (id: string, job: string, number: number, signal?: AbortSignal) =>
    api.bg.get<JenkinsBuildViewExt>(`${ctl(id)}/build?${q({ job, number, mode: 'live', fresh: 1 })}`, signal),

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

  rebuild: (id: string, job: string, number: number, confirm_name: string) =>
    api.post<JenkinsRebuildResp | null>(`${ctl(id)}/rebuild`, { job, number, confirm_name }),

  replayFollow: (id: string, job: string, number: number, next: number, signal?: AbortSignal) =>
    api.bg.get<{ queue_id?: number; number?: number }>(
      `${ctl(id)}/replay/follow?${q({ job, number, next })}`,
      signal,
    ),

  /** Detect a renamed Jenkins job when a saved build link stops resolving (OT-25.24). */
  resolveRenamedJob: (
    id: string,
    job: string,
    opts: { remote?: string; revision?: string; build?: number; signal?: AbortSignal } = {},
  ) =>
    api.get<{
      original_job: string;
      expected_revision?: string;
      expected_remote?: string;
      saved_build_number?: number;
      best_match?: {
        full_name: string;
        score: number;
        confidence: 'high' | 'medium' | 'low';
        reasons: string[];
        last_build_number?: number;
        matched_build_number?: number;
        matched_revision?: string;
      } | null;
      candidates: {
        full_name: string;
        score: number;
        confidence: 'high' | 'medium' | 'low';
        reasons: string[];
        last_build_number?: number;
        matched_build_number?: number;
        matched_revision?: string;
      }[];
    }>(
      `${ctl(id)}/resolve-renamed-job?${q({
        job,
        remote: opts.remote,
        revision: opts.revision,
        build: opts.build,
      })}`,
      opts.signal,
    ),

  /** Server-side Jenkins build analysis + pipeline diff + test baseline (OT-25.02, OT-25.11, OT-25.21). */
  buildAnalysis: (
    id: string,
    job: string,
    number: number,
    includeInsights = true,
    signal?: AbortSignal,
  ) =>
    api.get<{
      job: string;
      number: number;
      pipeline_diff?: {
        last_green_number: number;
        last_green_revision: string;
        current_revision: string;
        file_path: string;
        changed: boolean;
        added_lines: number;
        removed_lines: number;
        highlights: {
          line: number;
          kind: 'added' | 'removed';
          category: 'runner' | 'matrix' | 'condition' | 'env' | 'step' | 'config';
          text: string;
        }[];
      } | null;
      test_baseline?: {
        number: number;
        revision: string;
        duration_ms: number;
        passed: number;
        failed: number;
        skipped: number;
      } | null;
      flaky_samples?: {
        case_name: string;
        runner_image: string;
        image_available: boolean;
        passed: boolean;
        revision: string;
        attempt: number;
      }[];
    }>(
      `${ctl(id)}/analysis?${q({
        job,
        number,
        include_insights: includeInsights ? true : undefined,
      })}`,
      signal,
    ),
};
