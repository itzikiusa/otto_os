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
const PROJECT_ID = `proj-sec9-${stamp}`;
const PROJECT_NAME = `Offline Reachability ${stamp}`;
const SCAN_ID = 'scan-offline-sec9';

let baseDir = '';
let alphaRoot = '';
let betaRoot = '';

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

async function installOfflineReport(page: Page, findings: SecurityFinding[]) {
  const roots = [alphaRoot, betaRoot];
  const now = '2026-12-01T10:00:00Z';
  const scanSummary: SecurityScanSummary = {
    id: SCAN_ID,
    status: 'completed',
    created_at: now,
    started_at: now,
    finished_at: '2026-12-01T10:00:11Z',
    engine: { version: '0.60.0', updated_at: now, checked_at: now },
    metrics: { wall_ms: 1100, peak_cpu_percent: 10, peak_rss_bytes: 32 * 1024 * 1024 },
    error: null,
    count: findings.length,
    engines: [
      {
        name: 'govulncheck',
        version: { version: '1.1.4', updated_at: now, checked_at: now },
        metrics: { wall_ms: 400, peak_cpu_percent: 8, peak_rss_bytes: 12 * 1024 * 1024 },
        mode: 'full',
      },
      {
        name: 'opengrep',
        version: { version: '1.0.0', updated_at: now, checked_at: now },
        metrics: { wall_ms: 400, peak_cpu_percent: 8, peak_rss_bytes: 12 * 1024 * 1024 },
        mode: 'full',
      },
      {
        name: 'gitleaks',
        version: { version: '8.24.0', updated_at: now, checked_at: now },
        metrics: { wall_ms: 300, peak_cpu_percent: 5, peak_rss_bytes: 8 * 1024 * 1024 },
        mode: 'full',
      },
    ],
    trigger: 'manual',
    skipped: [
      {
        engine: 'govulncheck',
        failed: true,
        reason: 'govulncheck failed on alpha-service: missing go.sum entry for module providing package example.invalid/mod',
      },
    ],
    scanned_roots: roots,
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
    opengrep: scanSummary.engines[1].version,
    gitleaks: scanSummary.engines[2].version,
    govulncheck: scanSummary.engines[0].version,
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

test.describe('SEC9 offline reachability reconciliation and review gaps', () => {
  test.beforeAll(async () => {
    baseDir = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-sec9-')));
    alphaRoot = join(baseDir, 'alpha-service');
    betaRoot = join(baseDir, 'beta-service');
    mkdirSync(join(alphaRoot, 'src'), { recursive: true });
    mkdirSync(join(betaRoot, 'src'), { recursive: true });
    writeFileSync(join(alphaRoot, 'README.md'), '# alpha-service\n');
    writeFileSync(join(betaRoot, 'README.md'), '# beta-service\n');
    writeFileSync(join(alphaRoot, 'go.mod'), 'module example.invalid/alpha\n\ngo 1.24.0\n');
    writeFileSync(join(alphaRoot, 'src', 'main.go'), 'package main\nfunc main() {}\n');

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

  test('SEC9: mixed dependencies, source rows and secrets reconcile reachability denominator, build gaps, review queue and safety caveats', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    const writes: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('request', (req) => {
      if (req.url().includes('/security/') && req.method() !== 'GET') writes.push(`${req.method()} ${req.url()}`);
    });

    // 9 findings total: 4 SCA + 3 SAST = 7 reachability-eligible (3 assessed, 4 needing review), plus 2 Secrets (excluded from reachability denominator)
    const findings: SecurityFinding[] = [
      // 1) SCA: called (assessed)
      {
        fingerprint: 'sec9-sca-called',
        engine: 'govulncheck',
        check: 'vulnerability',
        severity: 'critical',
        relevance: 'applicable',
        reachability: { state: 'called', steps: [{ root_index: 0, path: 'src/main.go', line: 2, symbol: 'main' }], truncated: false },
        root: alphaRoot,
        path: 'go.mod',
        line: 1,
        rule: 'GO-2026-9001',
        package_name: 'example.invalid/auth',
        installed_version: 'v1.0.0',
        fixed_version: 'v1.0.1',
        title: 'Called Go vulnerability',
        description: 'Synthetic called symbol.',
        fix: '',
      },
      // 2) SCA: no_call_found (assessed, with downgrade caveat)
      {
        fingerprint: 'sec9-sca-nocall',
        engine: 'govulncheck',
        check: 'vulnerability',
        severity: 'low',
        original_severity: 'high',
        relevance: 'applicable',
        reachability: { state: 'no_call_found', steps: [], truncated: false },
        root: betaRoot,
        path: 'go.mod',
        line: 1,
        rule: 'GO-2026-9002',
        package_name: 'example.invalid/net',
        installed_version: 'v2.0.0',
        fixed_version: 'v2.0.2',
        title: 'No call in recorded build',
        description: 'Synthetic uncalled package.',
        fix: '',
      },
      // 3) SCA: dependency_only on go.mod (gap #1)
      {
        fingerprint: 'sec9-sca-deponly',
        engine: 'trivy',
        check: 'vulnerability',
        severity: 'medium',
        relevance: 'applicable',
        reachability: { state: 'dependency_only', steps: [], truncated: false },
        root: alphaRoot,
        path: 'go.mod',
        line: 1,
        rule: 'CVE-2026-9003',
        package_name: 'example.invalid/mod',
        installed_version: 'v1.2.0',
        fixed_version: 'v1.2.1',
        title: 'Module-only dependency match',
        description: 'Synthetic module declaration.',
        fix: '',
      },
      // 4) SCA: unassessed package+version (gap #2)
      {
        fingerprint: 'sec9-sca-unassessed',
        engine: 'trivy',
        check: 'vulnerability',
        severity: 'medium',
        relevance: 'applicable',
        reachability: null,
        root: betaRoot,
        path: 'go.mod',
        line: 1,
        rule: 'CVE-2026-9004',
        package_name: 'example.invalid/xml',
        installed_version: 'v0.9.0',
        fixed_version: 'v0.9.1',
        title: 'Package match without call evidence',
        description: 'Synthetic unassessed dependency.',
        fix: '',
      },
      // 5) SAST: complete flow_reported (assessed)
      {
        fingerprint: 'sec9-sast-flow',
        engine: 'opengrep',
        check: 'sast',
        severity: 'high',
        relevance: 'applicable',
        reachability: { state: 'flow_reported', steps: [{ root_index: 0, path: 'src/main.go', line: 2, symbol: 'handle' }], truncated: false },
        root: alphaRoot,
        path: 'src/main.go',
        line: 2,
        rule: 'SEC9-FLOW-COMPLETE',
        title: 'Complete reported source flow',
        description: 'Synthetic complete flow.',
        fix: 'Validate input.',
      },
      // 6) SAST: partial truncated flow (gap #3)
      {
        fingerprint: 'sec9-sast-partial',
        engine: 'opengrep',
        check: 'sast',
        severity: 'high',
        relevance: 'applicable',
        reachability: { state: 'flow_reported', steps: [{ root_index: 0, path: 'src/main.go', line: 1, symbol: 'entry' }], truncated: true },
        root: alphaRoot,
        path: 'src/main.go',
        line: 1,
        rule: 'SEC9-FLOW-PARTIAL',
        title: 'Partial truncated source flow',
        description: 'Synthetic truncated flow.',
        fix: '',
      },
      // 7) SAST: unassessed source location (gap #4)
      {
        fingerprint: 'sec9-sast-unassessed',
        engine: 'opengrep',
        check: 'sast',
        severity: 'medium',
        relevance: 'applicable',
        reachability: null,
        root: betaRoot,
        path: 'src/main.go',
        line: 2,
        rule: 'SEC9-SAST-LOC',
        title: 'Source location without flow trace',
        description: 'Synthetic source location match.',
        fix: '',
      },
      // 8 & 9) Secrets: excluded from reachability denominator (7, not 9)
      {
        fingerprint: 'sec9-secret-1',
        engine: 'gitleaks',
        check: 'secret',
        severity: 'high',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'README.md',
        line: 1,
        rule: 'SEC9-SECRET-1',
        title: 'Synthetic secret row one',
        description: 'Redacted fixture.',
        fix: '',
      },
      {
        fingerprint: 'sec9-secret-2',
        engine: 'gitleaks',
        check: 'secret',
        severity: 'high',
        relevance: 'applicable',
        root: betaRoot,
        path: 'README.md',
        line: 1,
        rule: 'SEC9-SECRET-2',
        title: 'Synthetic secret row two',
        description: 'Redacted fixture.',
        fix: '',
      },
    ];

    await installOfflineReport(page, findings);
    await openProjectSecurity(page);

    const panel = page.getByTestId('ide-security-page');
    const summary = panel.getByTestId('security-scan-summary');
    const rows = panel.getByTestId('security-finding-group');

    // 1) Total findings = 9, but reachability denominator is strictly 7 (4 SCA + 3 SAST; 2 Secrets excluded)
    await expect(rows).toHaveCount(9);
    await expect(summary).toContainText('Reachability assessed for 3 of 7');
    // Only the coverage disclosure carries saved package-loader diagnostics.
    const scope = summary.locator('.sec-scope-summary');
    await expect(scope).toContainText('Partial coverage');
    await expect(summary).not.toContainText('Go package loading failed');
    await expect(panel.getByText(/Go coverage incomplete/)).toBeHidden();
    await expect(panel.locator('.coverage-gap')).toHaveCount(0);
    await scope.click();
    await expect(summary.locator('.go-note')).toContainText('Go coverage incomplete · alpha-service');
    await expect(summary.locator('.go-note')).toContainText('missing from go.sum');
    await expect(rows).toHaveCount(9);
    await scope.click();

    // 3) Expand Reachability evidence breakdown and verify exact counts
    const evidence = summary.locator('details.evidence');
    await expect(evidence).toContainText('1 called · 2 flows · 1 with no call in build · 1 dependency only · 2 without call or flow evidence');
    await evidence.locator('summary').click();
    await expect(evidence.getByRole('button', { name: 'Partial trace · 1' })).toBeVisible();

    // 4) Check "no_call_found" explicitly warns it is NOT an assurance of safety
    const noCallRow = rows.filter({ hasText: 'No call in recorded build' });
    await noCallRow.locator('.sec-row-toggle').click();
    await noCallRow.locator('.reach summary').click();
    await expect(noCallRow.locator('.reach')).toContainText('Other build tags and dynamic dispatch may differ. Review the upgrade.');
    await noCallRow.locator('.sec-row-toggle').click();

    // 5) Review gaps queue shows ONLY the 4 unresolved rows with missing information named on each
    await panel.getByRole('button', { name: 'Review gaps (4)' }).click();
    await expect(rows).toHaveCount(4);
    await expect(rows.filter({ hasText: 'Module-only dependency match' })).toContainText('Dependency only');
    await expect(rows.filter({ hasText: 'Module-only dependency match' })).toContainText('Package use unknown');
    await expect(rows.filter({ hasText: 'Package match without call evidence' })).toContainText('Package and version');
    await expect(rows.filter({ hasText: 'Package match without call evidence' })).toContainText('No call evidence');
    await expect(rows.filter({ hasText: 'Source location without flow trace' })).toContainText('Source location');
    await expect(rows.filter({ hasText: 'Source location without flow trace' })).toContainText('No flow trace');
    await expect(rows.filter({ hasText: 'Partial truncated source flow' })).toContainText('Partial trace');

    await taskEvidence(page, 'sec9-reachability-reconcile', true);

    // 6) Secrets remain independently discoverable from the review-gaps queue
    await panel.getByRole('button', { name: 'Secrets (2)', exact: true }).click();
    await expect(rows).toHaveCount(2);
    await expect(rows.filter({ hasText: 'Synthetic secret row' })).toHaveCount(2);

    await expectNoHorizontalOverflow(page);
    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  });
});
