import { expect, test } from '@playwright/test';
import type { ProjectScans, SecurityFinding, SecurityScanDetail, SecurityScanSummary } from '../src/lib/api/types';
import { expectNoHorizontalOverflow } from './helpers';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block', viewport: { width: 1280, height: 800 } });

// Pre-existing synthetic saved records only. Every API request is fulfilled
// in-page; zero scans, jobs, projects, or server writes reach the daemon.
const RESTARTED = 'Otto restarted before the scan finished. Start a new scan to retry.';

test('SEC17 relaunch: saved report history preserves completed, cancelled, and failed entries across root switches, browser reload, and offline history Retry with zero writes', async ({ page }) => {
  await taskTheme(page);

  const workspaceId = '01ARZ3NDEKTSV4RRFFQ69G5F17';
  const orchardId = 'sec17-relaunch-orchard';
  const annexId = 'sec17-relaunch-annex';
  const alphaRoot = '/synthetic/orchard/alpha-service';
  const betaRoot = '/synthetic/orchard/beta-service';
  const annexRoot = '/synthetic/annex/gamma-service';

  const engineVer = {
    version: '0.60.0',
    updated_at: '2026-12-01T08:00:00Z',
    checked_at: '2026-12-01T09:00:00Z',
  };
  const trivyRun = {
    name: 'trivy',
    version: engineVer,
    metrics: { wall_ms: 420, peak_cpu_percent: 11, peak_rss_bytes: 32 * 1024 * 1024 },
    mode: 'full' as const,
  };

  const makeFinding = (
    fp: string,
    title: string,
    root: string,
    rule: string,
  ): SecurityFinding => ({
    fingerprint: fp,
    engine: 'trivy',
    check: 'vulnerability',
    severity: 'high',
    relevance: 'applicable',
    root,
    path: 'go.mod',
    line: 3,
    rule,
    title,
    description: 'Synthetic pre-existing saved finding.',
    fix: 'Upgrade synthetic-pkg to 2.0.0.',
    package_name: 'synthetic-pkg',
    installed_version: '1.0.0',
    fixed_version: '2.0.0',
  });

  const makeSummary = (
    id: string,
    status: SecurityScanSummary['status'],
    at: string,
    roots: string[],
    extra: Partial<SecurityScanSummary> = {},
  ): SecurityScanSummary => ({
    id,
    status,
    trigger: 'manual',
    created_at: at,
    started_at: at,
    finished_at: at,
    count: 0,
    truncated: false,
    engine: engineVer,
    metrics: status === 'completed' ? trivyRun.metrics : null,
    error: null,
    skipped: [],
    scanned_roots: roots,
    engines: status === 'completed' ? [trivyRun] : [],
    ...extra,
  });

  const makeDetail = (scan: SecurityScanSummary, findings: SecurityFinding[]): SecurityScanDetail => ({
    scan,
    findings,
    truncated: false,
    annotations: {
      suppressions: {},
      false_positives: [],
      in_progress: {},
      outcomes: {},
      existing: [],
      baseline: [],
    },
  });

  // Orchard saved history: completed latest beside cancelled, failed, and an earlier completed record.
  const completedMain = makeSummary('completed-main', 'completed', '2026-12-01T12:00:00Z', [alphaRoot, betaRoot], { count: 2 });
  const cancelledPrev = makeSummary('cancelled-prev', 'cancelled', '2026-12-01T11:00:00Z', [alphaRoot, betaRoot]);
  const failedPrev = makeSummary('failed-prev', 'failed', '2026-12-01T10:00:00Z', [alphaRoot, betaRoot], { error: RESTARTED });
  const completedEarlier = makeSummary('completed-earlier', 'completed', '2026-12-01T09:00:00Z', [alphaRoot, betaRoot], { count: 1 });

  const orchardScans = [completedMain, cancelledPrev, failedPrev, completedEarlier];
  const orchardDetails: Record<string, SecurityScanDetail> = {
    'completed-main': makeDetail(completedMain, [
      makeFinding('orchard-alpha-1', 'Alpha completed finding', alphaRoot, 'CVE-2099-1701'),
      makeFinding('orchard-beta-1', 'Beta completed finding', betaRoot, 'CVE-2099-1702'),
    ]),
    'cancelled-prev': makeDetail(cancelledPrev, []),
    'failed-prev': makeDetail(failedPrev, []),
    'completed-earlier': makeDetail(completedEarlier, [
      makeFinding('orchard-earlier-1', 'Earlier alpha finding', alphaRoot, 'CVE-2099-1703'),
    ]),
  };

  // Second named project (Annex) to verify switching project roots does not mix or lose Orchard history.
  const annexCompleted = makeSummary('annex-done-1', 'completed', '2026-12-01T11:30:00Z', [annexRoot], { count: 1 });
  const annexDetail = makeDetail(annexCompleted, [
    makeFinding('annex-gamma-1', 'Gamma annex finding', annexRoot, 'CVE-2099-1799'),
  ]);

  const errors: string[] = [];
  const securityWrites: string[] = [];
  const overviewReads: string[] = [];
  const detailReads: string[] = [];
  let failOverview = false;
  let failDetailId = '';

  page.on('pageerror', (e) => errors.push(e.message));

  await page.addInitScript(({ workspaceId, orchardId }) => {
    Object.assign(localStorage, {
      otto_workspace: workspaceId,
      otto_bar_pref: 'hidden',
      otto_firstrun_dismissed: '1',
      otto_rail_expanded: '0',
      otto_git_auto_fetch: JSON.stringify({ enabled: false }),
      'otto.ide.agentOpen': '0',
      'otto.ide.activeProjectId.v1': orchardId,
    });
  }, { workspaceId, orchardId });

  await page.routeWebSocket('**/ws/events*', () => {});
  await page.route('**/api/v1/**', async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const apiPath = url.pathname.slice('/api/v1'.length);
    const send = (json: unknown, status = 200) => route.fulfill({ json, status });

    const orchardPrefix = `/ide/projects/${orchardId}/security`;
    const annexPrefix = `/ide/projects/${annexId}/security`;

    if (apiPath.startsWith(orchardPrefix)) {
      const suffix = apiPath.slice(orchardPrefix.length);
      if (req.method() !== 'GET') {
        securityWrites.push(`${req.method()} ${apiPath}`);
        return route.abort();
      }
      if (!suffix) {
        overviewReads.push(orchardId);
        if (failOverview) {
          return send({ code: 'unavailable', message: 'Saved history temporarily unavailable' }, 503);
        }
        const overview: ProjectScans = {
          settings: {
            checks: ['vulnerability'],
            excludes: [],
            include_tests: true,
            excluded_roots: [],
            root_excludes: {},
            parallelism: 2,
            memory_mib: 512,
            timeout_secs: 60,
          },
          schedule: null,
          engine: engineVer,
          opengrep: null,
          nuclei: null,
          roots: [alphaRoot, betaRoot],
          scans: orchardScans,
          baseline: null,
          latest_detail: url.searchParams.has('include_latest_detail') ? orchardDetails['completed-main'] : undefined,
        };
        return send(overview);
      }
      if (suffix === '/dast') return send({ confirmed: null, candidates: [], active_schedule: { grant: null, offer: null, blocked: null } });
      if (suffix === '/edge') return send({ providers: [], supported: [] });
      if (suffix.startsWith('/scans/')) {
        const scanId = suffix.slice('/scans/'.length);
        detailReads.push(scanId);
        if (failDetailId && scanId === failDetailId) {
          return send({ code: 'unavailable', message: 'Saved report temporarily unavailable' }, 503);
        }
        const detail = orchardDetails[scanId];
        if (detail) return send(detail);
      }
      return send([]);
    }

    if (apiPath.startsWith(annexPrefix)) {
      const suffix = apiPath.slice(annexPrefix.length);
      if (req.method() !== 'GET') {
        securityWrites.push(`${req.method()} ${apiPath}`);
        return route.abort();
      }
      if (!suffix) {
        overviewReads.push(annexId);
        const overview: ProjectScans = {
          settings: {
            checks: ['vulnerability'],
            excludes: [],
            include_tests: true,
            excluded_roots: [],
            root_excludes: {},
            parallelism: 2,
            memory_mib: 512,
            timeout_secs: 60,
          },
          schedule: null,
          engine: engineVer,
          opengrep: null,
          nuclei: null,
          roots: [annexRoot],
          scans: [annexCompleted],
          baseline: null,
          latest_detail: url.searchParams.has('include_latest_detail') ? annexDetail : undefined,
        };
        return send(overview);
      }
      if (suffix === '/dast') return send({ confirmed: null, candidates: [], active_schedule: { grant: null, offer: null, blocked: null } });
      if (suffix === '/edge') return send({ providers: [], supported: [] });
      if (suffix === '/scans/annex-done-1') {
        detailReads.push('annex-done-1');
        return send(annexDetail);
      }
      return send([]);
    }

    if (apiPath === '/workspaces') {
      return send([{ id: workspaceId, name: 'Saved Workspace', root_path: alphaRoot, settings: {}, archived: false, my_role: 'admin' }]);
    }
    if (apiPath === '/ide/projects') {
      return send({
        projects: [
          { id: orchardId, name: 'Orchard', primary_root: alphaRoot, folders: [alphaRoot, betaRoot], pinned: true },
          { id: annexId, name: 'Annex', primary_root: annexRoot, folders: [annexRoot], pinned: true },
        ],
      });
    }
    if (apiPath === '/ide/fs/tree') {
      const rootParam = url.searchParams.get('root') || alphaRoot;
      return send({ root: rootParam, path: rootParam, entries: [] });
    }
    if (apiPath === '/ide/fs/watch') return send({ watched: [] });
    if (apiPath.endsWith('/thread-flows')) return send({ runs: [] });
    if (apiPath.endsWith('/repos/detect') || apiPath.endsWith('/repos/resolve')) return send({ message: 'No repository' }, 404);
    if (/^\/(ide|repos|git|workspaces|fs|mcp|runtime-sessions|sessions)(\/|$)/.test(apiPath) || req.method() !== 'GET') {
      return send([]);
    }
    return route.fallback();
  });

  const panel = page.getByTestId('ide-security-page');
  const picker = panel.getByRole('combobox', { name: 'Report', exact: true });
  const summary = panel.getByTestId('security-scan-summary');
  const groups = panel.getByTestId('security-finding-group');
  const switcher = page.getByTestId('ide-target-switcher');

  const selectProject = async (projectName: string) => {
    await expect(switcher).toBeVisible({ timeout: 20_000 });
    if (!(await switcher.textContent())?.includes(projectName)) {
      await switcher.click();
      await page.getByTestId('ide-named-project-option').filter({ hasText: projectName }).first().click();
    }
    await expect(switcher).toContainText(projectName);
  };

  const openSecurity = async () => {
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    await expect(panel).toBeVisible({ timeout: 20_000 });
  };

  const assertOrchardHistoryIntact = async () => {
    await expect(picker.locator('option')).toHaveCount(4);
    await expect(picker.locator('option[value="completed-main"]')).toContainText('2 findings');
    await expect(picker.locator('option[value="cancelled-prev"]')).toContainText('cancelled');
    await expect(picker.locator('option[value="failed-prev"]')).toContainText('failed');
    await expect(picker.locator('option[value="completed-earlier"]')).toContainText('1 finding');
  };

  // 1) Open Orchard saved history: verify completed entry alongside cancelled and failed entries.
  await page.goto('/#/ide');
  await selectProject('Orchard');
  await openSecurity();
  await expect(picker).toHaveValue('completed-main');
  await assertOrchardHistoryIntact();
  await expect(groups).toHaveCount(2);
  await expect(panel).toContainText('Alpha completed finding');
  await expect(panel).toContainText('Beta completed finding');

  // Inspect cancelled and failed entries directly, then return to completed-main without data loss.
  await picker.selectOption('cancelled-prev');
  await expect(picker).toHaveValue('cancelled-prev');
  await expect(panel).toContainText('Scan canceled');

  await picker.selectOption('failed-prev');
  await expect(picker).toHaveValue('failed-prev');
  await expect(panel).toContainText('Scan failed');
  await expect(panel).toContainText(RESTARTED);

  await picker.selectOption('completed-main');
  await expect(picker).toHaveValue('completed-main');
  await expect(groups).toHaveCount(2);

  // 2) Switch roots inside the completed report (alpha-service <-> beta-service) and across projects (Orchard <-> Annex).
  await summary.locator('.sec-scope-summary').click();
  const repoChips = summary.locator('.sec-repo-chips');
  const alphaChip = repoChips.getByRole('button', { name: 'alpha-service (1)', exact: true });
  const betaChip = repoChips.getByRole('button', { name: 'beta-service (1)', exact: true });

  await alphaChip.click();
  await expect(alphaChip).toHaveAttribute('aria-pressed', 'true');
  await expect(groups).toHaveCount(1);
  await expect(panel).toContainText('Alpha completed finding');
  await expect(panel).not.toContainText('Beta completed finding');

  await betaChip.click();
  await expect(betaChip).toHaveAttribute('aria-pressed', 'true');
  await expect(alphaChip).toHaveAttribute('aria-pressed', 'false');
  await expect(groups).toHaveCount(1);
  await expect(panel).toContainText('Beta completed finding');
  await expect(panel).not.toContainText('Alpha completed finding');
  await taskEvidence(page, 'sec17-relaunch-root-beta');

  await betaChip.click();
  await expect(betaChip).toHaveAttribute('aria-pressed', 'false');
  await expect(groups).toHaveCount(2);

  // Switch to another project root (Annex) and return to Orchard.
  await page.getByRole('button', { name: 'Back to IDE', exact: true }).click();
  await expect(panel).toBeHidden();
  await selectProject('Annex');
  await openSecurity();
  await expect(picker).toHaveValue('annex-done-1');
  await expect(panel).toContainText('Gamma annex finding');
  await expect(panel).not.toContainText('Alpha completed finding');

  await page.getByRole('button', { name: 'Back to IDE', exact: true }).click();
  await expect(panel).toBeHidden();
  await selectProject('Orchard');
  await openSecurity();
  await expect(picker).toHaveValue('completed-main');
  await assertOrchardHistoryIntact();
  await expect(groups).toHaveCount(2);

  // 3) Browser reload directly on #/ide/security into offline history failure (503), then Retry recovers selected report & full history.
  failOverview = true;
  await page.reload();
  await expect(panel).toBeVisible({ timeout: 20_000 });
  await expect(panel).toContainText('Couldn’t load security scans');
  await expect(panel).toContainText('Saved history temporarily unavailable');
  await taskEvidence(page, 'sec17-relaunch-offline-overview');

  const readsBeforeOverviewRetry = overviewReads.filter((p) => p === orchardId).length;
  failOverview = false;
  await panel.getByRole('button', { name: 'Retry', exact: true }).click();
  await expect(picker).toHaveValue('completed-main');
  await assertOrchardHistoryIntact();
  await expect(groups).toHaveCount(2);
  await expect(panel).toContainText('Alpha completed finding');
  await expect(panel).toContainText('Beta completed finding');
  expect(overviewReads.filter((p) => p === orchardId).length).toBe(readsBeforeOverviewRetry + 1);
  await taskEvidence(page, 'sec17-relaunch-after-overview-retry');

  // 4) Offline report-detail failure when selecting completed-earlier, then Retry keeps selected report identity.
  failDetailId = 'completed-earlier';
  await picker.selectOption('completed-earlier');
  await expect(picker).toHaveValue('completed-earlier');
  await expect(panel).toContainText('Couldn’t load report');
  await expect(panel).toContainText('Saved report temporarily unavailable');
  await assertOrchardHistoryIntact();

  const detailReadsBeforeRetry = detailReads.filter((s) => s === 'completed-earlier').length;
  failDetailId = '';
  await panel.getByRole('button', { name: 'Retry', exact: true }).click();
  await expect(picker).toHaveValue('completed-earlier');
  await expect(groups).toHaveCount(1);
  await expect(panel).toContainText('Earlier alpha finding');
  await expect(panel).not.toContainText('Beta completed finding');
  await assertOrchardHistoryIntact();
  expect(detailReads.filter((s) => s === 'completed-earlier').length).toBe(detailReadsBeforeRetry + 1);

  // 5) Clean browser reload with completed-main as newest entry: full history & post-reload root switch stay intact.
  await picker.selectOption('completed-main');
  await expect(picker).toHaveValue('completed-main');
  await expect(groups).toHaveCount(2);

  await page.reload();
  await expect(panel).toBeVisible({ timeout: 20_000 });
  await expect(picker).toHaveValue('completed-main');
  await assertOrchardHistoryIntact();
  await expect(groups).toHaveCount(2);
  await expect(panel).toContainText('Alpha completed finding');
  await expect(panel).toContainText('Beta completed finding');

  // Verify post-reload root filtering and cancelled/failed records remain accessible with zero writes.
  await summary.locator('.sec-scope-summary').click();
  await summary.locator('.sec-repo-chips').getByRole('button', { name: 'alpha-service (1)', exact: true }).click();
  await expect(groups).toHaveCount(1);
  await expect(panel).toContainText('Alpha completed finding');
  await picker.selectOption('cancelled-prev');
  await expect(panel).toContainText('Scan canceled');
  await picker.selectOption('failed-prev');
  await expect(panel).toContainText('Scan failed');
  await expect(panel).toContainText(RESTARTED);

  await expectNoHorizontalOverflow(page);
  await taskEvidence(page, 'sec17-relaunch-post-reload-verified', true);

  expect(securityWrites).toEqual([]);
  expect(errors, errors.join('\n')).toEqual([]);
});
