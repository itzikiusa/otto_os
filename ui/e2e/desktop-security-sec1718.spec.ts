import { test, expect, type Page } from '@playwright/test';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type {
  ProjectEdgeSecurity,
  ProjectPassiveAudit,
  ProjectScans,
  SecurityFinding,
  SecurityScanDetail,
  SecurityScanSummary,
} from '../src/lib/api/types/ide-security';
import { expectNoHorizontalOverflow } from './helpers';
import { apiCtx } from './seed';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block', viewport: { width: 1280, height: 800 } });

const stamp = `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`;
const PROJECT_ID = `proj-sec1718-${stamp}`;
const PROJECT_NAME = `Offline Freshness ${stamp}`;

let baseDir = '';
let alphaRoot = '';
let betaRoot = '';

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

function makeFinding(id: string, title: string, root: string, engine = 'trivy'): SecurityFinding {
  return {
    fingerprint: id,
    engine,
    check: engine === 'opengrep' ? 'sast' : 'vulnerability',
    severity: 'high',
    relevance: 'applicable',
    root,
    path: 'README.md',
    line: 1,
    rule: id.toUpperCase(),
    title,
    description: `Synthetic offline metadata for ${title}.`,
    fix: '',
  };
}

async function openProjectSecurity(page: Page): Promise<void> {
  await page.goto('/#/ide');
  await expect(page.locator('.shell')).toBeVisible({ timeout: 20_000 });
  await expect(page.getByTestId('ide-project-tree')).toBeVisible({ timeout: 20_000 });
  const switcher = page.getByTestId('ide-target-switcher');
  await expect(switcher).toBeVisible({ timeout: 20_000 });
  const text = (await switcher.textContent()) ?? '';
  if (!text.includes(PROJECT_NAME)) {
    await switcher.click();
    await page.getByTestId('ide-named-project-option').filter({ hasText: PROJECT_NAME }).first().click();
  }
  await expect(switcher).toContainText(PROJECT_NAME, { timeout: 20_000 });
  await page.getByRole('button', { name: 'Security', exact: true }).click();
  await expect(page.getByTestId('ide-security-page')).toBeVisible({ timeout: 20_000 });
}

