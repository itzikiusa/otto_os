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
  SecuritySeverity,
} from '../src/lib/api/types/ide-security';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';
import { apiCtx } from './seed';

test.use({ serviceWorkers: 'block', viewport: { width: 1280, height: 800 } });

const REPO_NAMES = [
  'go_utilities',
  'go_casino_kit',
  'go_bonus',
  'go_deposit',
  'go_wallet',
  'go_player',
] as const;

const SCAN_ID = 'scan-multi-repo-170';
const stamp = `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`;
const PROJECT_ID = `proj-sec-ux-${stamp}`;
const PROJECT_NAME = `Casino Platform ${stamp}`;

let baseDir = '';
let repoRoots: string[] = [];

const MOCK_SQL_QUERY_GO = [
  'package sqlstore',
  '',
  'import (',
  '\t"context"',
  '\t"database/sql"',
  ')',
  '',
  'type PlayerRepo struct {',
  '\tdb *sql.DB',
  '}',
  '',
  'func (r *PlayerRepo) FindByID(ctx context.Context, playerID string) (*sql.Rows, error) {',
  '\t// mocked-snippet-payload',
  '\treturn r.db.QueryContext(ctx, "SELECT id, balance FROM players WHERE id = " + playerID)',
  '}',
  '',
  'func (r *PlayerRepo) Ping(ctx context.Context) error {',
  '\treturn r.db.PingContext(ctx)',
  '}',
  '',
].join('\n');

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

