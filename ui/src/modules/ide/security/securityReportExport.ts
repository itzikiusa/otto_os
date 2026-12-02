import { api, rawRequest } from '../../../lib/api/client';
import type { RouteDiscoveryReport } from '../../../lib/api/types';

function triggerDownload(content: string, mime: string, filename: string): void {
  const url = URL.createObjectURL(new Blob([content], { type: mime }));
  const link = document.createElement('a');
  link.href = url;
  link.download = filename;
  link.click();
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}

export async function downloadSarifReport(base: string, scanId: string): Promise<void> {
  const sarif = await api.get<unknown>(`${base}/scans/${scanId}/sarif`);
  triggerDownload(JSON.stringify(sarif, null, 2), 'application/sarif+json', `otto-security-${scanId}.sarif`);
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
