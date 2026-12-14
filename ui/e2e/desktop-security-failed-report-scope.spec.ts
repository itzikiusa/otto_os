import { expect, test, type Page } from '@playwright/test';
import type { ProjectScans, SecurityFinding, SecurityScanDetail, SecurityScanSummary } from '../src/lib/api/types';

// SEC3-216 (gap G2): a FAILED or CANCELED saved report must not read like a clean
// scan ("Scanned all 2 repos" + Critical/High/Medium/Low = 0). Saved records only:
// every /api/v1 request is fulfilled in the browser from synthetic fixtures, so
// nothing is scanned and no security write reaches a daemon (writes are aborted
// and recorded). Completed reports, clean or with one failed root, are unchanged.
test.use({ serviceWorkers: 'block', viewport: { width: 1280, height: 800 } });

const workspaceId = '01ARZ3NDEKTSV4RRFFQ69G5F16';
const projectId = 'sec3216-failed-scope';
const api = '/synthetic/sec3216/api';
const lib = '/synthetic/sec3216/lib';
const ver = { version: '0.60.0', updated_at: '2026-12-14T08:00:00Z', checked_at: '2026-12-14T09:00:00Z' };
const run = { name: 'trivy', version: ver, metrics: { wall_ms: 400, peak_cpu_percent: 9, peak_rss_bytes: 1 << 24 }, mode: 'full' as const };

function summary(id: string, status: SecurityScanSummary['status'], at: string, extra: Partial<SecurityScanSummary> = {}): SecurityScanSummary {
  return {
    id, status, created_at: at, started_at: at, finished_at: at, engine: ver,
    metrics: status === 'completed' ? run.metrics : null, error: null, count: 0,
    engines: status === 'completed' ? [run] : [], trigger: 'manual', skipped: [], scanned_roots: [api, lib], truncated: false, ...extra,
  };
}
const high = (fp: string, root: string): SecurityFinding => ({
  fingerprint: fp, engine: 'trivy', check: 'vulnerability', severity: 'high', relevance: 'applicable', root,
  path: 'go.mod', line: 3, rule: 'CVE-2099-0216', title: 'SEC3216 synthetic api finding', description: 'Synthetic saved finding.', fix: 'Upgrade.',
  package_name: 'pkg-sec3216', installed_version: '1.0.0', fixed_version: '2.0.0',
});

// Newest first: the failed report is what the page opens on.
const reports: SecurityScanSummary[] = [
  summary('sec3216-failed', 'failed', '2026-12-14T12:00:00Z', { error: 'SEC3216 synthetic failure: scanner exited before writing a report' }),
  summary('sec3216-cancelled', 'cancelled', '2026-12-14T11:00:00Z'),
  summary('sec3216-partial', 'completed', '2026-12-14T10:00:00Z', {
    count: 1, skipped: [{ engine: 'trivy', reason: 'lib: SEC3216 synthetic root failure, trivy exited with status 1', failed: true }],
  }),
  summary('sec3216-clean', 'completed', '2026-12-14T09:00:00Z'),
];
const findings: Record<string, SecurityFinding[]> = { 'sec3216-partial': [high('sec3216-a1', api)] };
const detailOf = (s: SecurityScanSummary): SecurityScanDetail => ({
  scan: s, findings: findings[s.id] ?? [], truncated: false,
  annotations: { existing: [], baseline: [], suppressions: {}, false_positives: [], in_progress: {}, outcomes: {} },
});

async function boot(page: Page, writes: string[]): Promise<void> {
  const context = page.context();
  await context.addInitScript(({ workspaceId, projectId }) => {
    Object.assign(localStorage, {
      otto_workspace: workspaceId, otto_bar_pref: 'hidden', otto_firstrun_dismissed: '1', otto_rail_expanded: '0',
      otto_git_auto_fetch: JSON.stringify({ enabled: false }), 'otto.ide.agentOpen': '0', 'otto.ide.activeProjectId.v1': projectId,
    });
  }, { workspaceId, projectId });
  await context.routeWebSocket('**/ws/events*', () => {});
  await context.route('**/api/v1/**', async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const apiPath = url.pathname.slice('/api/v1'.length);
    const send = (json: unknown, status = 200) => route.fulfill({ json, status });
    const prefix = '/ide/projects/' + projectId + '/security';
    if (apiPath.startsWith(prefix)) {
      const suffix = apiPath.slice(prefix.length);
      if (req.method() !== 'GET') { writes.push(req.method() + ' ' + apiPath); return route.abort(); }
      if (!suffix) {
        const overview: ProjectScans = {
          settings: { checks: ['vulnerability'], excludes: [], include_tests: true, excluded_roots: [], root_excludes: {}, parallelism: 1, memory_mib: 512, timeout_secs: 60 },
          schedule: null, engine: ver, opengrep: null, nuclei: null, roots: [api, lib], scans: reports, baseline: null,
        };
        return send(overview);
      }
      if (suffix === '/dast') return send({ confirmed: null, candidates: [], active_schedule: { grant: null, offer: null, blocked: null } });
      if (suffix === '/edge') return send({ providers: [], supported: [] });
      if (suffix.startsWith('/scans/')) {
        const s = reports.find((r) => r.id === suffix.slice('/scans/'.length));
        return s ? send(detailOf(s)) : send({ code: 'not_found', message: 'No such report' }, 404);
      }
      return send([]);
    }
    // IDE shell writes (fs watch, build-tools model) are answered locally below; any security write is recorded.
    if (apiPath.includes('/security') && req.method() !== 'GET') writes.push(req.method() + ' ' + apiPath);
    if (apiPath === '/workspaces') {
      return send([{ id: workspaceId, name: 'SEC3216 Workspace', root_path: api, settings: {}, archived: false, my_role: 'admin' }]);
    }
    if (apiPath === '/ide/projects') {
      return send({ projects: [{ id: projectId, name: 'SEC3216 Scope', primary_root: api, folders: [api, lib], pinned: true }] });
    }
    if (apiPath === '/ide/fs/tree') {
      const root = url.searchParams.get('root') || api;
      return send({ root, path: root, entries: [] });
    }
    if (apiPath === '/ide/fs/watch') return send({ watched: [] });
    if (apiPath.endsWith('/thread-flows')) return send({ runs: [] });
    if (apiPath.endsWith('/repos/detect') || apiPath.endsWith('/repos/resolve')) return send({ message: 'No repository' }, 404);
    if (/^\/(ide|repos|git|workspaces|fs|mcp|runtime-sessions|sessions)(\/|$)/.test(apiPath) || req.method() !== 'GET') return send([]);
    return route.fallback();
  });
  // Cold dev server: Vite may answer the first load with "504 Outdated Optimize Dep".
  for (let attempt = 1; ; attempt++) {
    await page.goto('/#/ide');
    const ok = await page.getByTestId('ide-target-switcher').waitFor({ timeout: 20_000 }).then(() => true, () => false);
    if (ok) break;
    if (attempt === 3) throw new Error('the app shell never rendered (dev-server boot)');
  }
  const switcher = page.getByTestId('ide-target-switcher');
  if (!(await switcher.textContent())?.includes('SEC3216 Scope')) {
    await switcher.click();
    await page.getByTestId('ide-named-project-option').filter({ hasText: 'SEC3216 Scope' }).first().click();
  }
  await expect(switcher).toContainText('SEC3216 Scope');
  await page.getByRole('button', { name: 'Security', exact: true }).click();
  await expect(page.getByTestId('ide-security-page')).toBeVisible({ timeout: 20_000 });
}