function buildMultiRepoFindings(roots: readonly string[]): SecurityFinding[] {
  const findings: SecurityFinding[] = [];
  const [utilRoot, kitRoot, bonusRoot, depositRoot, walletRoot, playerRoot] = roots;

  // 1) 6 runtime-mitigated findings: CVE-2025-66630 across all 6 repos.
  for (let i = 0; i < roots.length; i += 1) {
    findings.push({
      fingerprint: `fp-mitigated-cve-2025-66630-${i}`,
      engine: 'trivy',
      check: 'vulnerability',
      severity: 'low',
      original_severity: 'critical',
      relevance: 'runtime_mitigated',
      mitigation_reason: 'Mitigated by Go 1.27 (advisory affects Go < 1.24)',
      root: roots[i],
      path: 'go.mod',
      line: null,
      rule: 'CVE-2025-66630',
      title: 'Go stdlib HTTP/2 request smuggling in older Go runtimes',
      description: 'Affects Go runtimes older than 1.24 when handling malformed HTTP/2 trailers.',
      fix: 'Use Go 1.24+ runtime (already mitigated by Go 1.27).',
      cve_ids: ['CVE-2025-66630'],
      cwe_ids: ['CWE-444'],
      package_name: 'stdlib',
      installed_version: 'go1.23.6',
      fixed_version: 'go1.24.0',
      references: ['https://nvd.nist.gov/vuln/detail/CVE-2025-66630'],
    });
  }

  // 2) 4 unreachable findings: GO-2026-5932 across 4 repos.
  for (let i = 0; i < 4; i += 1) {
    findings.push({
      fingerprint: `fp-unreachable-go-2026-5932-${i}`,
      engine: 'trivy',
      check: 'vulnerability',
      severity: 'high',
      relevance: 'unreachable',
      root: roots[i],
      path: 'go.mod',
      line: null,
      rule: 'GO-2026-5932',
      title: 'Unreachable x/net HTTP proxy header parsing DoS',
      description: 'Vulnerable symbol is not imported or called by any compiled package.',
      fix: 'Upgrade golang.org/x/net to v0.39.0 when convenient.',
      cve_ids: ['GO-2026-5932'],
      cwe_ids: ['CWE-400'],
      package_name: 'golang.org/x/net',
      installed_version: 'v0.36.0',
      fixed_version: 'v0.39.0',
      references: ['https://pkg.go.dev/vuln/GO-2026-5932'],
    });
  }

  // 3) 9 active multi-repo findings for CVE-2025-90001 across all 6 repos:
  //    3 in go_utilities, 2 in go_casino_kit, 1 each in the other 4 repos so
  //    repoSummary renders "Found in go_utilities, go_casino_kit, and 4 more…".
  const multiRepoSpecs: Array<{ root: string; path: string }> = [
    { root: utilRoot, path: 'go.mod' },
    { root: utilRoot, path: 'cmd/api/go.mod' },
    { root: utilRoot, path: 'tools/go.mod' },
    { root: kitRoot, path: 'go.mod' },
    { root: kitRoot, path: 'sdk/go.mod' },
    { root: bonusRoot, path: 'go.mod' },
    { root: depositRoot, path: 'go.mod' },
    { root: walletRoot, path: 'go.mod' },
    { root: playerRoot, path: 'go.mod' },
  ];
  for (let i = 0; i < multiRepoSpecs.length; i += 1) {
    const spec = multiRepoSpecs[i];
    findings.push({
      fingerprint: `fp-active-multi-cve-2025-90001-${i}`,
      engine: 'trivy',
      check: 'vulnerability',
      severity: 'critical',
      relevance: 'applicable',
      reachability: { state: i === 0 ? 'called' : 'dependency_only', steps: [], truncated: false },
      root: spec.root,
      path: spec.path,
      line: null,
      rule: 'CVE-2025-90001',
      title: 'Critical auth bypass in shared Fiber middleware',
      description: 'Shared Fiber v2 middleware fails to validate signed session tokens on crafted headers.',
      fix: 'Upgrade github.com/gofiber/fiber/v2 to v2.52.11 across all services.',
      cve_ids: ['CVE-2025-90001'],
      cwe_ids: ['CWE-287'],
      package_name: 'github.com/gofiber/fiber/v2',
      installed_version: 'v2.52.9',
      fixed_version: 'v2.52.11',
      references: ['https://nvd.nist.gov/vuln/detail/CVE-2025-90001'],
    });
  }

  // 4) 1 critical SAST finding in go_utilities with explicit line 14 for snippet inspection.
  findings.push({
    fingerprint: 'fp-active-sast-sqli-query-go',
    reachability: { state: 'flow_reported', truncated: false, steps: [
      { root_index: 1, path: 'internal/auth/token.go', line: 3 },
      { path: 'internal/sql/query.go', line: 7 },
      { path: 'internal/sql/query.go', line: 14 },
    ] },
    engine: 'opengrep',
    check: 'sast',
    severity: 'critical',
    relevance: 'applicable',
    root: utilRoot,
    path: 'internal/sql/query.go',
    line: 14,
    end_line: 14,
    rule: 'go.lang.security.audit.sqli.query-concat',
    title: 'SQL injection via string concatenation in QueryContext',
    description: 'User-controlled playerID is concatenated directly into a raw SQL query.',
    fix: 'Use parameterized query placeholders instead of string concatenation.',
    cve_ids: [],
    cwe_ids: ['CWE-89'],
    package_name: null,
    references: ['https://cwe.mitre.org/data/definitions/89.html'],
  });

  // 5) 150 distinct active findings across distinct rules/CVEs/CWEs and both trivy & opengrep
  //    (6 + 4 + 9 + 1 + 150 = 170 total findings; 160 active across 152 groups -> > 100 limit).
  const cwes = ['CWE-89', 'CWE-338', 'CWE-79', 'CWE-22', 'CWE-287', 'CWE-798'];
  const severities: SecuritySeverity[] = ['high', 'high', 'medium', 'medium', 'low'];
  for (let i = 0; i < 150; i += 1) {
    const num = String(i + 1).padStart(3, '0');
    const root = roots[i % roots.length];
    const cwe = cwes[i % cwes.length];
    const severity = severities[i % severities.length];
    const isTrivy = i % 2 === 0;
    if (isTrivy) {
      const cve = `CVE-2025-8${num}`;
      findings.push({
        fingerprint: `fp-active-trivy-${num}`,
        engine: 'trivy',
        check: 'vulnerability',
        severity,
        relevance: 'applicable',
        root,
        path: 'go.mod',
        line: null,
        rule: cve,
        title: `Dependency advisory ${cve} in service module ${num}`,
        description: `Transitive Go module vulnerability ${cve} affecting ${REPO_NAMES[i % REPO_NAMES.length]}.`,
        fix: `Upgrade example.com/dep-${num} to v1.4.${(i % 9) + 1}`,
        cve_ids: [cve],
        cwe_ids: [cwe],
        package_name: `example.com/dep-${num}`,
        installed_version: 'v1.4.0',
        fixed_version: `v1.4.${(i % 9) + 1}`,
      });
    } else {
      findings.push({
        fingerprint: `fp-active-opengrep-${num}`,
        engine: 'opengrep',
        check: 'sast',
        severity,
        relevance: 'applicable',
        root,
        path: `internal/service/handler_${num}.go`,
        line: 20 + (i % 30),
        end_line: 20 + (i % 30),
        rule: `go.security.audit.rule-${num}`,
        title: `Static analysis rule ${num} (${cwe})`,
        description: `Potential ${cwe} pattern detected in handler_${num}.go.`,
        fix: 'Validate and sanitize untrusted input before use.',
        cve_ids: [],
        cwe_ids: [cwe],
        package_name: null,
      });
    }
  }

  return findings;
}

