import { expect, test, type Page } from '@playwright/test';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type {
  ProjectScans,
  SecurityFinding,
  SecurityScanDetail,
  SecurityScanSummary,
} from '../src/lib/api/types';
import { expectNoHorizontalOverflow } from './helpers';
import { apiCtx } from './seed';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block', viewport: { width: 1280, height: 800 } });

const RUN_TAG = `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`;
const PROJECT_ID = `sec18-final-${RUN_TAG}`;
const PROJECT_NAME = `SEC18 Readability ${RUN_TAG}`;

function makeSettings(): ProjectScans['settings'] {
  return {
    checks: ['vulnerability', 'sast', 'secret'],
    excludes: [],
    include_tests: true,
    excluded_roots: [],
    root_excludes: {},
    parallelism: 2,
    memory_mib: 1024,
    timeout_secs: 60,
  };
}

function makeDetail(summary: SecurityScanSummary, findings: SecurityFinding[], truncated = false): SecurityScanDetail {
  return {
    scan: summary,
    findings,
    truncated,
    annotations: {
      suppressions: {},
      false_positives: [],
      in_progress: {},
      outcomes: {},
      existing: [],
      baseline: [],
    },
  };
}

async function openProjectSecurity(page: Page, root: string): Promise<void> {
  const { ctx, base } = await apiCtx();
  let workspaceId = '';
  try {
    const created = await ctx.post(`${base}/api/v1/workspaces`, {
      data: { name: `Fixture ws ${PROJECT_ID.slice(-6)}`, root_path: root },
    });
    expect(created.ok(), 'create fixture workspace').toBe(true);
    workspaceId = ((await created.json()) as { id: string }).id;
  } finally {
    await ctx.dispose();
  }
  await page.addInitScript(([pid, wid]) => {
    localStorage.setItem('otto_workspace', wid);
    localStorage.setItem('otto_rail_expanded', '0');
    localStorage.setItem('otto.ide.agentOpen', '0');
    localStorage.setItem('otto.ide.activeProjectId.v1', pid);
  }, [PROJECT_ID, workspaceId]);
  await page.goto('/#/ide');
  const switcher = page.getByTestId('ide-target-switcher');
  await expect(switcher).toBeVisible({ timeout: 25_000 });
  const adopted = await expect(switcher).toContainText(PROJECT_NAME, { timeout: 10_000 }).then(() => true, () => false);
  if (!adopted) {
    await switcher.click();
    const opt = page.getByTestId('ide-named-project-option').filter({ hasText: PROJECT_NAME }).first();
    await expect(opt).toBeVisible({ timeout: 15_000 });
    await opt.click();
  }
  await expect(switcher).toContainText(PROJECT_NAME, { timeout: 20_000 });
  const secBtn = page.getByRole('button', { name: 'Security', exact: true });
  await expect(secBtn).toBeVisible({ timeout: 20_000 });
  await secBtn.click();
  await expect(page.getByTestId('ide-security-page')).toBeVisible({ timeout: 20_000 });
}

async function checkViewportReadability(
  page: Page,
  width: number,
  height: number,
  dir: 'ltr' | 'rtl',
  captureName?: string,
): Promise<void> {
  await page.setViewportSize({ width, height });
  await page.evaluate((d) => {
    document.documentElement.dir = d;
  }, dir);
  const panel = page.getByTestId('ide-security-page');
  await expect(panel).toBeVisible();
  await expectNoHorizontalOverflow(page);
  // Confirm key visible text stays at or above the 11px minimum readable size
  const minFont = await panel.evaluate((el) => {
    let lowest = 999;
    const nodes = el.querySelectorAll('p, span, button, summary, option, strong, h2, h3');
    for (const node of nodes) {
      const rect = node.getBoundingClientRect();
      if (rect.width === 0 || rect.height === 0) continue;
      if (!node.textContent?.trim()) continue;
      const cls = (node as HTMLElement).className;
      if (typeof cls === 'string' && cls.includes('sr-only')) continue;
      const size = parseFloat(getComputedStyle(node).fontSize);
      if (Number.isFinite(size) && size > 0 && size < lowest) lowest = size;
    }
    return lowest;
  });
  expect(minFont, `Readable font size at ${width}px ${dir}`).toBeGreaterThanOrEqual(11);
  if (captureName) {
    await taskEvidence(page, captureName, false);
  }
}

