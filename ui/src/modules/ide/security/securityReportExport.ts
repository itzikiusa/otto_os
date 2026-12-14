import { api, rawRequest } from '../../../lib/api/client';
import type { RouteDiscoveryReport } from '../../../lib/api/types';
import { savedReviewCounts } from './savedReviewCounts';
import { sarifExportOutcome, type ExportOutcome } from './sarifCompleteness.ts';

function triggerDownload(content: string, mime: string, filename: string): void {
  const url = URL.createObjectURL(new Blob([content], { type: mime }));
  const link = document.createElement('a');
  link.href = url;
  link.download = filename;
  link.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

export async function downloadSarifReport(base: string, scanId: string): Promise<ExportOutcome> {
  const sarif = await api.get<unknown>(`${base}/scans/${scanId}/sarif`);
  const outcome = sarifExportOutcome(sarif);
  const suffix = outcome.warning ? '-incomplete' : '';
  triggerDownload(JSON.stringify(sarif, null, 2), 'application/sarif+json', `otto-security-${scanId}${suffix}.sarif`);
  return outcome;
}

export async function downloadMarkdownReport(
  base: string,
  scanId: string,
  includeRoutes = true,
): Promise<void> {
  const query = `format=markdown&include_routes=${includeRoutes ? 'true' : 'false'}`;
  const resp = await rawRequest('int', `${base}/scans/${scanId}/report?${query}`, {
    accept: 'text/markdown',
  });
  const markdown = await resp.text();
  triggerDownload(markdown, 'text/markdown; charset=utf-8', `otto-security-${scanId}.md`);
}

// CI consumes only the aggregate. Whitelist the columns to keep future
// detail fields and reviewer free text out of the exported file.
export async function downloadReviewStatus(base: string, scanId: string): Promise<void> {
  const data = savedReviewCounts(await api.get<unknown>(`${base}/scans/${encodeURIComponent(scanId)}/review-status`));
  if (!data) throw new Error('The saved counts are inconsistent. Reload the report before exporting.');
  triggerDownload(JSON.stringify(data, null, 2), 'application/json', `otto-review-status-${scanId}.json`);
}

export async function downloadJsonReport(
  base: string,
  scanId: string,
  includeRoutes = true,
): Promise<void> {
  const query = `format=json&include_routes=${includeRoutes ? 'true' : 'false'}`;
  const report = await api.get<unknown>(`${base}/scans/${scanId}/report?${query}`);
  triggerDownload(JSON.stringify(report, null, 2), 'application/json', `otto-security-${scanId}.json`);
}

export function downloadDiscoveredOpenApi(report: RouteDiscoveryReport, projectName: string): void {
  const slug = projectName.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '') || 'project';
  triggerDownload(
    JSON.stringify(report.openapi_spec, null, 2),
    'application/json',
    `${slug}-openapi-discovered.json`,
  );
}

const exportsByFormat = {
  markdown: [downloadMarkdownReport, 'Exported Markdown report'],
  json: [downloadJsonReport, 'Exported JSON report'],
  status: [downloadReviewStatus, 'Exported review counts'],
  sarif: [downloadSarifReport, 'Exported SARIF report'],
} as const;

export async function downloadReport(format: keyof typeof exportsByFormat, base: string, id: string): Promise<ExportOutcome> {
  const [download, message] = exportsByFormat[format];
  const outcome = await download(base, id);
  return outcome ?? { message };
}

type ExportFormat = keyof typeof exportsByFormat;
type Notifications = Pick<typeof import('../../../lib/toast.svelte').toasts, 'dismiss' | 'success' | 'warn'>;

// A report's own export confirmations can cover the next dialog or draft.
// Leave unrelated errors and Undo actions alone, including on a late reply.
export function reportExports(notices: Notifications) {
  let notice: number | undefined;
  let generation = 0;
  function clear() {
    generation++;
    if (notice !== undefined) notices.dismiss(notice);
    notice = undefined;
  }
  return {
    clear,
    async download(format: ExportFormat, base: string, id: string) {
      const current = ++generation;
      const outcome = await downloadReport(format, base, id);
      if (current !== generation) return;
      clear();
      notice = outcome.warning ? notices.warn(outcome.message, outcome.warning) : notices.success(outcome.message);
    },
  };
}
