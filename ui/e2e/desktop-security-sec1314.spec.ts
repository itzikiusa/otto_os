import { test, expect, type Page } from '@playwright/test';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { readFile } from 'node:fs/promises';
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
const PROJECT_ID = `proj-sec1314-${stamp}`;
const PROJECT_NAME = `Offline Sample ${stamp}`;
const SCAN_ID = 'scan-offline-sec1314';

let baseDir = '';
let alphaRoot = '';
let betaRoot = '';

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

async function installOfflineReport(
  page: Page,
  findings: SecurityFinding[],
  opts?: {
    scannedRoots?: string[];
    onExportUrl?: (url: string) => void;
  },
) {
  const roots = [alphaRoot, betaRoot];
  const now = '2026-12-01T10:00:00Z';
  const scanSummary: SecurityScanSummary = {
    id: SCAN_ID,
    status: 'completed',
    created_at: now,
    started_at: now,
    finished_at: '2026-12-01T10:00:12Z',
    engine: { version: '0.60.0', updated_at: now, checked_at: now },
    metrics: { wall_ms: 1200, peak_cpu_percent: 10, peak_rss_bytes: 32 * 1024 * 1024 },
    error: null,
    count: findings.length,
    engines: [
      {
        name: 'opengrep',
        version: { version: '1.0.0', updated_at: now, checked_at: now },
        metrics: { wall_ms: 600, peak_cpu_percent: 10, peak_rss_bytes: 16 * 1024 * 1024 },
        mode: 'full',
      },
      {
        name: 'gitleaks',
        version: { version: '8.24.0', updated_at: now, checked_at: now },
        metrics: { wall_ms: 400, peak_cpu_percent: 8, peak_rss_bytes: 12 * 1024 * 1024 },
        mode: 'full',
      },
    ],
    trigger: 'manual',
    skipped: [],
    scanned_roots: opts?.scannedRoots ?? roots,
  };

  const overview: ProjectScans = {
    settings: {
      checks: ['vulnerability', 'secret', 'misconfiguration', 'license', 'sast'],
      excludes: [],
      parallelism: 2,
      memory_mib: 1024,
      timeout_secs: 300,
      include_tests: true,
      excluded_roots: [],
      root_excludes: {},
    },
    engine: scanSummary.engine,
    opengrep: scanSummary.engines[0].version,
    gitleaks: scanSummary.engines[1].version,
    nuclei: null,
    scans: [scanSummary],
    schedule: null,
    baseline: null,
    roots,
  };

  const detail: SecurityScanDetail = {
    scan: scanSummary,
    findings,
    annotations: { existing: [], baseline: [], suppressions: {}, in_progress: {} },
    finding_count: findings.length,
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
    if (sub === `scans/${SCAN_ID}`) return route.fulfill({ json: detail });
    if (sub === `scans/${SCAN_ID}/report`) {
      opts?.onExportUrl?.(route.request().url());
      return route.fulfill({
        json: {
          scan_id: SCAN_ID,
          total_findings: findings.length,
          findings: findings.map(f => ({ fingerprint: f.fingerprint, severity: f.severity })),
        },
      });
    }
    if (sub === `scans/${SCAN_ID}/review-status`) {
      opts?.onExportUrl?.(route.request().url());
      return route.fulfill({
        json: {
          total: findings.length,
          open: findings.length,
          in_progress: 0,
          not_relevant: 0,
          false_positives: 0,
          skipped_engines: 0,
          truncated: false,
          scope_changed: false,
        },
      });
    }
    if (sub === 'dast') return route.fulfill({ json: passive });
    if (sub === 'edge') return route.fulfill({ json: edge });
    return route.continue();
  });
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

