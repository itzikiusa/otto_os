import { api, rawRequest } from '../../../lib/api/client';
import { plural } from '../../../lib/plural';
import { downloadBlob } from '../../../lib/downloadBlob';
import type { RouteDiscoveryReport } from '../../../lib/api/types';
import { savedReviewCounts } from './savedReviewCounts';
import { sarifExportOutcome, type ExportOutcome } from './sarifCompleteness.ts';
import {
  serializeSanitizedExport,
  type SanitizedExportPreview,
} from './reportQualityGovernance.ts';

function triggerDownload(content: string, mime: string, filename: string): Promise<boolean> {
  return downloadBlob(new Blob([content], { type: mime }), filename);
}

/**
 * Download the EXACT sanitized JSON payload previewed in Report Quality so the
 * exported file never diverges from the previewed redactions (OT-18.20).
 */
export async function downloadSanitizedJsonReport(
  preview: SanitizedExportPreview,
): Promise<ExportOutcome | null> {
  const serialized = serializeSanitizedExport(preview);
  const saved = await triggerDownload(
    serialized,
    'application/json',
    `otto-security-${preview.report_id}-sanitized.json`,
  );
  return saved
    ? {
        message: `Exported sanitized JSON report (${plural(preview.total_removed, 'field')} removed)`,
      }
    : null;
}

export async function downloadSarifReport(base: string, scanId: string): Promise<ExportOutcome | null> {
  const sarif = await api.get<unknown>(`${base}/scans/${scanId}/sarif`);
  const outcome = sarifExportOutcome(sarif);
  const suffix = outcome.warning ? '-incomplete' : '';
  const saved = await triggerDownload(JSON.stringify(sarif, null, 2), 'application/sarif+json', `otto-security-${scanId}${suffix}.sarif`);
  return saved ? outcome : null;
}

export async function downloadMarkdownReport(
  base: string,
  scanId: string,
  includeRoutes = true,
): Promise<ExportOutcome | null> {
  const query = `format=markdown&include_routes=${includeRoutes ? 'true' : 'false'}`;
  const resp = await rawRequest('int', `${base}/scans/${scanId}/report?${query}`, {
    accept: 'text/markdown',
  });
  const markdown = await resp.text();
  const saved = await triggerDownload(markdown, 'text/markdown; charset=utf-8', `otto-security-${scanId}.md`);
  return saved ? { message: 'Exported Markdown report' } : null;
}

// CI consumes only the aggregate. Whitelist the columns to keep future
// detail fields and reviewer free text out of the exported file.
export async function downloadReviewStatus(base: string, scanId: string): Promise<ExportOutcome | null> {
  const data = savedReviewCounts(await api.get<unknown>(`${base}/scans/${encodeURIComponent(scanId)}/review-status`));
  if (!data) throw new Error('The saved counts are inconsistent. Reload the report before exporting.');
  const saved = await triggerDownload(JSON.stringify(data, null, 2), 'application/json', `otto-review-status-${scanId}.json`);
  return saved ? { message: 'Exported review counts' } : null;
}

export async function downloadJsonReport(
  base: string,
  scanId: string,
  includeRoutes = true,
): Promise<ExportOutcome | null> {
  const query = `format=json&include_routes=${includeRoutes ? 'true' : 'false'}`;
  const report = await api.get<unknown>(`${base}/scans/${scanId}/report?${query}`);
  const saved = await triggerDownload(JSON.stringify(report, null, 2), 'application/json', `otto-security-${scanId}.json`);
  return saved ? { message: 'Exported JSON report' } : null;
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
  markdown: downloadMarkdownReport,
  json: downloadJsonReport,
  status: downloadReviewStatus,
  sarif: downloadSarifReport,
} as const;

export async function downloadReport(format: keyof typeof exportsByFormat, base: string, id: string): Promise<ExportOutcome | null> {
  return exportsByFormat[format](base, id);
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
      if (current !== generation || !outcome) return;
      clear();
      notice = outcome.warning ? notices.warn(outcome.message, outcome.warning) : notices.success(outcome.message);
    },
  };
}
