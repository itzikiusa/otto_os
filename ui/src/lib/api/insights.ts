// Insights API helpers: read/write the scheduled-report opt-in config, list the
// generated reports, kick off an ad-hoc run, and resolve a report's HTML for
// in-app viewing. Reports are catch-up: a scheduled run that was missed while
// the app was closed is generated the next time the app is open.

import { api, authedBlobUrl } from './client';
import type {
  InsightReport,
  InsightsConfig,
  RunInsightsReq,
  RunInsightsResp,
  InsightReportStatus,
  ActiveInsightsRun,
} from './types';

export const insightsApi = {
  /** Current opt-in toggles (daily / weekly / monthly). All off by default. */
  getConfig: (signal?: AbortSignal) => api.get<InsightsConfig>('/insights/config', signal),
  putConfig: ({ daily, weekly, monthly, provider, model }: InsightsConfig) =>
    api.put<InsightsConfig>('/insights/config', { daily, weekly, monthly, provider, model }),

  /** All generated reports, newest first. */
  listReports: (offset = 0, summaries = false) => api.get<InsightReport[]>(offset === 0 && !summaries ? '/insights/reports' : `/insights/reports?offset=${offset}&limit=200&summaries=${summaries}`),
  latestReports: () => api.get<InsightReport[]>('/insights/reports?latest=true&summaries=true'),
  reportStatus: (key: string, summary = false) => api.get<InsightReportStatus>(`/insights/report-status?key=${encodeURIComponent(key)}&summary=${summary}`),

  /** Start an ad-hoc run for a period; the report appears in the list shortly. */
  run: (body: RunInsightsReq) =>
    api.post<RunInsightsResp>('/insights/run', body),

  /** Runs still generating (the page restores its banner from these). */
  activeRuns: () => api.get<ActiveInsightsRun[]>('/insights/runs/active'),

  /** Stop a run: kills its session (root only). */
  cancelRun: (runId: string) => api.post<void>(`/insights/runs/${encodeURIComponent(runId)}/cancel`, {}),

  /**
   * Resolve a report's `html_path` to a revocable object URL the webview can
   * load into an <iframe> (the daemon serves the file with the auth token).
   * The caller MUST URL.revokeObjectURL() it when done (e.g. on unmount).
   */
  reportUrl: (htmlPath: string): Promise<string> =>
    authedBlobUrl(`/insights/report?path=${encodeURIComponent(htmlPath)}`),

  /**
   * Read any artifact under the insights dir as text — the report HTML, its
   * sibling `summary-*.md` / `metrics-*.json`, or `index.json`. Same
   * path-gated endpoint as `reportUrl` (the daemon refuses anything outside
   * the insights directory); the blob URL is revoked before returning.
   */
  readText: async (path: string): Promise<string> => {
    const url = await authedBlobUrl(`/insights/report?path=${encodeURIComponent(path)}`);
    try {
      return await (await fetch(url)).text();
    } finally {
      URL.revokeObjectURL(url);
    }
  },
};