test.describe('SEC13 & SEC14 offline saved sample report UX', () => {
  test.beforeAll(async () => {
    baseDir = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-sec1314-')));
    alphaRoot = join(baseDir, 'alpha-service');
    betaRoot = join(baseDir, 'beta-service');
    mkdirSync(join(alphaRoot, 'src'), { recursive: true });
    mkdirSync(join(betaRoot, 'src'), { recursive: true });

    writeFileSync(join(alphaRoot, 'README.md'), '# alpha-service\n');
    writeFileSync(join(betaRoot, 'README.md'), '# beta-service\n');
    writeFileSync(
      join(alphaRoot, 'src', 'handler.ts'),
      'export const svc = "alpha";\nexport function runAlpha() {\n  const alphaMarker = "ALPHA_VALID_LINE_3";\n  return alphaMarker;\n}\n',
    );
    writeFileSync(
      join(betaRoot, 'src', 'handler.ts'),
      'export const svc = "beta";\nexport function runBeta() {\n  const betaMarker = "BETA_VALID_LINE_3";\n  return betaMarker;\n}\n',
    );
    writeFileSync(join(alphaRoot, 'src', 'short.ts'), 'export const onlyOneLine = true;\n');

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

  test('SEC13: missing, renamed, deleted, historical, permission-limited and multi-root locations stay readable and Back restores exact occurrence', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    const writes: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('request', (req) => {
      if (req.url().includes('/security/') && req.method() !== 'GET') writes.push(`${req.method()} ${req.url()}`);
    });

    const removedRoot = join(baseDir, 'removed-gamma-service');
    const findings: SecurityFinding[] = [
      {
        fingerprint: 'sec13-hist',
        engine: 'gitleaks',
        check: 'secret',
        severity: 'high',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'legacy/old_config.env',
        line: 8,
        rule: 'sample-history-token',
        title: 'Sample historical token reference',
        description: "Gitleaks rule 'sample-history-token' detected a potential secret in git history (commit 9f4c2a1b). Secret values are redacted and never persisted.",
        fix: '',
      },
      {
        fingerprint: 'sec13-renamed',
        engine: 'sarif',
        sarif_source: { name: 'SampleTool', version: '1.0', start_column: 4 },
        check: 'license',
        severity: 'medium',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'src/moved_file.ts',
        line: 12,
        rule: 'SAMPLE-RENAMED',
        title: 'Renamed or deleted file example',
        description: 'Sample metadata for a file renamed after the report was saved.',
        fix: '',
      },
      {
        fingerprint: 'sec13-forbidden',
        engine: 'sarif',
        sarif_source: { name: 'SampleTool', version: '1.0', start_column: 2 },
        check: 'misconfiguration',
        severity: 'medium',
        relevance: 'applicable',
        root: betaRoot,
        path: 'private/restricted.ts',
        line: 4,
        rule: 'SAMPLE-FORBIDDEN',
        title: 'Permission-limited location example',
        description: 'Sample metadata for a restricted file path.',
        fix: '',
      },
      {
        fingerprint: 'sec13-range',
        engine: 'sarif',
        sarif_source: { name: 'SampleTool', version: '1.0', start_column: 3 },
        check: 'misconfiguration',
        severity: 'low',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'src/short.ts',
        line: 9,
        rule: 'SAMPLE-RANGE',
        title: 'Out-of-range position example',
        description: 'Sample metadata whose line is past the current file length.',
        fix: '',
      },
      {
        fingerprint: 'sec13-removed-root',
        engine: 'opengrep',
        check: 'sast',
        severity: 'medium',
        relevance: 'applicable',
        root: removedRoot,
        path: 'src/handler.ts',
        line: 3,
        rule: 'SAMPLE-REMOVED-ROOT',
        title: 'Removed repository example',
        description: 'Sample metadata referencing a repository no longer in the project.',
        fix: '',
      },
      {
        fingerprint: 'sec13-valid-alpha',
        engine: 'sarif',
        sarif_source: { name: 'SampleTool', start_column: 5 },
        check: 'sast',
        severity: 'critical',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'src/handler.ts',
        line: 3,
        rule: 'SAMPLE-MULTI-ROOT',
        title: 'Multi-root valid location example',
        description: 'Shared path present in both alpha-service and beta-service.',
        fix: 'Review handler validation.',
      },
      {
        fingerprint: 'sec13-valid-beta',
        engine: 'sarif',
        sarif_source: { name: 'SampleTool', start_column: 5 },
        check: 'sast',
        severity: 'critical',
        relevance: 'applicable',
        root: betaRoot,
        path: 'src/handler.ts',
        line: 3,
        rule: 'SAMPLE-MULTI-ROOT',
        title: 'Multi-root valid location example',
        description: 'Shared path present in both alpha-service and beta-service.',
        fix: 'Review handler validation.',
      },
    ];

    await installOfflineReport(page, findings, { scannedRoots: [alphaRoot, betaRoot, removedRoot] });

    const fsReads: string[] = [];
    await page.route('**/api/v1/ide/fs/file?*', (route) => {
      const target = new URL(route.request().url()).searchParams.get('path') ?? '';
      if (target.endsWith('legacy/old_config.env') || target.endsWith('src/moved_file.ts')) {
        fsReads.push(target);
        return route.fulfill({ status: 404, json: { message: 'File not found' } });
      }
      if (target.endsWith('private/restricted.ts')) {
        fsReads.push(target);
        return route.fulfill({ status: 403, json: { message: 'Permission denied' } });
      }
      if (target.endsWith('src/handler.ts')) {
        fsReads.push(target);
      }
      return route.fallback();
    });

    await openProjectSecurity(page);
    const panel = page.getByTestId('ide-security-page');
    const groups = panel.getByTestId('security-finding-group');
    await expect(groups).toHaveCount(6);

    // 1) Historical finding shows revision, file, line, clearly labelled current-checkout actions, and stays open on 404
    const histGroup = groups.filter({ hasText: 'Sample historical token reference' });
    await histGroup.locator('.sec-row-toggle').click();
    await expect(histGroup).toContainText('Git history');
    await expect(histGroup).toContainText('9f4c2a1b');
    await expect(histGroup).toContainText('legacy/old_config.env:8');
    await expect(histGroup.getByRole('button', { name: 'View current code', exact: true })).toBeVisible();
    await expect(histGroup.getByRole('button', { name: 'Open current file in IDE', exact: true })).toBeVisible();
    await expect(histGroup.getByRole('button', { name: 'Open in IDE', exact: true })).toHaveCount(0);
    await histGroup.getByRole('button', { name: 'Open current file in IDE', exact: true }).click();
    const histSnippet = histGroup.getByTestId('security-code-snippet');
    await expect(histSnippet).toContainText(/current checkout/i);
    await expect(histSnippet).toContainText('9f4c2a1b');
    await expect(histSnippet).toContainText(/renamed or removed/i);
    await expect(histSnippet.getByRole('button', { name: 'Retry', exact: true })).toBeVisible();
    await expect(page).toHaveURL(/#\/ide\/security$/);

    // 2) Renamed/deleted file (404) keeps report open & readable with Retry
    const renamedGroup = groups.filter({ hasText: 'Renamed or deleted file example' });
    await renamedGroup.locator('.sec-row-toggle').click();
    await expect(renamedGroup.locator('.sec-location')).toContainText('src/moved_file.ts:12:4');
    await renamedGroup.locator('.sec-location').click();
    await expect(renamedGroup.getByTestId('load-error')).toContainText(/moved, been renamed or been deleted/i);
    await expect(renamedGroup).toContainText('Sample metadata for a file renamed after the report was saved.');
    await expect(page).toHaveURL(/#\/ide\/security$/);

    // 3) Permission-limited file (403) keeps report open & readable with Retry
    const forbiddenGroup = groups.filter({ hasText: 'Permission-limited location example' });
    await forbiddenGroup.locator('.sec-row-toggle').click();
    await forbiddenGroup.locator('.sec-location').click();
    await expect(forbiddenGroup.getByTestId('load-error')).toContainText(/permission/i);
    await expect(forbiddenGroup).toContainText('Sample metadata for a restricted file path.');

    // 4) Out-of-range line/col keeps report open & explains position unavailable
    const rangeGroup = groups.filter({ hasText: 'Out-of-range position example' });
    await rangeGroup.locator('.sec-row-toggle').click();
    await rangeGroup.locator('.sec-location').click();
    await expect(rangeGroup.getByTestId('load-error')).toContainText(/reported position is unavailable/i);

    // 5) Removed repo root never opens same relative path from alpha-service or beta-service
    const readsBeforeRemoved = fsReads.length;
    const removedGroup = groups.filter({ hasText: 'Removed repository example' });
    await removedGroup.locator('.sec-row-toggle').click();
    await removedGroup.locator('.sec-location').click();
    await expect(removedGroup.getByTestId('load-error')).toContainText(/no longer in the project/i);
    expect(fsReads.length).toBe(readsBeforeRemoved);

    await taskEvidence(page, 'sec13-unavailable-locations', true);

    // 6) Multi-root valid occurrence: open beta-service occurrence -> opens exact beta file -> Back restores exact occurrence
    const multiGroup = groups.filter({ hasText: 'Multi-root valid location example' });
    await multiGroup.locator('.sec-row-toggle').click();
    const betaOcc = multiGroup.locator('.sec-occ').filter({ hasText: 'beta-service' });
    await expect(betaOcc.locator('.sec-location')).toContainText('src/handler.ts:3:5');
    await betaOcc.locator('.sec-location').click();
    await expect(panel).toBeHidden({ timeout: 15_000 });
    await expect(page.locator('.cm-content').filter({ hasText: 'BETA_VALID_LINE_3' }).first()).toBeVisible({ timeout: 15_000 });
    await expect(page.locator('.cm-content').filter({ hasText: 'ALPHA_VALID_LINE_3' })).toHaveCount(0);

    // Return via Back button -> restores #/ide/security, expanded group, and exact beta-service occurrence focus
    await page.getByRole('button', { name: 'Go back' }).click();
    await expect(panel).toBeVisible({ timeout: 20_000 });
    await expect(page).toHaveURL(/#\/ide\/security$/);
    const restoredMulti = panel.getByTestId('security-finding-group').filter({ hasText: 'Multi-root valid location example' });
    const restoredBetaLoc = restoredMulti.locator('.sec-occ').filter({ hasText: 'beta-service' }).locator('.sec-location');
    await expect(restoredBetaLoc).toBeVisible({ timeout: 15_000 });
    await expect(restoredBetaLoc).toBeFocused();

    await expectNoHorizontalOverflow(page);
    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  });

  test('SEC14: filter visibility, hidden severities, Needs review, Secrets shortcut, Back navigation, Reset and complete exports', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    const writes: string[] = [];
    const exportUrls: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('request', (req) => {
      if (req.url().includes('/security/') && req.method() !== 'GET') writes.push(`${req.method()} ${req.url()}`);
    });

    const findings: SecurityFinding[] = [
      {
        fingerprint: 'sec14-crit-flow',
        engine: 'opengrep',
        check: 'sast',
        severity: 'critical',
        relevance: 'applicable',
        reachability: { state: 'flow_reported', steps: [], truncated: false },
        root: alphaRoot,
        path: 'src/handler.ts',
        line: 3,
        rule: 'SEC14-CRIT',
        title: 'Critical traced source finding',
        description: 'Synthetic critical finding.',
        fix: 'Validate input.',
      },
      {
        fingerprint: 'sec14-high-gap',
        engine: 'opengrep',
        check: 'sast',
        severity: 'high',
        relevance: 'applicable',
        reachability: null,
        root: alphaRoot,
        path: 'src/handler.ts',
        line: 2,
        rule: 'SEC14-GAP-SAST',
        title: 'High unassessed source gap',
        description: 'Synthetic finding missing flow evidence.',
        fix: '',
      },
      {
        fingerprint: 'sec14-med-dep',
        engine: 'trivy',
        check: 'vulnerability',
        severity: 'medium',
        relevance: 'applicable',
        reachability: { state: 'dependency_only', steps: [], truncated: false },
        root: betaRoot,
        path: 'go.mod',
        line: 1,
        rule: 'SEC14-MED-DEP',
        title: 'Medium dependency-only finding',
        description: 'Synthetic dependency-only finding.',
        fix: '',
        package_name: 'example.invalid/lib',
        installed_version: '1.0.0',
        fixed_version: '1.0.1',
      },
      {
        fingerprint: 'sec14-low-lic',
        engine: 'trivy',
        check: 'license',
        severity: 'low',
        relevance: 'applicable',
        root: betaRoot,
        path: 'README.md',
        line: 1,
        rule: 'SEC14-LOW-LIC',
        title: 'Low license review note',
        description: 'Synthetic low severity item.',
        fix: '',
      },
      {
        fingerprint: 'sec14-low-mit',
        engine: 'trivy',
        check: 'vulnerability',
        severity: 'low',
        relevance: 'runtime_mitigated',
        reachability: { state: 'no_call_found', steps: [], truncated: false },
        mitigation_reason: 'Mitigated by sample runtime.',
        root: alphaRoot,
        path: 'go.mod',
        line: 1,
        rule: 'SEC14-MIT',
        title: 'Mitigated runtime advisory',
        description: 'Synthetic mitigated finding.',
        fix: '',
      },
      {
        fingerprint: 'sec14-secret-1',
        engine: 'gitleaks',
        check: 'secret',
        severity: 'high',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'src/handler.ts',
        line: 1,
        rule: 'SEC14-SECRET-1',
        title: 'Synthetic secret example one',
        description: 'Redacted sample metadata.',
        fix: '',
      },
      {
        fingerprint: 'sec14-secret-2',
        engine: 'gitleaks',
        check: 'secret',
        severity: 'high',
        relevance: 'applicable',
        root: betaRoot,
        path: 'src/handler.ts',
        line: 1,
        rule: 'SEC14-SECRET-2',
        title: 'Synthetic secret example two',
        description: 'Redacted sample metadata.',
        fix: '',
      },
    ];

    await installOfflineReport(page, findings, {
      onExportUrl: (u) => exportUrls.push(u),
    });

    await openProjectSecurity(page);
    const panel = page.getByTestId('ide-security-page');
    const rows = panel.getByTestId('security-finding-group');

    // 1) Initial view: 6 actionable rows, 1 hidden by relevance with Show all
    await expect(rows).toHaveCount(6);
    await expect(panel).toContainText('6 actionable · 1 hidden');

    // 2) Needs review -> Secrets shortcut replaces incompatible reachability filter automatically
    await panel.getByRole('button', { name: 'Review gaps (2)' }).click();
    const needsReviewChip = panel.getByRole('button', { name: 'Remove filter Needs review' });
    await expect(needsReviewChip).toBeVisible();
    await expect(rows).toHaveCount(2);
    await panel.getByRole('button', { name: 'Secrets (2)', exact: true }).click();
    await expect(needsReviewChip).toHaveCount(0);
    await expect(rows).toHaveCount(2);
    await expect(rows.filter({ hasText: 'Synthetic secret example' })).toHaveCount(2);
    // Clear Secrets category chip back to All
    await panel.getByRole('button', { name: 'Remove filter Category: Secrets' }).click();
    await expect(rows).toHaveCount(7); // relevance was set to 'all' by Review gaps

    // 3) Search + Grouping + Hide non-actionable back to Actionable
    await panel.getByRole('button', { name: /Hide 1 non-actionable/ }).click();
    await expect(rows).toHaveCount(6);
    const search = panel.getByLabel('Search findings');
    await search.fill('beta-service');
    await expect(rows).toHaveCount(3);
    const groupSelect = panel.getByLabel('Group findings by');
    await groupSelect.selectOption('repo');
    await expect(rows).toHaveCount(1);
    await groupSelect.selectOption('issue');
    await panel.getByRole('button', { name: 'Clear search', exact: true }).click();
    await expect(rows).toHaveCount(6);

    // 4) Select all displayed -> hide Low & Medium -> hidden rows dropped from selection & cannot be re-selected
    await rows.first().getByRole('checkbox').check();
    await panel.getByRole('button', { name: 'Select displayed groups' }).click();
    await expect(panel).toContainText('6 findings selected');

    const filtersToggle = panel.getByRole('button', { name: /^Filters/ });
    await filtersToggle.click();
    await panel.getByRole('checkbox', { name: 'Hide Low', exact: true }).check();
    await panel.getByRole('checkbox', { name: 'Hide Medium', exact: true }).check();
    await filtersToggle.click();

    await expect(rows).toHaveCount(4);
    await expect(panel).toContainText('4 findings selected');
    await expect(panel).not.toContainText('outside displayed groups');
    await panel.getByRole('button', { name: 'Select displayed groups' }).click();
    await expect(panel).toContainText('4 findings selected');
    await panel.getByRole('button', { name: 'Clear selection' }).click();

    // Hidden counts & removable chips clearly surfaced
    const counts = panel.getByTestId('security-report-counts');
    await expect(counts).toContainText('hidden by severity');
    await expect(counts).toContainText('Summary totals include hidden levels');
    await expect(panel.getByRole('button', { name: 'Remove filter Hidden Low' })).toBeVisible();
    await expect(panel.getByRole('button', { name: 'Remove filter Hidden Medium' })).toBeVisible();

    await taskEvidence(page, 'sec14-hidden-severities', true);

    // 5) Navigating Back to IDE -> browser Go back preserves hidden severities & active filters
    await page.getByRole('button', { name: 'Back to IDE' }).click();
    await expect(panel).toBeHidden({ timeout: 15_000 });
    await page.getByRole('button', { name: 'Go back' }).click();
    await expect(panel).toBeVisible({ timeout: 20_000 });
    await expect(rows).toHaveCount(4);
    await expect(panel.getByRole('button', { name: 'Remove filter Hidden Low' })).toBeVisible();
    await expect(panel.getByRole('button', { name: 'Remove filter Hidden Medium' })).toBeVisible();

    // Reload also preserves hidden severities per project
    await page.waitForLoadState('networkidle');
    await page.reload();
    await expect(panel).toBeVisible({ timeout: 20_000 });
    await expect(rows).toHaveCount(4);
    await expect(panel.getByRole('button', { name: 'Remove filter Hidden Low' })).toBeVisible();

    // 6) Export totals stay complete regardless of active hidden severities + category filter
    await panel.getByRole('button', { name: 'Secrets (2)', exact: true }).click();
    await expect(rows).toHaveCount(2);
    const moreBtn = page.getByRole('button', { name: 'More actions', exact: true }).first();
    await moreBtn.click();
    const jsonDownloadPromise = page.waitForEvent('download');
    await page.getByRole('menuitem', { name: 'Export report (JSON)' }).click();
    const jsonDownload = await jsonDownloadPromise;
    const jsonPayload = JSON.parse(await readFile((await jsonDownload.path())!, 'utf8'));
    expect(jsonPayload.total_findings).toBe(7);

    await moreBtn.click();
    const statusDownloadPromise = page.waitForEvent('download');
    await page.getByRole('menuitem', { name: 'Export review counts (JSON)' }).click();
    const statusDownload = await statusDownloadPromise;
    const statusPayload = JSON.parse(await readFile((await statusDownload.path())!, 'utf8'));
    expect(statusPayload.total).toBe(7);
    expect(exportUrls.every((u) => !u.includes('hidden') && !u.includes('severity') && !u.includes('secret'))).toBe(true);

    // 7) Reset clears hidden severities + category filter cleanly and persists across reload
    await panel.getByRole('button', { name: 'Reset', exact: true }).click();
    await expect(rows).toHaveCount(6);
    await expect(panel.getByRole('button', { name: /^Remove filter Hidden/ })).toHaveCount(0);
    await page.waitForLoadState('networkidle');
    await page.reload();
    await expect(rows).toHaveCount(6);
    await expect(panel.getByRole('button', { name: /^Remove filter Hidden/ })).toHaveCount(0);

    await expectNoHorizontalOverflow(page);
    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  });
});