test.describe('SEC18 final stored-report readability and empty/incomplete states across 320/390/1280 and RTL', () => {
  test.describe.configure({ mode: 'serial' });

  let baseDir = '';
  let alphaRoot = '';

  test.beforeAll(async () => {
    baseDir = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-sec18f-')));
    alphaRoot = join(baseDir, 'alpha-service');
    mkdirSync(join(alphaRoot, 'src'), { recursive: true });
    writeFileSync(join(alphaRoot, 'go.mod'), 'module example.invalid/alpha\n\ngo 1.23\n');
    writeFileSync(join(alphaRoot, 'src', 'handler.go'), 'package handler\nfunc Handle() {}\n');

    const { ctx, base } = await apiCtx();
    const resp = await ctx.post(`${base}/api/v1/ide/projects`, {
      data: {
        id: PROJECT_ID,
        name: PROJECT_NAME,
        primary_root: alphaRoot,
        folders: [alphaRoot],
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

  test('SEC18 readability: freshness versions, historical retention, and skipped gaps remain legible at 1280/390/320 in LTR and RTL', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    const writes: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('request', (req) => {
      if (req.url().includes('/security/') && req.method() !== 'GET') writes.push(`${req.method()} ${req.url()}`);
    });

    const v2Ver = { version: '0.60.0', updated_at: '2026-12-14T08:00:00Z', checked_at: '2026-12-14T08:00:00Z' };
    const ogV2 = { version: '1.0.0', updated_at: '2026-12-14T08:00:00Z', checked_at: '2026-12-14T08:00:00Z' };
    const v1Ver = { version: '0.54.0', updated_at: '2026-11-01T08:00:00Z', checked_at: '2026-11-01T08:00:00Z' };
    const ogV1 = { version: '0.9.1', updated_at: '2026-11-01T08:00:00Z', checked_at: '2026-11-01T08:00:00Z' };

    const findingV2: SecurityFinding = {
      fingerprint: 'sec18f-v2-1',
      engine: 'trivy',
      check: 'vulnerability',
      severity: 'high',
      relevance: 'applicable',
      root: alphaRoot,
      path: 'services/payments/internal/http/go.mod',
      line: 3,
      rule: 'CVE-2099-8801',
      title: 'Long dependency advisory title for narrow 320px and RTL wrapping check',
      description: 'Stored offline advisory text with package upgrade guidance.',
      fix: 'Upgrade example-dep to 2.4.1.',
      package_name: 'example-dep',
      installed_version: '2.3.0',
      fixed_version: '2.4.1',
    };

    const sumV2: SecurityScanSummary = {
      id: 'scan-sec18f-v2',
      status: 'completed',
      trigger: 'manual',
      created_at: '2026-12-14T09:00:00Z',
      started_at: '2026-12-14T09:00:00Z',
      finished_at: '2026-12-14T09:00:08Z',
      count: 1,
      truncated: false,
      engine: v2Ver,
      metrics: { wall_ms: 420, peak_cpu_percent: 15, peak_rss_bytes: 64 * 1024 * 1024 },
      error: null,
      skipped: [{ engine: 'gitleaks', failed: false, reason: 'Offline rule bundle unavailable — last known good scanner retained' }],
      scanned_roots: [alphaRoot],
      engines: [
        { name: 'trivy', mode: 'full', metrics: { wall_ms: 210, peak_cpu_percent: 12, peak_rss_bytes: 48 * 1024 * 1024 }, version: v2Ver },
        { name: 'opengrep', mode: 'cached', metrics: { wall_ms: 95, peak_cpu_percent: 8, peak_rss_bytes: 32 * 1024 * 1024 }, version: ogV2 },
      ],
    };

    const sumV1: SecurityScanSummary = {
      id: 'scan-sec18f-v1',
      status: 'completed',
      trigger: 'manual',
      created_at: '2026-11-01T09:00:00Z',
      started_at: '2026-11-01T09:00:00Z',
      finished_at: '2026-11-01T09:00:06Z',
      count: 1,
      truncated: false,
      engine: v1Ver,
      metrics: { wall_ms: 380, peak_cpu_percent: 14, peak_rss_bytes: 56 * 1024 * 1024 },
      error: null,
      skipped: [],
      scanned_roots: [alphaRoot],
      engines: [
        { name: 'trivy', mode: 'full', metrics: { wall_ms: 200, peak_cpu_percent: 12, peak_rss_bytes: 48 * 1024 * 1024 }, version: v1Ver },
        { name: 'opengrep', mode: 'full', metrics: { wall_ms: 140, peak_cpu_percent: 9, peak_rss_bytes: 32 * 1024 * 1024 }, version: ogV1 },
      ],
    };

    const detailV2 = makeDetail(sumV2, [findingV2]);
    const detailV1 = makeDetail(sumV1, [{ ...findingV2, fingerprint: 'sec18f-v1-1' }]);

    await page.route(`**/api/v1/ide/projects/${encodeURIComponent(PROJECT_ID)}/security**`, async (route) => {
      const url = route.request().url();
      if (url.includes('/dast')) {
        await route.fulfill({ json: { candidates: [], confirmed: null, scheduled_active: null } });
        return;
      }
      if (url.includes('/scans/scan-sec18f-v1')) {
        await route.fulfill({ json: detailV1 });
        return;
      }
      if (url.includes('/scans/scan-sec18f-v2')) {
        await route.fulfill({ json: detailV2 });
        return;
      }
      const overview: ProjectScans = {
        settings: makeSettings(),
        schedule: null,
        engine: v2Ver,
        opengrep: ogV2,
        nuclei: null,
        roots: [alphaRoot],
        scans: [sumV2, sumV1],
        baseline: null,
        latest_detail: detailV2,
      };
      await route.fulfill({ json: overview });
    });

    await openProjectSecurity(page, alphaRoot);
    const panel = page.getByTestId('ide-security-page');

    // Open Scan options & coverage details so freshness versions and skipped notes are visible
    await panel.getByText('Scan options').click();
    await expect(panel).toContainText('Trivy 0.60.0');
    await expect(panel).toContainText('Opengrep 1.0.0');
    await panel.locator('.sec-scope-summary').click();
    await expect(panel).toContainText('0.60.0');
    await expect(panel).toContainText('Gitleaks skipped: Offline rule bundle unavailable');

    await checkViewportReadability(page, 1280, 800, 'ltr', 'sec18-final-1280-ltr');
    await checkViewportReadability(page, 390, 844, 'ltr', 'sec18-final-390-ltr');
    await checkViewportReadability(page, 320, 660, 'ltr', 'sec18-final-320-ltr');
    await checkViewportReadability(page, 320, 660, 'rtl', 'sec18-final-320-rtl');
    await checkViewportReadability(page, 1280, 800, 'rtl');

    // Switch back to LTR and verify older report retains its recorded 0.54.0 / 0.9.1 versions
    await page.evaluate(() => { document.documentElement.dir = 'ltr'; });
    await panel.getByLabel('Report', { exact: true }).selectOption('scan-sec18f-v1');
    await panel.locator('.sec-scope-summary').click();
    await expect(panel).toContainText('0.54.0');
    await expect(panel).toContainText('0.9.1');

    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  });

  test('SEC18 empty and incomplete states: unrecorded-engine incomplete report, truncated report, and clean empty report stay distinct across 320/390/1280 and RTL', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    const writes: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('request', (req) => {
      if (req.url().includes('/security/') && req.method() !== 'GET') writes.push(`${req.method()} ${req.url()}`);
    });

    const v2Ver = { version: '0.60.0', updated_at: '2026-12-14T08:00:00Z', checked_at: '2026-12-14T08:00:00Z' };

    const sumEmptyIncomplete: SecurityScanSummary = {
      id: 'scan-empty-incomplete',
      status: 'completed',
      trigger: 'manual',
      created_at: '2026-12-14T10:00:00Z',
      started_at: '2026-12-14T10:00:00Z',
      finished_at: '2026-12-14T10:00:02Z',
      count: 0,
      truncated: false,
      engine: null,
      metrics: null,
      error: null,
      skipped: [{ engine: 'trivy', failed: false, reason: 'Offline vulnerability database unavailable' }],
      scanned_roots: [alphaRoot],
      engines: [],
    };

    const sumTruncated: SecurityScanSummary = {
      id: 'scan-truncated',
      status: 'completed',
      trigger: 'manual',
      created_at: '2026-12-14T09:30:00Z',
      started_at: '2026-12-14T09:30:00Z',
      finished_at: '2026-12-14T09:30:05Z',
      count: 1,
      truncated: true,
      engine: v2Ver,
      metrics: null,
      error: null,
      skipped: [],
      scanned_roots: [alphaRoot],
      engines: [
        { name: 'trivy', mode: 'full', metrics: { wall_ms: 120, peak_cpu_percent: 10, peak_rss_bytes: 32 * 1024 * 1024 }, version: v2Ver },
      ],
    };

    const sumCleanEmpty: SecurityScanSummary = {
      id: 'scan-empty-clean',
      status: 'completed',
      trigger: 'manual',
      created_at: '2026-12-14T09:00:00Z',
      started_at: '2026-12-14T09:00:00Z',
      finished_at: '2026-12-14T09:00:03Z',
      count: 0,
      truncated: false,
      engine: v2Ver,
      metrics: null,
      error: null,
      skipped: [],
      scanned_roots: [alphaRoot],
      engines: [
        { name: 'trivy', mode: 'full', metrics: { wall_ms: 110, peak_cpu_percent: 9, peak_rss_bytes: 32 * 1024 * 1024 }, version: v2Ver },
      ],
    };

    const detailEmptyIncomplete = makeDetail(sumEmptyIncomplete, []);
    const detailTruncated = makeDetail(sumTruncated, [
      {
        fingerprint: 'sec18f-trunc-1',
        engine: 'trivy',
        check: 'vulnerability',
        severity: 'medium',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'go.mod',
        line: 3,
        rule: 'CVE-2099-9001',
        title: 'Truncated report sample finding',
        description: 'Synthetic finding in truncated report.',
        fix: '',
        package_name: 'trunc-pkg',
        installed_version: '1.0.0',
      },
    ], true);
    const detailCleanEmpty = makeDetail(sumCleanEmpty, []);

    await page.route(`**/api/v1/ide/projects/${encodeURIComponent(PROJECT_ID)}/security**`, async (route) => {
      const url = route.request().url();
      if (url.includes('/dast')) {
        await route.fulfill({ json: { candidates: [], confirmed: null, scheduled_active: null } });
        return;
      }
      if (url.includes('/scans/scan-truncated')) {
        await route.fulfill({ json: detailTruncated });
        return;
      }
      if (url.includes('/scans/scan-empty-clean')) {
        await route.fulfill({ json: detailCleanEmpty });
        return;
      }
      if (url.includes('/scans/scan-empty-incomplete')) {
        await route.fulfill({ json: detailEmptyIncomplete });
        return;
      }
      const overview: ProjectScans = {
        settings: makeSettings(),
        schedule: null,
        engine: v2Ver,
        opengrep: null,
        nuclei: null,
        roots: [alphaRoot],
        scans: [sumEmptyIncomplete, sumTruncated, sumCleanEmpty],
        baseline: null,
        latest_detail: detailEmptyIncomplete,
      };
      await route.fulfill({ json: overview });
    });

    await openProjectSecurity(page, alphaRoot);
    const panel = page.getByTestId('ide-security-page');

    // 1. Empty + incomplete + unrecorded engines never presents as a clean slate
    await expect(panel).toContainText('No visible findings · Coverage incomplete');
    await expect(panel).toContainText('Trivy skipped: Offline vulnerability database unavailable');
    await panel.locator('.sec-scope-summary').click();
    await expect(panel).toContainText('Scanner runs weren’t recorded.');
    await checkViewportReadability(page, 1280, 800, 'ltr');
    await checkViewportReadability(page, 390, 844, 'ltr');
    await checkViewportReadability(page, 320, 660, 'rtl', 'sec18-final-empty-incomplete-320-rtl');

    // 2. Truncated report visibly displays Truncated badge
    await page.evaluate(() => { document.documentElement.dir = 'ltr'; });
    await page.setViewportSize({ width: 1280, height: 800 });
    await panel.getByLabel('Report', { exact: true }).selectOption('scan-truncated');
    await expect(panel).toContainText('Truncated');
    await checkViewportReadability(page, 320, 660, 'ltr');

    // 3. Clean complete empty report stays distinct from incomplete
    await page.setViewportSize({ width: 1280, height: 800 });
    await panel.getByLabel('Report', { exact: true }).selectOption('scan-empty-clean');
    await expect(panel).toContainText('No findings in this scan');
    await checkViewportReadability(page, 390, 844, 'rtl');

    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  });

  test('SEC18 report switching: switching between two saved reports replaces per-report metadata, clears local coverage, and drops delayed stale replies', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    const writes: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('request', (req) => {
      if (req.url().includes('/security/') && req.method() !== 'GET') writes.push(`${req.method()} ${req.url()}`);
    });

    const v2Ver = { version: '0.60.0', updated_at: '2026-12-14T08:00:00Z', checked_at: '2026-12-14T08:00:00Z' };
    const ogV2 = { version: '1.0.0', updated_at: '2026-12-14T08:00:00Z', checked_at: '2026-12-14T08:00:00Z' };
    const v1Ver = { version: '0.54.0', updated_at: '2026-11-01T08:00:00Z', checked_at: '2026-11-01T08:00:00Z' };
    const ogV1 = { version: '0.9.1', updated_at: '2026-11-01T08:00:00Z', checked_at: '2026-11-01T08:00:00Z' };

    const findingV2: SecurityFinding = {
      fingerprint: 'sec18f-switch-v2-1',
      engine: 'trivy',
      check: 'vulnerability',
      severity: 'high',
      relevance: 'applicable',
      root: alphaRoot,
      path: 'services/payments/internal/http/go.mod',
      line: 3,
      rule: 'CVE-2099-8801',
      title: 'Stored v2 advisory for report-switch metadata transition check',
      description: 'Stored offline advisory text.',
      fix: 'Upgrade example-dep to 2.4.1.',
      package_name: 'example-dep',
      installed_version: '2.3.0',
      fixed_version: '2.4.1',
    };

    const sumV2: SecurityScanSummary = {
      id: 'scan-sec18f-switch-v2',
      status: 'completed',
      trigger: 'manual',
      created_at: '2026-12-14T09:00:00Z',
      started_at: '2026-12-14T09:00:00Z',
      finished_at: '2026-12-14T09:00:08Z',
      count: 1,
      truncated: true,
      engine: v2Ver,
      metrics: { wall_ms: 420, peak_cpu_percent: 15, peak_rss_bytes: 64 * 1024 * 1024 },
      error: null,
      skipped: [{ engine: 'gitleaks', failed: false, reason: 'Offline rule bundle unavailable — last known good scanner retained' }],
      scanned_roots: [alphaRoot],
      engines: [
        { name: 'trivy', mode: 'full', metrics: { wall_ms: 210, peak_cpu_percent: 12, peak_rss_bytes: 48 * 1024 * 1024 }, version: v2Ver },
        { name: 'opengrep', mode: 'cached', metrics: { wall_ms: 95, peak_cpu_percent: 8, peak_rss_bytes: 32 * 1024 * 1024 }, version: ogV2 },
      ],
    };

    const sumV1: SecurityScanSummary = {
      id: 'scan-sec18f-switch-v1',
      status: 'completed',
      trigger: 'manual',
      created_at: '2026-11-01T09:00:00Z',
      started_at: '2026-11-01T09:00:00Z',
      finished_at: '2026-11-01T09:00:06Z',
      count: 1,
      truncated: false,
      engine: v1Ver,
      metrics: { wall_ms: 380, peak_cpu_percent: 14, peak_rss_bytes: 56 * 1024 * 1024 },
      error: null,
      skipped: [],
      scanned_roots: [alphaRoot],
      engines: [
        { name: 'trivy', mode: 'full', metrics: { wall_ms: 200, peak_cpu_percent: 12, peak_rss_bytes: 48 * 1024 * 1024 }, version: v1Ver },
        { name: 'opengrep', mode: 'full', metrics: { wall_ms: 140, peak_cpu_percent: 9, peak_rss_bytes: 32 * 1024 * 1024 }, version: ogV1 },
      ],
    };

    const detailV2 = makeDetail(sumV2, [findingV2], true);
    const detailV1 = makeDetail(sumV1, [{ ...findingV2, fingerprint: 'sec18f-switch-v1-1' }], false);

    let slowV1: { seen: boolean; fulfilled: boolean; release?: () => void } | null = null;

    await page.route(`**/api/v1/ide/projects/${encodeURIComponent(PROJECT_ID)}/security**`, async (route) => {
      const url = route.request().url();
      if (url.includes('/dast')) {
        await route.fulfill({ json: { candidates: [], confirmed: null, scheduled_active: null } });
        return;
      }
      if (url.includes('/scans/scan-sec18f-switch-v1')) {
        if (slowV1 && !slowV1.seen) {
          slowV1.seen = true;
          await new Promise<void>((resolve) => { slowV1!.release = resolve; });
          await route.fulfill({ json: detailV1 });
          slowV1.fulfilled = true;
          return;
        }
        await route.fulfill({ json: detailV1 });
        return;
      }
      if (url.includes('/scans/scan-sec18f-switch-v2')) {
        await route.fulfill({ json: detailV2 });
        return;
      }
      const overview: ProjectScans = {
        settings: makeSettings(),
        schedule: null,
        engine: v2Ver,
        opengrep: ogV2,
        nuclei: null,
        roots: [alphaRoot],
        scans: [sumV2, sumV1],
        baseline: null,
        latest_detail: detailV2,
      };
      await route.fulfill({ json: overview });
    });

    try {
      await openProjectSecurity(page, alphaRoot);
      const panel = page.getByTestId('ide-security-page');
      const summary = panel.getByTestId('security-scan-summary');
      const reportSelect = panel.getByLabel('Report', { exact: true });

      // 1. Verify v2 per-report metadata inside summary + skipped note
      await expect(summary).toContainText('Partial coverage');
      await expect(summary).toContainText('Truncated');
      await expect(panel).toContainText('Gitleaks skipped: Offline rule bundle unavailable');
      await summary.locator('.sec-scope-summary').click();
      await expect(summary).toContainText('0.60.0');
      await expect(summary).toContainText('1.0.0');
      await expect(summary).toContainText('cached');
      await expect(summary).toContainText('This report is truncated. Counts may be incomplete.');

      // Attach a synthetic local coverage JSON to v2 and confirm it loads
      const coverage = summary.getByTestId('saved-coverage');
      await coverage.locator('input[type="file"]').setInputFiles({
        name: 'v2-coverage.json',
        mimeType: 'application/json',
        buffer: Buffer.from(JSON.stringify({
          version: 1,
          report: 'scan-sec18f-switch-v2',
          rows: [{
            repository: alphaRoot,
            language: 'go',
            family: 'sca',
            producer: 'trivy',
            version: '0.60.0',
            status: 'complete',
            findings: 1,
          }],
        })),
      });
      await expect(coverage).toContainText('From your file · 1 of 1 listed checks complete.');

      // 2. Switch v2 -> v1 and assert all v2-only per-report metadata and local coverage clear
      await reportSelect.selectOption('scan-sec18f-switch-v1');
      await expect(summary).toBeVisible();
      await expect(summary).not.toContainText('Partial coverage');
      await expect(summary).not.toContainText('Truncated');
      await expect(panel).not.toContainText('Gitleaks skipped: Offline rule bundle unavailable');
      await summary.locator('.sec-scope-summary').click();
      await expect(summary).toContainText('0.54.0');
      await expect(summary).toContainText('0.9.1');
      await expect(summary).not.toContainText('0.60.0');
      await expect(summary).not.toContainText('1.0.0');
      await expect(summary).not.toContainText('cached');
      await expect(summary).not.toContainText('This report is truncated. Counts may be incomplete.');
      await expect(coverage).not.toContainText('From your file');
      await expect(coverage).toContainText('Per-language coverage is unrecorded.');

      // 3. Switch back v1 -> v2, then trigger a delayed v1 reply superseded by v2
      await reportSelect.selectOption('scan-sec18f-switch-v2');
      await expect(summary).toContainText('Partial coverage');
      await expect(summary).toContainText('Truncated');

      slowV1 = { seen: false, fulfilled: false };
      await reportSelect.selectOption('scan-sec18f-switch-v1');
      await expect.poll(() => slowV1?.seen).toBe(true);
      await reportSelect.selectOption('scan-sec18f-switch-v2');
      await expect(summary).toContainText('Partial coverage');
      await expect(summary).toContainText('Truncated');
      const staleRes = page.waitForResponse((r) => r.url().includes('/scans/scan-sec18f-switch-v1'));
      slowV1.release?.();
      await staleRes;
      await expect.poll(() => slowV1?.fulfilled).toBe(true);
      await page.evaluate(() => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve))));
      await expect(reportSelect).toHaveValue('scan-sec18f-switch-v2');
      await expect(summary).toContainText('Partial coverage');
      await expect(summary).toContainText('Truncated');
      await expect(panel).toContainText('Gitleaks skipped: Offline rule bundle unavailable');
      await summary.locator('.sec-scope-summary').click();
      await expect(summary).toContainText('0.60.0');
      await expect(summary).toContainText('1.0.0');
      await expect(summary).toContainText('cached');
      await expect(summary).not.toContainText('0.54.0');
      await expect(summary).not.toContainText('0.9.1');

      expect(writes).toEqual([]);
      expect(errors, errors.join('\n')).toEqual([]);
    } finally {
      slowV1?.release?.();
    }
  });
});
