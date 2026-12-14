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
const PROJECT_ID = `proj-sec67-${stamp}`;
const PROJECT_NAME = `Offline Paths Inv ${stamp}`;
const SCAN_ID = 'scan-offline-sec67';

let baseDir = '';
let alphaRoot = '';
let betaRoot = '';
let gammaRoot = '';

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

async function installOfflineReport(page: Page, findings: SecurityFinding[]) {
  const roots = [alphaRoot, betaRoot, gammaRoot];
  const now = '2026-12-01T10:00:00Z';
  const ver = { version: '0.60.0', updated_at: now, checked_at: now };
  const scanSummary: SecurityScanSummary = {
    id: SCAN_ID,
    status: 'completed',
    created_at: now,
    started_at: now,
    finished_at: '2026-12-01T10:00:15Z',
    engine: ver,
    metrics: { wall_ms: 1500, peak_cpu_percent: 10, peak_rss_bytes: 32 * 1024 * 1024 },
    error: null,
    count: findings.length,
    engines: [{ name: 'trivy', version: ver, metrics: { wall_ms: 1500, peak_cpu_percent: 10, peak_rss_bytes: 32 * 1024 * 1024 }, mode: 'full' }],
    trigger: 'manual',
    skipped: [],
    scanned_roots: roots,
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
    engine: ver,
    opengrep: null,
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

  const passive: ProjectPassiveAudit = { confirmed: null, candidates: [], active_schedule: { grant: null, offer: null, blocked: null } };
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

test.describe('SEC6 & SEC7 offline deep dependency paths and ecosystem inventory completeness', () => {
  test.beforeAll(async () => {
    baseDir = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-sec67-')));
    alphaRoot = join(baseDir, 'alpha-go');
    betaRoot = join(baseDir, 'beta-web');
    gammaRoot = join(baseDir, 'gamma-cargo');
    for (const root of [alphaRoot, betaRoot, gammaRoot]) {
      mkdirSync(root, { recursive: true });
      writeFileSync(join(root, 'README.md'), `# ${root.split('/').pop()}\n`);
    }
    writeFileSync(join(alphaRoot, 'go.mod'), 'module example.invalid/alpha\n\ngo 1.24.0\n');
    writeFileSync(join(betaRoot, 'package-lock.json'), '{"name":"beta-web","lockfileVersion":3}\n');
    writeFileSync(join(gammaRoot, 'Cargo.toml'), '[package]\nname = "gamma"\nversion = "0.1.0"\n');

    const { ctx, base } = await apiCtx();
    const resp = await ctx.post(`${base}/api/v1/ide/projects`, {
      data: {
        id: PROJECT_ID,
        name: PROJECT_NAME,
        primary_root: alphaRoot,
        folders: [alphaRoot, betaRoot, gammaRoot],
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

  test('SEC6: 10-level trace stays ordered and repeated occurrences across two versions of one package stay distinct', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    const writes: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('request', (req) => {
      if (req.url().includes('/security/') && req.method() !== 'GET') writes.push(`${req.method()} ${req.url()}`);
    });

    const tenLevelSteps = Array.from({ length: 10 }, (_, idx) => ({
      root_index: idx < 5 ? 0 : 1,
      path: idx < 5 ? 'go.mod' : 'package-lock.json',
      line: 1,
      symbol: `hopLevel${idx + 1}`,
    }));

    // 59 repeated occurrences for two distinct versions of one package across separate roots/manifests
    const repeatedRows: SecurityFinding[] = Array.from({ length: 59 }, (_, i) => {
      const v2 = i >= 30;
      return {
        fingerprint: `sec6-rep-${i}`,
        engine: 'trivy',
        check: 'vulnerability',
        severity: 'high',
        relevance: 'applicable',
        reachability: i === 0
          ? { state: 'called', steps: tenLevelSteps, truncated: false }
          : { state: 'dependency_only', steps: [], truncated: false },
        root: i % 2 === 0 ? alphaRoot : betaRoot,
        path: i % 2 === 0 ? `svc-${i}/go.mod` : `apps/web-${i}/package-lock.json`,
        line: 1,
        rule: 'CVE-2026-6001',
        cve_ids: ['CVE-2026-6001'],
        package_name: 'example.invalid/shared',
        installed_version: v2 ? '2.0.0' : '1.2.0',
        fixed_version: v2 ? '2.0.5' : '1.2.4',
        title: 'Repeated multi-version dependency advisory',
        description: 'Synthetic repeated paths for two versions of one package.',
        fix: v2 ? 'Upgrade example.invalid/shared to 2.0.5.' : 'Upgrade example.invalid/shared to 1.2.4.',
      };
    });

    await installOfflineReport(page, repeatedRows);
    await openProjectSecurity(page);

    const panel = page.getByTestId('ide-security-page');
    const group = panel.getByTestId('security-finding-group');
    await expect(group).toHaveCount(1);
    await expect(group).toContainText('Mixed evidence');
    await group.locator('.sec-row-toggle').click();

    // Group reconciles 59 occurrences, 59 distinct locations, and 2 distinct version fixes without collapsing them
    const guidance = group.getByRole('region', { name: 'Review guidance' });
    await expect(guidance).toContainText('59 occurrences · 59 recorded locations · 2 reported fixes');
    const occurrences = group.locator('.sec-occ');
    await expect(occurrences).toHaveCount(50);
    const more = group.getByRole('button', { name: 'Show 9 more (9 remaining)' });
    await more.click();
    await expect(occurrences).toHaveCount(59);
    await expect(more).toHaveCount(0);
    const paths = await occurrences.locator('.sec-location > span:last-child').allTextContents();
    expect(paths.sort()).toEqual(repeatedRows.map(row => row.path + ':1').sort());
    await expect(group).toContainText('example.invalid/shared 1.2.0 → 1.2.4');
    await expect(group).toContainText('example.invalid/shared 2.0.0 → 2.0.5');

    // Expand 10-level trace and verify exact 10 ordered hops (hopLevel1 .. hopLevel10)
    const firstOcc = group.locator('.sec-occ').first();
    await firstOcc.locator('.reach summary').click();
    await expect(firstOcc.locator('.reach')).toContainText('10 steps');
    const stepTexts = await firstOcc.locator('.reach ol li').allTextContents();
    expect(stepTexts).toHaveLength(10);
    tenLevelSteps.forEach(({ symbol }, index) => expect(stepTexts[index]).toContain(symbol));

    await taskEvidence(page, 'sec6-deep-repeated-paths', true);

    // Grouping by Repository keeps alpha-go and beta-web separate
    await panel.getByLabel('Group findings by').selectOption('repo');
    await expect(panel.getByTestId('security-finding-group')).toHaveCount(2);

    await expectNoHorizontalOverflow(page);
    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  });

  test('SEC7: ecosystem inventory completeness distinguishes declaration-only manifests, partial ecosystems, and rejects omitted repositories', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    const writes: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('request', (req) => {
      if (req.url().includes('/security/') && req.method() !== 'GET') writes.push(`${req.method()} ${req.url()}`);
    });

    const findings: SecurityFinding[] = [
      {
        fingerprint: 'sec7-go-decl',
        engine: 'trivy',
        check: 'vulnerability',
        severity: 'medium',
        relevance: 'applicable',
        reachability: { state: 'dependency_only', steps: [], truncated: false },
        root: alphaRoot,
        path: 'go.mod',
        line: 1,
        rule: 'CVE-2026-7001',
        package_name: 'example.invalid/gomod',
        installed_version: 'v1.0.0',
        fixed_version: 'v1.0.1',
        title: 'Go module declaration-only advisory',
        description: 'Synthetic go.mod declaration.',
        fix: '',
      },
      {
        fingerprint: 'sec7-npm-lock',
        engine: 'trivy',
        check: 'vulnerability',
        severity: 'medium',
        relevance: 'applicable',
        reachability: null,
        root: betaRoot,
        path: 'package-lock.json',
        line: 1,
        rule: 'CVE-2026-7002',
        package_name: 'example-web-pkg',
        installed_version: '3.1.0',
        fixed_version: '3.1.2',
        title: 'npm lockfile advisory',
        description: 'Synthetic npm lockfile entry.',
        fix: '',
      },
    ];

    await installOfflineReport(page, findings);
    await openProjectSecurity(page);

    const panel = page.getByTestId('ide-security-page');

    // 1) go.mod declaration-only finding explicitly explains it does NOT establish runtime use
    const goRow = panel.getByTestId('security-finding-group').filter({ hasText: 'Go module declaration-only advisory' });
    await expect(goRow).toContainText('Dependency only');
    await expect(goRow).toContainText('Package use unknown');
    await goRow.locator('.sec-row-toggle').click();
    await expect(goRow).toContainText('go.mod lists a module that can contain several packages. This report doesn’t establish whether the application uses the affected package or calls the reported function.');

    // 2) Omitting a recorded repository from companion coverage JSON fails closed
    await panel.locator('.sec-scope-summary').click();
    const coverage = panel.getByTestId('saved-coverage');
    const missingRepoCoverage = JSON.stringify({
      version: 1,
      report: SCAN_ID,
      rows: [
        { repository: alphaRoot, language: 'Go', family: 'sca', producer: 'trivy', version: '0.60.0', status: 'complete', findings: 1 },
        { repository: betaRoot, language: 'TypeScript', family: 'sca', producer: 'trivy', version: '0.60.0', status: 'partial', findings: 1 },
      ],
    });
    await coverage.locator('input[type="file"]').setInputFiles({
      name: 'missing-repo.json',
      mimeType: 'application/json',
      buffer: Buffer.from(missingRepoCoverage),
    });
    await expect(coverage).toContainText('The coverage file omits 1 recorded repository.');

    // 3) Full multi-ecosystem coverage distinguishes complete, partial, skipped, and unavailable checks
    const fullCoverage = JSON.stringify({
      version: 1,
      report: SCAN_ID,
      rows: [
        { repository: alphaRoot, language: 'Go', family: 'sca', producer: 'trivy', version: '0.60.0', status: 'complete', findings: 1 },
        { repository: betaRoot, language: 'TypeScript (npm)', family: 'sca', producer: 'trivy', version: '0.60.0', status: 'partial', findings: 1 },
        { repository: gammaRoot, language: 'Rust (Cargo)', family: 'sca', producer: 'trivy', version: null, status: 'skipped', findings: null },
        { repository: gammaRoot, language: 'Java (Maven)', family: 'sca', producer: 'trivy', version: null, status: 'unavailable', findings: null },
      ],
    });
    await coverage.locator('input[type="file"]').setInputFiles({
      name: 'full-coverage.json',
      mimeType: 'application/json',
      buffer: Buffer.from(fullCoverage),
    });
    await expect(coverage).toContainText('1 of 4 listed checks complete');
    await expect(coverage).toContainText('Incomplete in this file (3)');
    await expect(coverage).toContainText('Partial · 1 finding');
    await expect(coverage).toContainText('Skipped');
    await expect(coverage).toContainText('Unavailable');

    await taskEvidence(page, 'sec7-ecosystem-inventory', true);

    await coverage.getByLabel('Incomplete in this file (3)').check();
    await expect(coverage.locator('li')).toHaveCount(3);

    await expectNoHorizontalOverflow(page);
    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  });
});