test('SEC3-216 failed and canceled saved reports show an incomplete scope and unestablished counts; completed reports are unchanged', async ({ page }, testInfo) => {
  const errors: string[] = [];
  const writes: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  await boot(page, writes);
  const shot = (name: string) => page.screenshot({ path: testInfo.outputPath(name + '.png') });

  const panel = page.getByTestId('ide-security-page');
  const picker = panel.getByRole('combobox', { name: 'Report', exact: true });
  const card = panel.getByTestId('security-scan-summary');
  const scope = card.locator('.sec-scope-summary');
  const severityRow = card.getByRole('group', { name: 'Filter by severity' });
  const unestablished = card.getByTestId('security-counts-unestablished');

  // 1. Failed: no "Scanned all", no zero severity row, explicit incomplete scope.
  await expect(picker).toHaveValue('sec3216-failed', { timeout: 20_000 });
  await expect(scope).toContainText('Failed scan · 0 of 2 repos finished');
  await expect(scope).toContainText('No saved results: api, lib');
  await expect(card).not.toContainText('Scanned');
  await expect(severityRow).toHaveCount(0);
  await expect(unestablished).toHaveText('Severity counts not established: the scan failed before the report was complete.');
  await expect(panel.getByText('Scan failed', { exact: true })).toBeVisible();
  await expect(panel).toContainText('SEC3216 synthetic failure: scanner exited before writing a report');
  await scope.click();
  await expect(card.locator('.sec-repo-chips button')).toHaveText(['api (no saved results)', 'lib (no saved results)']);
  const versions = card.getByRole('region', { name: 'Saved versions' });
  await expect(versions).toContainText('Legacy scanner · 0.60.0');
  await expect(versions).toContainText('Rule package and advisory revisions unavailable.');
  await shot('failed');

  // 2. Canceled: same treatment, US spelling.
  await picker.selectOption('sec3216-cancelled');
  await expect(scope).toContainText('Canceled scan · 0 of 2 repos finished');
  await expect(card).not.toContainText('Scanned');
  await expect(severityRow).toHaveCount(0);
  await expect(unestablished).toHaveText('Severity counts not established: the scan was canceled before the report was complete.');
  await expect(panel).toContainText('Scan canceled');
  if (!await versions.isVisible()) await scope.click();
  await expect(versions).toContainText('Legacy scanner · 0.60.0');
  await shot('cancelled');

  // 3. Completed with one failed root: unchanged headline and real counts, plus partial coverage and the failure note.
  await picker.selectOption('sec3216-partial');
  await expect(scope).toContainText('Scanned all 2 repos');
  await expect(scope).toContainText('Partial coverage');
  await expect(unestablished).toHaveCount(0);
  await expect(severityRow.locator('.high strong')).toHaveText('1');
  await expect(panel.locator('.sec-error')).toContainText('lib: SEC3216 synthetic root failure');
  await expect(panel).toContainText('SEC3216 synthetic api finding');
  await shot('completed-one-failed-root');

  // 4. Clean completed: unchanged, zeros are a real result.
  await picker.selectOption('sec3216-clean');
  await expect(scope).toContainText('Scanned all 2 repos');
  await expect(scope).not.toContainText('Partial coverage');
  await expect(unestablished).toHaveCount(0);
  await expect(severityRow.locator('.critical strong')).toHaveText('0');
  await expect(severityRow.locator('.high strong')).toHaveText('0');
  await shot('clean-completed');

  expect(writes).toEqual([]);
  expect(errors, errors.join('\n')).toEqual([]);
});
