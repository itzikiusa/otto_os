import { test, expect, type Page } from '@playwright/test';
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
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
const PROJECT_ID = `proj-sec45-${stamp}`;
const PROJECT_NAME = `Offline Go Dep ${stamp}`;
const SCAN_ID = 'scan-offline-sec45';

let baseDir = '';
let alphaRoot = '';
let betaRoot = '';
let gammaRoot = '';

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

async function installOfflineReport(
  page: Page,
  findings: SecurityFinding[],
  skipped: SecurityScanSummary['skipped'] = [],
) {
  const roots = [alphaRoot, betaRoot, gammaRoot];
  const now = '2026-12-01T10:00:00Z';
  const ver = { version: '0.60.0', updated_at: now, checked_at: now };
  const scanSummary: SecurityScanSummary = {
    id: SCAN_ID,
    status: 'completed',
    created_at: now,
    started_at: now,
    finished_at: '2026-12-01T10:00:12Z',
    engine: ver,
    metrics: { wall_ms: 1200, peak_cpu_percent: 10, peak_rss_bytes: 32 * 1024 * 1024 },
    error: null,
    count: findings.length,
    engines: [
      { name: 'trivy', version: ver, metrics: { wall_ms: 500, peak_cpu_percent: 10, peak_rss_bytes: 16 * 1024 * 1024 }, mode: 'full' },
      { name: 'govulncheck', version: { version: '1.1.4', updated_at: now, checked_at: now }, metrics: { wall_ms: 400, peak_cpu_percent: 8, peak_rss_bytes: 12 * 1024 * 1024 }, mode: 'full' },
      { name: 'gosec', version: { version: '2.21.0', updated_at: now, checked_at: now }, metrics: { wall_ms: 300, peak_cpu_percent: 6, peak_rss_bytes: 8 * 1024 * 1024 }, mode: 'full' },
    ],
    trigger: 'manual',
    skipped,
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

test.describe('SEC4 & SEC5 offline Go checksum diagnostics and dependency identity separation', () => {
  test.beforeAll(async () => {
    baseDir = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-sec45-')));
    alphaRoot = join(baseDir, 'alpha-service');
    betaRoot = join(baseDir, 'beta-service');
    gammaRoot = join(baseDir, 'gamma-service');
    for (const root of [alphaRoot, betaRoot, gammaRoot]) {
      mkdirSync(root, { recursive: true });
      writeFileSync(join(root, 'README.md'), `# ${root.split('/').pop()}\n`);
      writeFileSync(join(root, 'go.mod'), `module example.invalid/${root.split('/').pop()}\n\ngo 1.24.0\n`);
    }
    writeFileSync(join(alphaRoot, 'go.sum'), 'example.invalid/existing v1.0.0 h1:placeholder=\n');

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

  test('SEC4: Go checksum diagnostics distinguish missing entry with deduplication from absent go.sum while keeping other repos intact and read-only', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    const writes: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('request', (req) => {
      if (req.url().includes('/security/') && req.method() !== 'GET') writes.push(`${req.method()} ${req.url()}`);
    });

    const originalGoSum = readFileSync(join(alphaRoot, 'go.sum'), 'utf8');
    const missingEntryRaw = [
      'govulncheck failed on alpha-service: missing go.sum entry for module providing package example.invalid/mod',
      'missing go.sum entry for module providing package example.invalid/mod',
    ].join('\n');
    const absentFileRaw = 'govulncheck failed on beta-service: open /tmp/beta-service/go.sum: no such file or directory';

    const findings: SecurityFinding[] = [
      {
        fingerprint: 'sec4-gamma-ok',
        engine: 'govulncheck',
        check: 'vulnerability',
        severity: 'high',
        relevance: 'applicable',
        reachability: { state: 'called', steps: [], truncated: false },
        root: gammaRoot,
        path: 'go.mod',
        line: 1,
        rule: 'GO-2026-4001',
        package_name: 'example.invalid/gamma',
        installed_version: 'v1.0.0',
        fixed_version: 'v1.0.1',
        title: 'Unaffected gamma repository finding',
        description: 'Synthetic finding in unaffected repository.',
        fix: '',
      },
    ];

    await installOfflineReport(page, findings, [
      { engine: 'govulncheck', failed: true, reason: missingEntryRaw },
      { engine: 'govulncheck', failed: true, reason: absentFileRaw },
    ]);

    await openProjectSecurity(page);
    const panel = page.getByTestId('ide-security-page');

    const scope = panel.locator('.sec-scope-summary');
    await expect(scope).toContainText('Partial coverage');
    await expect(panel.locator('.coverage-gap')).toHaveCount(0);
    await expect(panel.getByTestId('security-finding-group')).toHaveCount(1);
    await taskEvidence(page, 'sec4-report-summary');
    await scope.click();

    // 1) Present go.sum with missing entry (duplicate lines deduplicated to single package mention)
    const alphaGap = panel.locator('.go-note').filter({ hasText: 'Go coverage incomplete · alpha-service' });
    await expect(alphaGap).toBeVisible();
    await expect(alphaGap).toContainText('A required checksum for example.invalid/mod is missing from go.sum.');
    await expect(alphaGap).toContainText('The file can exist without an entry for the required version.');
    await expect(alphaGap).not.toContainText('2 packages');
    await alphaGap.locator('summary', { hasText: 'Show diagnostic' }).click();
    await expect(alphaGap).toContainText('missing go.sum entry for module providing package example.invalid/mod');

    // 2) Absent go.sum file gets its own distinct explanation on beta-service
    const betaGap = panel.locator('.go-note').filter({ hasText: 'Go coverage incomplete · beta-service' });
    await expect(betaGap).toBeVisible();
    await expect(betaGap).toContainText('Go could not find the go.sum file at the reported path during this run.');
    await betaGap.locator('summary', { hasText: 'Show diagnostic' }).click();
    await expect(betaGap).toContainText('no such file or directory');

    // 3) Unaffected gamma-service retains its own status & findings; user go.sum is never rewritten
    await expect(panel.getByTestId('security-finding-group').filter({ hasText: 'Unaffected gamma repository finding' })).toBeVisible();
    expect(readFileSync(join(alphaRoot, 'go.sum'), 'utf8')).toBe(originalGoSum);

    await taskEvidence(page, 'sec4-go-checksum-gaps', true);
    await expectNoHorizontalOverflow(page);
    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  });

  test('SEC5: dependency identity, unrated severity, unresolved version and guidance vs real upgrade stay separate', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    const writes: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('request', (req) => {
      if (req.url().includes('/security/') && req.method() !== 'GET') writes.push(`${req.method()} ${req.url()}`);
    });

    const findings: SecurityFinding[] = [
      {
        fingerprint: 'sec5-unrated-versioned',
        engine: 'trivy',
        check: 'vulnerability',
        severity: 'unknown',
        relevance: 'applicable',
        reachability: { state: 'called', steps: [], truncated: false },
        root: alphaRoot,
        path: 'go.mod',
        line: 1,
        rule: 'CVE-2026-5001',
        cve_ids: ['CVE-2026-5001'],
        package_name: 'example.invalid/crypto',
        installed_version: 'v1.4.2',
        fixed_version: 'v1.4.5',
        title: 'Unrated advisory with known package version',
        description: 'Synthetic unrated advisory with concrete upgrade.',
        fix: '',
      },
      {
        fingerprint: 'sec5-unresolved-version',
        engine: 'trivy',
        check: 'vulnerability',
        severity: 'medium',
        relevance: 'applicable',
        reachability: null,
        root: betaRoot,
        path: 'go.mod',
        line: 1,
        rule: 'CVE-2026-5002',
        package_name: 'example.invalid/unversioned',
        installed_version: null,
        fixed_version: null,
        title: 'Package without resolved version or fix',
        description: 'Synthetic entry missing installed version.',
        fix: '',
      },
      {
        fingerprint: 'sec5-generic-guidance',
        engine: 'gosec',
        check: 'sast',
        severity: 'high',
        relevance: 'applicable',
        root: gammaRoot,
        path: 'README.md',
        line: 1,
        rule: 'G101',
        title: 'Generic AST review guidance row',
        description: 'Synthetic source finding with adapter boilerplate.',
        fix: 'Review the Go AST security finding and replace the unsafe construct with a hardened alternative.',
      },
    ];

    await installOfflineReport(page, findings);
    await openProjectSecurity(page);

    const panel = page.getByTestId('ide-security-page');
    const rows = panel.getByTestId('security-finding-group');
    await expect(rows).toHaveCount(3);

    // 1) Known version with Unrated severity still shows package version, upgrade, and reachability independently
    const unrated = rows.filter({ hasText: 'Unrated advisory with known package version' });
    await expect(unrated).toContainText('Unrated');
    await expect(unrated).toContainText('Symbol called');
    await expect(unrated).toContainText('Upgrade to v1.4.5');
    await unrated.locator('.sec-row-toggle').click();
    await expect(unrated).toContainText('example.invalid/crypto v1.4.2 → v1.4.5');
    await expect(unrated).toContainText('Unrated · This report provides no recognized severity. Reachability and available fixes are shown separately.');

    // 2) Unresolved version stays clearly distinguished from versioned rows and has No fix listed
    const unresolved = rows.filter({ hasText: 'Package without resolved version or fix' });
    await expect(unresolved).toContainText('Package match');
    await expect(unresolved).toContainText('No call evidence');
    await expect(unresolved).toContainText('No fix listed');
    await unresolved.locator('.sec-row-toggle').click();
    await expect(unresolved).toContainText('The report lacks a complete package and version pair. It cannot establish which code the application calls.');

    // 3) Generic advice stays under Guidance / Review needed and is excluded from Fix available filter
    const guidance = rows.filter({ hasText: 'Generic AST review guidance row' });
    await expect(guidance).toContainText('Review needed');
    await expect(guidance).not.toContainText('Fix available');
    await guidance.locator('.sec-row-toggle').click();
    await expect(guidance).toContainText('Guidance');

    await taskEvidence(page, 'sec5-identity-impact', true);

    await panel.getByRole('button', { name: /^Filters/ }).click();
    await panel.getByRole('button', { name: 'Fix available', exact: true }).click();
    await expect(rows).toHaveCount(1);
    await expect(unrated).toBeVisible();

    await expectNoHorizontalOverflow(page);
    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  });
});