test.describe('SEC17 & SEC18 offline saved report freshness and stale response protection', () => {
  test.beforeAll(async () => {
    baseDir = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-sec1718-')));
    alphaRoot = join(baseDir, 'alpha-service');
    betaRoot = join(baseDir, 'beta-service');
    mkdirSync(alphaRoot, { recursive: true });
    mkdirSync(betaRoot, { recursive: true });
    writeFileSync(join(alphaRoot, 'README.md'), '# alpha-service\n');
    writeFileSync(join(betaRoot, 'README.md'), '# beta-service\n');

    const { ctx, base } = await apiCtx();
    const resp = await ctx.post(`${base}/api/v1/ide/projects`, {
      data: {
        id: PROJECT_ID,
        name: PROJECT_NAME,
        primary_root: alphaRoot,
        folders: [alphaRoot, betaRoot],
        pinned: true,
      },
    });
    expect(resp.ok(), `POST /api/v1/ide/projects failed: ${resp.status()}`).toBe(true);
    await ctx.dispose();
  });

  test.afterAll(async () => {
    try {
      const { ctx, base } = await apiCtx();
      await ctx.delete(`${base}/api/v1/ide/projects/${encodeURIComponent(PROJECT_ID)}`);
      await ctx.dispose();
    } catch { /* best-effort */ }
    if (baseDir) rmSync(baseDir, { recursive: true, force: true });
  });

  test('SEC17: delayed response cannot overwrite newer report, running scan keeps complete history usable, and cancelled/failed/retry states isolate cleanly', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    const writes: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('request', (req) => {
      if (req.url().includes('/security/') && req.method() !== 'GET') writes.push(`${req.method()} ${req.url()}`);
    });

    const roots = [alphaRoot, betaRoot];
    const v60 = { version: '0.60.0', updated_at: '2026-12-01T08:00:00Z', checked_at: '2026-12-01T09:00:00Z' };
    const engineRun = {
      name: 'trivy',
      version: v60,
      metrics: { wall_ms: 800, peak_cpu_percent: 10, peak_rss_bytes: 16 * 1024 * 1024 },
      mode: 'full' as const,
    };

    const scanRunning: SecurityScanSummary = {
      id: 'scan-running',
      status: 'running',
      created_at: '2026-12-01T12:00:00Z',
      started_at: '2026-12-01T12:00:01Z',
      finished_at: null,
      engine: v60,
      metrics: null,
      error: null,
      count: 0,
      engines: [],
      trigger: 'manual',
      skipped: [],
      scanned_roots: roots,
      progress: {
        stage: 'scanning',
        message: 'Scanning beta-service',
        current_engine: 'trivy',
        current_root: betaRoot,
        completed_steps: 1,
        total_steps: 2,
        roots_completed: 1,
        roots_total: 2,
        findings_so_far: 1,
        by_severity: { critical: 0, high: 1, medium: 0, low: 0, unknown: 0 },
        elapsed_ms: 2400,
      },
    };
    const scanCompleteNew: SecurityScanSummary = {
      id: 'scan-complete-new',
      status: 'completed',
      created_at: '2026-12-01T11:00:00Z',
      started_at: '2026-12-01T11:00:00Z',
      finished_at: '2026-12-01T11:00:10Z',
      engine: v60,
      metrics: engineRun.metrics,
      error: null,
      count: 2,
      engines: [engineRun],
      trigger: 'manual',
      skipped: [],
      scanned_roots: roots,
    };
    const scanCompleteOld: SecurityScanSummary = {
      ...scanCompleteNew,
      id: 'scan-complete-old',
      created_at: '2026-12-01T10:00:00Z',
      started_at: '2026-12-01T10:00:00Z',
      finished_at: '2026-12-01T10:00:08Z',
      count: 1,
    };
    const scanCancelled: SecurityScanSummary = {
      ...scanCompleteNew,
      id: 'scan-cancelled',
      status: 'cancelled',
      created_at: '2026-12-01T09:30:00Z',
      count: 0,
      engines: [],
    };
    const scanFailed: SecurityScanSummary = {
      ...scanCompleteNew,
      id: 'scan-failed',
      status: 'failed',
      created_at: '2026-12-01T09:00:00Z',
      error: 'Saved sample failure: repository scan exited with code 2',
      count: 0,
      engines: [],
    };

    const details: Record<string, SecurityScanDetail> = {
      'scan-running': {
        scan: scanRunning,
        findings: [],
        annotations: { existing: [], baseline: [], suppressions: {} },
        finding_count: 0,
        progress: scanRunning.progress,
      },
      'scan-complete-new': {
        scan: scanCompleteNew,
        findings: [
          makeFinding('new-1', 'New complete finding alpha', alphaRoot),
          makeFinding('new-2', 'New complete finding beta', betaRoot),
        ],
        annotations: { existing: [], baseline: [], suppressions: {} },
        finding_count: 2,
      },
      'scan-complete-old': {
        scan: scanCompleteOld,
        findings: [makeFinding('old-1', 'Old delayed finding alpha', alphaRoot)],
        annotations: { existing: [], baseline: [], suppressions: {} },
        finding_count: 1,
      },
      'scan-cancelled': {
        scan: scanCancelled,
        findings: [],
        annotations: { existing: [], baseline: [], suppressions: {} },
        finding_count: 0,
      },
      'scan-failed': {
        scan: scanFailed,
        findings: [],
        annotations: { existing: [], baseline: [], suppressions: {} },
        finding_count: 0,
      },
    };

    const overview: ProjectScans = {
      settings: {
        checks: ['vulnerability', 'sast'],
        excludes: [],
        parallelism: 2,
        memory_mib: 1024,
        timeout_secs: 300,
        include_tests: true,
        excluded_roots: [],
        root_excludes: {},
      },
      engine: v60,
      opengrep: null,
      nuclei: null,
      scans: [scanRunning, scanCompleteNew, scanCompleteOld, scanCancelled, scanFailed],
      schedule: null,
      baseline: null,
      roots,
    };

    const passive: ProjectPassiveAudit = {
      confirmed: null,
      candidates: [],
      active_schedule: { grant: null, offer: null, blocked: null },
    };
    const edge: ProjectEdgeSecurity = { providers: [], supported: [] };

    let releaseDelayedOld = () => {};
    let delayedOldRequested = false;
    let failOld = false;
    let manualRetry: 'idle' | 'armed' | 'received' = 'idle';

    const secRe = new RegExp(`/api/v1/ide/projects/${escapeRegExp(PROJECT_ID)}/security(?:/([^?]+))?(?:\\?.*)?$`);
    await page.route(secRe, async (route) => {
      const url = new URL(route.request().url());
      const sub = secRe.exec(url.pathname)?.[1] ?? '';
      if (!sub) {
        // A background poll uses a reduced overview. Keep the failure in
        // place until the user's Retry requests the full overview, even
        // when a poll lands during the screenshots or before the click.
        if (manualRetry === 'armed' && !url.search) {
          manualRetry = 'received';
          failOld = false;
        }
        return route.fulfill({ json: overview });
      }
      if (sub === 'dast') return route.fulfill({ json: passive });
      if (sub === 'edge') return route.fulfill({ json: edge });
      if (sub === 'scans/scan-complete-old') {
        if (failOld) {
          return route.fulfill({ status: 503, json: { message: 'Report store temporarily busy' } });
        }
        if (!delayedOldRequested) {
          delayedOldRequested = true;
          await new Promise<void>((resolve) => { releaseDelayedOld = resolve; });
        }
        return route.fulfill({ json: details['scan-complete-old'] });
      }
      if (sub.startsWith('scans/')) {
        const id = sub.slice('scans/'.length);
        if (details[id]) return route.fulfill({ json: details[id] });
      }
      return route.continue();
    });

    await openProjectSecurity(page);
    const panel = page.getByTestId('ide-security-page');
    const picker = panel.getByRole('combobox', { name: 'Report', exact: true });
    const rows = panel.getByTestId('security-finding-group');

    // 1) Active running scan displays progress while header retains Cancel scan
    await expect(panel.getByTestId('security-live-progress')).toBeVisible({ timeout: 15_000 });
    await expect(panel).toContainText('Scanning beta-service');
    await expect(panel).toContainText('Repos: 1 / 2');
    await expect(page.getByRole('button', { name: 'Cancel scan' })).toBeVisible();

    // 2) Trigger a delayed load for scan-complete-old, then immediately select scan-complete-new
    await picker.selectOption('scan-complete-old');
    await expect.poll(() => delayedOldRequested).toBe(true);
    await picker.selectOption('scan-complete-new');
    await expect(rows).toHaveCount(2);
    await expect(panel).toContainText('New complete finding alpha');
    await expect(panel).toContainText('New complete finding beta');

    // Release delayed old response -> must NOT overwrite scan-complete-new!
    releaseDelayedOld();
    await expect(picker).toHaveValue('scan-complete-new');
    await expect(rows).toHaveCount(2);
    await expect(panel).not.toContainText('Old delayed finding alpha');

    // 3) Cancelled & failed history entries render their own states without corrupting unrelated history
    await picker.selectOption('scan-cancelled');
    await expect(panel).toContainText('Scan canceled');
    await picker.selectOption('scan-failed');
    await expect(panel).toContainText('Scan failed');
    await expect(panel).toContainText('repository scan exited with code 2');

    // 4) Failed load for scan-complete-old shows Retry and recovers cleanly
    failOld = true;
    await picker.selectOption('scan-complete-old');
    await expect(panel).toContainText('Couldn’t load report');
    await expect(panel).toContainText('Report store temporarily busy');
    await taskEvidence(page, 'sec17-stale-history', true);
    manualRetry = 'armed';
    await panel.getByRole('button', { name: 'Retry', exact: true }).click();
    await expect.poll(() => manualRetry).toBe('received');
    await expect(rows).toHaveCount(1);
    await expect(panel).toContainText('Old delayed finding alpha');

    // 5) Returning to scan-complete-new while scan-running is still active keeps last complete result usable
    await picker.selectOption('scan-complete-new');
    await expect(rows).toHaveCount(2);
    await expect(panel).toContainText('New complete finding alpha');

    await expectNoHorizontalOverflow(page);
    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  });

  test('SEC18: installed freshness, historical report versions, offline/skipped gaps and unrecorded scanner runs stay distinct', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    const writes: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('request', (req) => {
      if (req.url().includes('/security/') && req.method() !== 'GET') writes.push(`${req.method()} ${req.url()}`);
    });

    const roots = [alphaRoot, betaRoot];
    const trivyNew = { version: '0.60.0', updated_at: '2026-12-01T08:00:00Z', checked_at: '2026-12-01T09:00:00Z' };
    const opengrepNew = { version: '1.0.0', updated_at: '2026-11-30T14:00:00Z', checked_at: '2026-12-01T09:00:00Z' };
    const trivyOld = { version: '0.54.0', updated_at: '2026-10-01T08:00:00Z', checked_at: '2026-10-01T09:00:00Z' };
    const opengrepOld = { version: '0.9.1', updated_at: '2026-10-01T08:00:00Z', checked_at: '2026-10-01T09:00:00Z' };

    const scanFresh: SecurityScanSummary = {
      id: 'scan-fresh-v2',
      status: 'completed',
      created_at: '2026-12-01T11:00:00Z',
      started_at: '2026-12-01T11:00:00Z',
      finished_at: '2026-12-01T11:00:12Z',
      engine: trivyNew,
      metrics: { wall_ms: 1200, peak_cpu_percent: 10, peak_rss_bytes: 16 * 1024 * 1024 },
      error: null,
      count: 2,
      engines: [
        { name: 'trivy', version: trivyNew, metrics: { wall_ms: 700, peak_cpu_percent: 10, peak_rss_bytes: 12 * 1024 * 1024 }, mode: 'full' },
        { name: 'opengrep', version: opengrepNew, metrics: { wall_ms: 500, peak_cpu_percent: 8, peak_rss_bytes: 10 * 1024 * 1024 }, mode: 'cached' },
      ],
      trigger: 'manual',
      skipped: [{ engine: 'gitleaks', failed: false, reason: 'Offline rule bundle unavailable — last known good scanner retained' }],
      scanned_roots: roots,
    };

    const scanOlder: SecurityScanSummary = {
      ...scanFresh,
      id: 'scan-older-v1',
      created_at: '2026-10-02T11:00:00Z',
      started_at: '2026-10-02T11:00:00Z',
      finished_at: '2026-10-02T11:00:09Z',
      engine: trivyOld,
      engines: [
        { name: 'trivy', version: trivyOld, metrics: { wall_ms: 500, peak_cpu_percent: 10, peak_rss_bytes: 12 * 1024 * 1024 }, mode: 'full' },
        { name: 'opengrep', version: opengrepOld, metrics: { wall_ms: 400, peak_cpu_percent: 8, peak_rss_bytes: 10 * 1024 * 1024 }, mode: 'full' },
      ],
      skipped: [],
      count: 1,
    };

    const scanUnrecorded: SecurityScanSummary = {
      ...scanOlder,
      id: 'scan-unrecorded',
      created_at: '2026-09-15T11:00:00Z',
      engine: null,
      engines: [],
      skipped: [],
      count: 1,
    };

    const details: Record<string, SecurityScanDetail> = {
      'scan-fresh-v2': {
        scan: scanFresh,
        findings: [
          makeFinding('fresh-1', 'Fresh advisory v2', alphaRoot, 'trivy'),
          makeFinding('fresh-2', 'Fresh source check v2', betaRoot, 'opengrep'),
        ],
        annotations: { existing: [], baseline: [], suppressions: {} },
        finding_count: 2,
      },
      'scan-older-v1': {
        scan: scanOlder,
        findings: [makeFinding('older-1', 'Historical v1 finding', alphaRoot, 'trivy')],
        annotations: { existing: [], baseline: [], suppressions: {} },
        finding_count: 1,
      },
      'scan-unrecorded': {
        scan: scanUnrecorded,
        findings: [makeFinding('unrec-1', 'Unrecorded engine metadata finding', alphaRoot, 'trivy')],
        annotations: { existing: [], baseline: [], suppressions: {} },
        finding_count: 1,
      },
    };

    const overview: ProjectScans = {
      settings: {
        checks: ['vulnerability', 'sast', 'secret'],
        excludes: [],
        parallelism: 2,
        memory_mib: 1024,
        timeout_secs: 300,
        include_tests: true,
        excluded_roots: [],
        root_excludes: {},
      },
      engine: trivyNew,
      opengrep: opengrepNew,
      nuclei: null,
      scans: [scanFresh, scanOlder, scanUnrecorded],
      schedule: null,
      baseline: null,
      roots,
    };

    const passive: ProjectPassiveAudit = {
      confirmed: null,
      candidates: [],
      active_schedule: { grant: null, offer: null, blocked: null },
    };
    const edge: ProjectEdgeSecurity = { providers: [], supported: [] };

    const secRe = new RegExp(`/api/v1/ide/projects/${escapeRegExp(PROJECT_ID)}/security(?:/([^?]+))?(?:\\?.*)?$`);
    await page.route(secRe, async (route) => {
      const url = new URL(route.request().url());
      const sub = secRe.exec(url.pathname)?.[1] ?? '';
      if (!sub) return route.fulfill({ json: overview });
      if (sub === 'dast') return route.fulfill({ json: passive });
      if (sub === 'edge') return route.fulfill({ json: edge });
      if (sub.startsWith('scans/')) {
        const id = sub.slice('scans/'.length);
        if (details[id]) return route.fulfill({ json: details[id] });
      }
      return route.continue();
    });

    await openProjectSecurity(page);
    const panel = page.getByTestId('ide-security-page');
    const picker = panel.getByRole('combobox', { name: 'Report', exact: true });

    // 1) Installed scanners show current versions + updated timestamps under Scan options
    await panel.locator('summary', { hasText: 'Scan options' }).click();
    await expect(panel).toContainText('Installed scanners');
    await expect(panel).toContainText(/Trivy 0\.60\.0 · updated/);
    await expect(panel).toContainText(/Opengrep 1\.0\.0 · updated/);

    // 2) Latest report shows its recorded versions (0.60.0 / 1.0.0) + offline/skipped gap notice
    await expect(panel).toContainText('Partial coverage');
    await expect(panel).toContainText('Gitleaks skipped: Offline rule bundle unavailable');
    await panel.locator('.sec-scope-summary').click();
    await expect(panel).toContainText('Trivy · 1 · 0.60.0 · full');
    await expect(panel).toContainText('Opengrep · 1 · 1.0.0 · cached');

    // Companion coverage JSON distinguishes versioned rows from unavailable versions
    const coverageFile = JSON.stringify({
      version: 1,
      report: 'scan-fresh-v2',
      rows: [
        { repository: alphaRoot, language: 'Go', family: 'sca', producer: 'trivy', version: '0.60.0', status: 'complete', findings: 1 },
        { repository: betaRoot, language: 'TypeScript', family: 'secrets', producer: 'gitleaks', version: null, status: 'unavailable', findings: null },
      ],
    });
    await panel.getByTestId('saved-coverage').locator('input[type="file"]').setInputFiles({
      name: 'coverage.json',
      mimeType: 'application/json',
      buffer: Buffer.from(coverageFile),
    });
    await expect(panel.getByTestId('saved-coverage')).toContainText('trivy 0.60.0');
    await expect(panel.getByTestId('saved-coverage')).toContainText('gitleaks · version unavailable');
    await taskEvidence(page, 'sec18-freshness-versions', true);

    // 3) Older saved report retains its original recorded versions (0.54.0 / 0.9.1), NOT current 0.60.0 / 1.0.0
    await picker.selectOption('scan-older-v1');
    await expect(panel).toContainText('Historical v1 finding');
    await expect(panel).toContainText('Trivy · 1 · 0.54.0 · full');
    await expect(panel).toContainText('Opengrep · 0 · 0.9.1 · full');
    await expect(panel).not.toContainText('Trivy · 1 · 0.60.0');

    // 4) Report with no recorded scanner runs explicitly says so rather than inventing versions
    await picker.selectOption('scan-unrecorded');
    await expect(panel).toContainText('Unrecorded engine metadata finding');
    await panel.locator('.sec-scope-summary').click();
    await expect(panel).toContainText('Scanner runs weren’t recorded.');

    await expectNoHorizontalOverflow(page);
    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  });
});