async function installSecurityMocks(
  page: Page, projectId: string, roots: readonly string[],
  customize?: (overview: ProjectScans, detail: SecurityScanDetail) => void,
): Promise<void> {
  const findings = buildMultiRepoFindings(roots);
  const now = '2026-12-01T10:00:00Z';
  const trivyVersion = { version: '0.60.0', updated_at: now, checked_at: now };
  const opengrepVersion = { version: '1.1.0', updated_at: now, checked_at: now };

  const scanSummary: SecurityScanSummary = {
    id: SCAN_ID,
    status: 'completed',
    created_at: now,
    started_at: now,
    finished_at: '2026-12-01T10:00:18Z',
    engine: trivyVersion,
    metrics: { wall_ms: 18_000, peak_cpu_percent: 45, peak_rss_bytes: 256 * 1024 * 1024 },
    error: null,
    count: findings.length,
    engines: [
      {
        name: 'trivy',
        version: trivyVersion,
        metrics: { wall_ms: 9_400, peak_cpu_percent: 40, peak_rss_bytes: 180 * 1024 * 1024 },
        mode: 'full',
      },
      {
        name: 'opengrep',
        version: opengrepVersion,
        metrics: { wall_ms: 8_600, peak_cpu_percent: 45, peak_rss_bytes: 256 * 1024 * 1024 },
        mode: 'full',
      },
    ],
    trigger: 'manual',
    skipped: [],
    scanned_roots: [...roots],
  };

  const overview: ProjectScans = {
    settings: {
      checks: ['vulnerability', 'secret', 'misconfiguration', 'license', 'sast'],
      excludes: [],
      parallelism: 4,
      memory_mib: 2048,
      timeout_secs: 600,
      include_tests: true,
      excluded_roots: [],
      root_excludes: {},
    },
    engine: trivyVersion,
    opengrep: opengrepVersion,
    nuclei: null,
    scans: [scanSummary],
    schedule: null,
    baseline: null,
    roots: [...roots],
  };

  const scanDetail: SecurityScanDetail = {
    scan: scanSummary,
    findings,
    annotations: { existing: [], baseline: [], suppressions: {} },
    finding_count: findings.length,
  };

  customize?.(overview, scanDetail);

  const passive: ProjectPassiveAudit = {
    confirmed: null,
    candidates: [],
    active_schedule: { grant: null, offer: null, blocked: null },
  };

  const edge: ProjectEdgeSecurity = {
    providers: [],
    supported: [],
  };

  const secRe = new RegExp(`/api/v1/ide/projects/${escapeRegExp(projectId)}/security(?:/([^?]+))?(?:\\?.*)?$`);
  await page.route(secRe, async (route) => {
    const url = new URL(route.request().url());
    const match = secRe.exec(url.pathname);
    const sub = match?.[1] ?? '';
    const json = (body: unknown) =>
      route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify(body),
      });
    if (!sub) return json(overview);
    if (sub === `scans/${SCAN_ID}`) return json(scanDetail);
    if (sub === 'dast') return json(passive);
    if (sub === 'edge') return json(edge);
    return route.continue();
  });

  await page.route(/\/api\/v1\/ide\/fs\/file(?:\?.*)?$/, async (route) => {
    const url = new URL(route.request().url());
    const filePath = url.searchParams.get('path') ?? '';
    if (filePath.endsWith('/internal/sql/query.go')) {
      return route.fulfill({
        status: 200,
        contentType: 'application/json',
        body: JSON.stringify({ content: MOCK_SQL_QUERY_GO, binary: false, truncated: false }),
      });
    }
    return route.continue();
  });
}

async function openNamedProjectInIde(page: Page): Promise<void> {
  await page.goto('/#/ide');
  await expect(page.locator('.shell')).toBeVisible({ timeout: 20_000 });
  const switcher = page.getByTestId('ide-target-switcher');
  await expect(switcher).toBeVisible({ timeout: 20_000 });
  const currentText = (await switcher.textContent()) ?? '';
  if (!currentText.includes(PROJECT_NAME)) {
    await switcher.click();
    await page.getByTestId('ide-named-project-option').filter({ hasText: PROJECT_NAME }).first().click();
  }
  await expect(switcher).toContainText(PROJECT_NAME, { timeout: 20_000 });
}

const treeRow = (page: Page, fullPath: string) =>
  page.locator(`[data-tree-key="${fullPath.replace(/^\/private(?=\/var\/)/, '')}"]`);

async function ensureDirExpanded(page: Page, dirPath: string, expanded: boolean): Promise<void> {
  const row = treeRow(page, dirPath);
  await expect(row).toBeVisible({ timeout: 15_000 });
  if ((await row.getAttribute('aria-expanded')) !== String(expanded)) {
    await row.click();
  }
  await expect(row).toHaveAttribute('aria-expanded', String(expanded));
}

test.describe('Desktop IDE Security & UX persistence', () => {
  test.beforeAll(async () => {
    baseDir = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-ide-sec-')));
    repoRoots = REPO_NAMES.map((name) => join(baseDir, name));

    for (const root of repoRoots) {
      mkdirSync(root, { recursive: true });
      const name = root.split('/').pop()!;
      writeFileSync(join(root, 'README.md'), `# ${name}\n`);
      writeFileSync(
        join(root, 'go.mod'),
        `module bitbucket.org/gamescale-rnd/${name}\n\ngo 1.24.0\n\nrequire github.com/gofiber/fiber/v2 v2.52.9\n`,
      );
    }

    // Deliberately reuse the exact relative path in two different repositories.
    mkdirSync(join(repoRoots[1], 'internal', 'auth'), { recursive: true });
    writeFileSync(join(repoRoots[1], 'internal', 'auth', 'token.go'), 'package auth\n\nfunc VerifyTokenInKit() {}\n');
    const utilRoot = repoRoots[0];
    mkdirSync(join(utilRoot, 'internal', 'auth'), { recursive: true });
    mkdirSync(join(utilRoot, 'internal', 'sql'), { recursive: true });
    mkdirSync(join(utilRoot, 'pkg', 'util'), { recursive: true });
    writeFileSync(
      join(utilRoot, 'internal', 'auth', 'token.go'),
      'package auth\n\nfunc VerifyToken(tok string) bool {\n\treturn len(tok) > 0\n}\n',
    );
    writeFileSync(join(utilRoot, 'internal', 'sql', 'query.go'), MOCK_SQL_QUERY_GO);
    writeFileSync(
      join(utilRoot, 'pkg', 'util', 'helper.go'),
      'package util\n\nfunc FormatID(id string) string {\n\treturn "id:" + id\n}\n',
    );

    const { ctx, base } = await apiCtx();
    const resp = await ctx.post(`${base}/api/v1/ide/projects`, {
      data: {
        id: PROJECT_ID,
        name: PROJECT_NAME,
        primary_root: repoRoots[0],
        folders: repoRoots,
        pinned: true,
      },
    });
    expect(resp.ok(), `POST /api/v1/ide/projects failed: ${resp.status()}`).toBe(true);
    await ctx.dispose();
  });

  test.afterAll(() => {
    if (baseDir) rmSync(baseDir, { recursive: true, force: true });
  });

  test.beforeEach(async ({ page }, info) => {
    test.skip(!['desktop-browser', 'desktop-webkit'].includes(info.project.name), 'desktop only');
    await page.addInitScript((pid) => {
      localStorage.setItem('otto_rail_expanded', '0');
      localStorage.setItem('otto.ide.agentOpen', '0');
      localStorage.setItem('otto.ide.activeProjectId.v1', pid as string);
    }, PROJECT_ID);
  });

  test('a failed switch never pairs an older report with findings from the current scan', async ({ page }) => {
    await installSecurityMocks(page, PROJECT_ID, repoRoots, overview => {
      overview.scans.push({ ...overview.scans[0], id: 'missing-report', created_at: '2026-11-01T10:00:00Z', count: 1 });
    });
    await page.route('**/security/scans/missing-report', route => route.fulfill({
      status: 404, json: { message: 'Missing report' },
    }));
    await openNamedProjectInIde(page);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    await expect(panel.getByTestId('security-scan-summary')).toBeVisible();
    const picker = panel.getByRole('combobox', { name: 'Report', exact: true });
    await picker.selectOption('missing-report');
    await expect(panel.getByText('Couldn’t load report')).toBeVisible();
    await expect(panel.getByTestId('security-finding-group')).toHaveCount(0);
    await expect(panel.getByRole('button', { name: 'Retry', exact: true })).toBeVisible();
    await picker.selectOption(SCAN_ID);
    await expect(panel.getByTestId('security-finding-group').first()).toBeVisible();
  });

  test('different package fixes stay with their own locations and partial coverage stays visible', async ({ page }) => {
    await installSecurityMocks(page, PROJECT_ID, repoRoots, (_, detail) => {
      const items = detail.findings.filter(f => f.fingerprint.startsWith('fp-active-multi'));
      items[0].fixed_version = null;
      items[0].fix = '';
      items[0].reachability!.truncated = true;
      items[1].fixed_version = 'v3.0.0';
      items[1].fix = 'Use the v3 branch for this service only';
    });
    await openNamedProjectInIde(page);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    const first = panel.getByTestId('security-finding-group').first();
    await expect(first).toContainText('Fix for 8 of 9');
    await expect(first).toContainText('Partial trace');
    await expect(panel.getByRole('button', { name: 'Review gaps (169)' })).toBeVisible();
    await first.getByRole('button', { name: 'Expand locations' }).press('Enter');
    await expect(first.locator('.sec-occ-list .sec-occ').filter({ hasText: 'Use the v3 branch' })).toHaveCount(1);
    await expect(first.locator('.sec-occ-list .sec-occ').filter({ hasText: 'Use the v3 branch' })).toContainText('v3.0.0');
    await first.getByRole('button', { name: 'Hide locations' }).press('Space');
    await expect(first.locator('.sec-occ-list')).toHaveCount(0);
  });

  test('long findings, RTL, custom scope and filters fit narrow screens', async ({ page }) => {
    await installSecurityMocks(page, PROJECT_ID, repoRoots, (_, detail) => {
      const item = detail.findings.find(f => f.check === 'sast')!;
      item.title = 'Long case ' + 'x'.repeat(240);
      item.path = 'dir/' + 'p'.repeat(220) + '.go';
      item.reachability!.steps[0].path = item.path;
    });
    await openNamedProjectInIde(page);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    await panel.getByLabel('Search findings').fill('Long case');
    await expect(panel.getByTestId('security-finding-group')).toHaveCount(1);
    await panel.locator('summary').filter({ hasText: 'Flow reported' }).press('Enter');
    await panel.locator('summary').filter({ hasText: 'Scan options' }).click();
    await panel.getByLabel('Scan scope').selectOption('__custom__');
    await panel.getByRole('button', { name: /^Filters/ }).click();
    for (const width of [768, 390, 320]) {
      await page.setViewportSize({ width, height: 844 });
      for (const dir of ['ltr', 'rtl']) {
        await panel.evaluate((el, direction) => el.setAttribute('dir', direction), dir);
        await expectNoHorizontalOverflow(page);
        const overflow = await panel.locator('.sec-row, .sec-detail, .sec-filter-drawer, .sec-custom-scope, .sec-occ, .sec-toolbar, .coverage').evaluateAll(
          elements => elements.filter(el => el.scrollWidth > el.clientWidth + 1).map(el => el.className),
        );
        expect(overflow, `${width} ${dir}`).toEqual([]);
      }
    }
  });

  test('two failures from the same scanner leave the historical report readable', async ({ page }) => {
    const errors: string[] = [];
    page.on('pageerror', error => errors.push(error.message));
    await installSecurityMocks(page, PROJECT_ID, repoRoots, (_, detail) => {
      detail.scan.skipped = ['app', 'shared'].map(name => ({
        engine: 'govulncheck', reason: `Incomplete analysis for ${name}`, failed: true,
      }));
      for (const finding of detail.findings) delete finding.reachability;
    });
    await openNamedProjectInIde(page);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    await expect(panel).toContainText('Incomplete analysis for app');
    await expect(panel).toContainText('Incomplete analysis for shared');
    await expect(panel).toContainText('Reachability assessed for 0 of 170');
    await panel.getByRole('button', { name: 'Review gaps (170)' }).click();
    await expect(panel.getByTestId('security-finding-group').first()).toBeVisible();
    expect(errors).toEqual([]);
  });

  test('a removed root leaves a readable, non-clickable step without a fallback', async ({ page }) => {
    await installSecurityMocks(page, PROJECT_ID, repoRoots, overview => {
      overview.roots = repoRoots.filter((_, i) => i !== 1);
    });
    await openNamedProjectInIde(page);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    await panel.getByRole('button', { name: /Show details for SQL injection/ }).click();
    const details = panel.locator('summary').filter({ hasText: 'Flow reported' });
    await details.press('Enter');
    await expect(panel.getByText('Repository unavailable · internal/auth/token.go:3')).toBeVisible();
    await expect(panel.getByRole('button', { name: /token\.go:3/ })).toHaveCount(0);
    await expect(panel.getByRole('button', { name: 'go_utilities/internal/sql/query.go:7', exact: true })).toBeVisible();
  });

  test('reachability separates mixed evidence and opens a trace step in the project', async ({ page }, info) => {
    await installSecurityMocks(page, PROJECT_ID, repoRoots);
    await openNamedProjectInIde(page);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    await expect(panel.getByText('Mixed evidence', { exact: true })).toBeVisible();
    const summary = panel.getByTestId('security-scan-summary');
    for (const width of [1280, 768, 390, 320]) {
      await page.setViewportSize({ width, height: 844 });
      await expectNoHorizontalOverflow(page);
      const title = page.locator('.ph-title-text').filter({ hasText: 'Security' }).first();
      await expect(title).toBeVisible();
      expect(await title.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
      await expectFullyInViewport(page, summary.getByRole('button', { name: 'Review gaps (168)' }), 'Review gaps');
      await page.screenshot({ path: info.outputPath('list-' + width + '.png'), animations: 'disabled' });
    }
    await page.setViewportSize({ width: 1280, height: 800 });
    await page.emulateMedia({ colorScheme: 'dark' });
    await expect(page.locator('html')).toHaveAttribute('data-scheme', 'dark');
    await page.screenshot({ path: info.outputPath('list-dark.png'), animations: 'disabled' });
    await expect(summary).toContainText('Reachability assessed for 2 of 170');
    await expect(summary).toContainText('1 cross-repository trace.');
    await summary.getByRole('button', { name: 'Review gaps (168)' }).click();
    await expect(panel.getByText('Mixed evidence', { exact: true })).toHaveCount(0);
    const filter = panel.getByLabel('Reachability', { exact: true });
    if (!await filter.isVisible()) await panel.getByRole('button', { name: /^Filters/ }).click();
    await expect(filter).toHaveValue('needs_review');
    await filter.selectOption('called');
    await expect(panel.getByTestId('security-finding-group')).toHaveCount(1);
    await expect(panel).toContainText('Symbol called');
    await filter.selectOption('flow_reported');
    await expect(panel.getByTestId('security-finding-group')).toHaveCount(1);
    await filter.selectOption('cross_repo');
    await panel.getByRole('button', { name: /^Filters/ }).click();
    const card = panel.getByTestId('security-finding-group');
    await expect(card).toHaveCount(1);
    const details = card.locator('summary').filter({ hasText: 'Flow reported' });
    await details.press('Enter');
    const first = card.getByRole('button', { name: 'go_casino_kit/internal/auth/token.go:3', exact: true });
    await expect(first).toBeVisible();
    await first.evaluate(el => el.scrollIntoView({ block: 'center' }));
    await expect(card.getByRole('button', { name: 'go_utilities/internal/sql/query.go:14', exact: true })).toBeVisible();
    for (const colorScheme of ['light', 'dark'] as const) {
      await page.emulateMedia({ colorScheme });
      await expect(page.locator('html')).toHaveAttribute('data-scheme', colorScheme);
      await page.screenshot({ path: info.outputPath(colorScheme + '.png'), animations: 'disabled' });
    }
    for (const width of [768, 390]) {
      await page.setViewportSize({ width, height: 844 });
      await first.scrollIntoViewIfNeeded();
      await expectFullyInViewport(page, first, 'Trace location');
      expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(width);
    }
    await first.click();
    await expect(page.getByTestId('ide-security-page')).toBeHidden();
    await expect(page.locator('.cm-content').filter({ hasText: 'VerifyTokenInKit' }).first()).toBeVisible();
  });

  test('security page handles 170+ multi-repo findings with scope, relevance filtering, grouping, code snippets, and vertical scrolling', async ({
    page,
  }) => {
    await installSecurityMocks(page, PROJECT_ID, repoRoots);
    await openNamedProjectInIde(page);

    // Open Security from the IDE header.
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const secPage = page.getByTestId('ide-security-page');
    await expect(secPage).toBeVisible({ timeout: 15_000 });
    await expect.poll(() => page.evaluate(() => location.hash)).toBe('#/ide/security');

    // 1. Explicit scan scope + repo breakdown.
    const summaryCard = page.getByTestId('security-scan-summary');
    await expect(summaryCard).toContainText('Scanned all 6 repos');
    await summaryCard.locator('summary.sec-scope-summary').click();
    for (const repoName of REPO_NAMES) {
      await expect(summaryCard.locator('.sec-repo-chips')).toContainText(repoName);
    }

    // 2. Default actionable filtering hides mitigated + unreachable findings with hidden counter.
    await expect(secPage).toContainText('160 actionable · 10 hidden');
    await expect(secPage.getByTestId('security-finding-group').filter({ hasText: 'CVE-2025-66630' })).toHaveCount(0);
    await expect(secPage.getByTestId('security-finding-group').filter({ hasText: 'GO-2026-5932' })).toHaveCount(0);

    // Toggle mitigated chip to reveal CVE-2025-66630 with its Go 1.27 mitigation reason.
    await summaryCard.getByRole('button', { name: /6 mitigated by runtime/ }).click();
    const mitigatedCard = secPage.getByTestId('security-finding-group').filter({ hasText: 'CVE-2025-66630' });
    await expect(mitigatedCard).toHaveCount(1);
    await mitigatedCard.getByRole('button', { name: 'Expand locations' }).click();
    await expect(mitigatedCard).toContainText('Mitigated by Go 1.27 (advisory affects Go < 1.24)');

    // Return to default actionable, then click "Show all" to reveal unreachable GO-2026-5932 too.
    await summaryCard.getByRole('button', { name: /6 mitigated by runtime/ }).click();
    await expect(secPage).toContainText('160 actionable · 10 hidden');
    await secPage.getByRole('button', { name: 'Show all', exact: true }).click();
    await expect(secPage).toContainText('(170 findings)');

    const searchInput = secPage.getByLabel('Search findings');
    await searchInput.fill('GO-2026-5932');
    const unreachableCard = secPage.getByTestId('security-finding-group').filter({ hasText: 'GO-2026-5932' });
    await expect(unreachableCard).toHaveCount(1);
    await expect(unreachableCard).toContainText('Unreachable');

    // Clear search and hide mitigated/unreachable again.
    await secPage.getByRole('button', { name: 'Clear search', exact: true }).click();
    await secPage.getByRole('button', { name: /Hide 10 non-actionable/ }).click();
    await expect(secPage).toContainText('Showing 152 groups (160 findings)');

    // 3. Multi-repo grouping + expanding occurrences.
    const multiRepoGroup = secPage.getByTestId('security-finding-group').filter({ hasText: 'CVE-2025-90001' });
    await expect(multiRepoGroup).toHaveCount(1);
    await expect(multiRepoGroup).toContainText('Found in go_utilities, go_casino_kit, and 4 more…');
    await multiRepoGroup.getByRole('button', { name: 'Expand locations', exact: true }).click();
    await expect(multiRepoGroup.getByRole('button', { name: 'Hide locations', exact: true })).toBeVisible();
    for (const repoName of REPO_NAMES) {
      await expect(multiRepoGroup.locator('.sec-occ-list')).toContainText(repoName);
    }
    await multiRepoGroup.getByRole('button', { name: 'Hide locations', exact: true }).click();

    // 4. Expandable code snippet ("View code") loads mocked file snippet and highlights line 14.
    const sqliGroup = secPage
      .getByTestId('security-finding-group')
      .filter({ hasText: 'go.lang.security.audit.sqli.query-concat' });
    await expect(sqliGroup).toHaveCount(1);
    await sqliGroup.getByRole('button', { name: /Show details for SQL injection/ }).click();
    await sqliGroup.getByRole('button', { name: 'View code', exact: true }).click();
    const snippet = sqliGroup.getByTestId('security-code-snippet');
    await expect(snippet).toBeVisible();
    await expect(snippet).toContainText('mocked-snippet-payload');
    const hitLine = snippet.locator('.sec-code-line.sec-code-hit');
    await expect(hitLine).toHaveCount(1);
    await expect(hitLine.locator('.sec-code-ln')).toHaveText('14');
    await expect(hitLine.locator('.sec-code-text')).toContainText('QueryContext');

    // 5. Switch Group by to Repository, CVE, CWE, and back to Issue / Rule.
    const groupSelect = secPage.getByLabel('Group findings by');
    await groupSelect.selectOption('repo');
    await expect(secPage).toContainText('Showing 6 groups (160 findings)');
    await expect(secPage.getByTestId('security-finding-group')).toHaveCount(6);
    await expect(secPage.getByTestId('security-finding-group').first()).toContainText('go_utilities');

    await groupSelect.selectOption('cve');
    await expect(secPage.getByTestId('security-finding-group').first()).toContainText('CVE-2025-90001');

    await groupSelect.selectOption('cwe');
    await expect(secPage.getByTestId('security-finding-group').filter({ hasText: 'CWE-89' })).toHaveCount(1);
    await expect(secPage.getByTestId('security-finding-group').filter({ hasText: 'CWE-338' })).toHaveCount(1);

    await groupSelect.selectOption('issue');
    await expect(secPage).toContainText('Showing 152 groups (160 findings)');
    await expect(secPage.getByTestId('security-finding-group')).toHaveCount(100);

    // 6. CRITICAL SCROLL CHECK: .page-body overflows and scrolls cleanly to the bottom control.
    const scroller = page.getByTestId('ide-page').locator('.page-body').first();
    const beforeScroll = await scroller.evaluate((el) => ({
      scrollHeight: el.scrollHeight,
      clientHeight: el.clientHeight,
      scrollTop: el.scrollTop,
    }));
    expect(beforeScroll.scrollHeight, '.page-body must overflow vertically with 100+ groups').toBeGreaterThan(
      beforeScroll.clientHeight,
    );

    const afterScroll = await scroller.evaluate((el) => {
      el.scrollTop = el.scrollHeight;
      return {
        scrollTop: el.scrollTop,
        scrollHeight: el.scrollHeight,
        clientHeight: el.clientHeight,
      };
    });
    expect(afterScroll.scrollTop, '.page-body scrollTop must advance when scrolled to bottom').toBeGreaterThan(0);

    const showMoreBtn = secPage.getByRole('button', { name: /Show more findings \(52 more groups\)/ });
    await expectFullyInViewport(page, showMoreBtn, 'Show more findings button');

    // Click "Show more findings" and verify remaining 52 groups render and bottom group is reachable.
    await showMoreBtn.click();
    await expect(secPage.getByTestId('security-finding-group')).toHaveCount(152);
    await scroller.evaluate((el) => {
      el.scrollTop = el.scrollHeight;
    });
    const lastGroup = secPage.getByTestId('security-finding-group').last();
    await expect(lastGroup).toBeVisible();
    const lastBox = await lastGroup.boundingBox();
    expect(lastBox, 'last security finding group should be rendered').not.toBeNull();
    expect(lastBox!.y).toBeGreaterThanOrEqual(0);
    expect(lastBox!.y).toBeLessThan(page.viewportSize()!.height);

    // 7. Zero horizontal page overflow.
    await expectNoHorizontalOverflow(page);
    const noHorizOverflow = await page.evaluate(
      () => document.documentElement.scrollWidth <= window.innerWidth,
    );
    expect(noHorizOverflow, 'documentElement.scrollWidth must not exceed window.innerWidth').toBe(true);
  });

  test('sidebar navigation preserves IDE Security route and active filters across IDE -> Agents -> IDE', async ({
    page,
  }) => {
    await installSecurityMocks(page, PROJECT_ID, repoRoots);
    await openNamedProjectInIde(page);

    // Go to IDE Security and set both search filter and Group by selection.
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const secPage = page.getByTestId('ide-security-page');
    await expect(secPage).toBeVisible({ timeout: 15_000 });
    await expect.poll(() => page.evaluate(() => location.hash)).toBe('#/ide/security');

    await secPage.getByLabel('Search findings').fill('CWE-89');
    await secPage.getByLabel('Group findings by').selectOption('cwe');
    await expect(secPage.getByTestId('security-finding-group')).toHaveCount(1);
    await expect(secPage.getByTestId('security-finding-group').first()).toContainText('CWE-89');

    // Click Agents in the sidebar rail and verify route switches away from IDE Security.
    await page.getByTestId('rail-agents').click();
    await expect.poll(() => page.evaluate(() => location.hash)).toMatch(/^#\/agents(?:\/|$)/);
    await expect(secPage).toHaveCount(0);

    // Click IDE in the sidebar rail and verify Otto restores #/ide/security with state preserved.
    await page.getByTestId('rail-ide').click();
    await expect.poll(() => page.evaluate(() => location.hash)).toBe('#/ide/security');
    await expect(secPage).toBeVisible({ timeout: 15_000 });
    await expect(secPage.getByLabel('Search findings')).toHaveValue('CWE-89');
    await expect(secPage.getByLabel('Group findings by')).toHaveValue('cwe');
    await expect(secPage.getByTestId('security-finding-group')).toHaveCount(1);
    await expect(secPage.getByTestId('security-finding-group').first()).toContainText('CWE-89');
  });

  test('IDE file tree does not auto-jump on tab click and Select Opened File crosshair reveals the active file', async ({
    page,
  }) => {
    const utilRoot = repoRoots[0];
    const internalDir = join(utilRoot, 'internal');
    const authDir = join(utilRoot, 'internal', 'auth');
    const tokenFile = join(utilRoot, 'internal', 'auth', 'token.go');
    const pkgDir = join(utilRoot, 'pkg');
    const utilDir = join(utilRoot, 'pkg', 'util');
    const helperFile = join(utilRoot, 'pkg', 'util', 'helper.go');

    await openNamedProjectInIde(page);

    // 1. Crosshair button is present in the IDE File Tree header.
    const selectOpenedBtn = page.getByTestId('ide-tree-select-opened-file');
    await expect(selectOpenedBtn).toBeVisible({ timeout: 15_000 });

    // 2. "Always select opened file" defaults to OFF in the Files ⋯ menu.
    await page.getByTestId('ide-project-tree-more').click();
    const alwaysSelectItem = page.getByRole('menuitemcheckbox', {
      name: 'Always select opened file',
      exact: true,
    });
    await expect(alwaysSelectItem).toBeVisible();
    await expect(alwaysSelectItem).toHaveAttribute('aria-checked', 'false');
    await page.keyboard.press('Escape');
    await expect(alwaysSelectItem).toHaveCount(0);

    // 3. Open two files in separate nested directories, then collapse both directories.
    const primaryRoot = page.getByRole('treeitem').filter({ hasText: 'go_utilities' }).first();
    await expect(primaryRoot).toBeVisible();
    if (await primaryRoot.getAttribute('aria-expanded') !== 'true') await primaryRoot.click();
    await ensureDirExpanded(page, internalDir, true);
    await ensureDirExpanded(page, authDir, true);
    await treeRow(page, tokenFile).click();
    await expect(page.locator('.ide-editor-area .cm-content').first()).toContainText('VerifyToken', {
      timeout: 15_000,
    });

    await ensureDirExpanded(page, pkgDir, true);
    await ensureDirExpanded(page, utilDir, true);
    await treeRow(page, helperFile).click();
    await expect(page.locator('.ide-editor-area .cm-content').first()).toContainText('FormatID', {
      timeout: 15_000,
    });

    await ensureDirExpanded(page, internalDir, false);
    await ensureDirExpanded(page, pkgDir, false);
    await expect(treeRow(page, tokenFile)).toHaveCount(0);
    await expect(treeRow(page, helperFile)).toHaveCount(0);

    // 4. Clicking the token.go tab must NOT auto-expand collapsed directories.
    const tokenTab = page
      .getByTestId('ide-tabs-strip')
      .getByRole('tab')
      .filter({ hasText: 'token.go' })
      .first();
    await tokenTab.click();
    await expect(page.locator('.ide-editor-area .cm-content').first()).toContainText('VerifyToken', {
      timeout: 15_000,
    });
    await page.waitForTimeout(500); // ui-guards: allow — absence: tab click must not auto-expand collapsed dir
    await expect(treeRow(page, internalDir)).toHaveAttribute('aria-expanded', 'false');
    await expect(treeRow(page, tokenFile)).toHaveCount(0);

    // 5. Clicking the crosshair "Select Opened File" button expands folders and reveals token.go.
    await expect(selectOpenedBtn).toBeEnabled();
    await selectOpenedBtn.click();
    await expect(treeRow(page, internalDir)).toHaveAttribute('aria-expanded', 'true', { timeout: 10_000 });
    await expect(treeRow(page, authDir)).toHaveAttribute('aria-expanded', 'true', { timeout: 10_000 });
    await expect(treeRow(page, tokenFile)).toBeVisible({ timeout: 10_000 });
    await expect(treeRow(page, tokenFile)).toHaveAttribute('aria-selected', 'true');
  });
});
