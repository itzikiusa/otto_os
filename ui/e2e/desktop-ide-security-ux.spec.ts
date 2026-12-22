import { test, expect, type Page, type TestInfo, type Locator } from '@playwright/test';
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
import { checkSavedReportAccess } from './saved-report-access';
import { apiCtx } from './seed';
import { checkOverviewFixture, OVERVIEW_QUERY, recordedOverview } from './security-overview-fixture';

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

  // The daemon's recorded overview (verifier_catalog and every other field it
  // sends), with this report's scans and settings on top.
  const overview: ProjectScans = {
    ...recordedOverview(),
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

// Opt into full viewport evidence without retaining dozens of images on every CI run.
async function captureReport(page: Page, info: TestInfo, name: string, anchor: Locator) {
  if (!process.env.OTTO_E2E_REPORT_VISUALS) return;
  const viewport = page.viewportSize()!;
  const previous = await page.evaluate(() => matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light');
  for (const [width, scheme] of [[1280, 'light'], [1280, 'dark'], [390, 'light'], [390, 'dark']] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    await expect(page.locator('html')).toHaveAttribute('data-scheme', scheme);
    await page.setViewportSize({ width, height: 844 });
    await anchor.evaluate(el => el.scrollIntoView({ block: 'center' }));
    await expectNoHorizontalOverflow(page);
    await expect(anchor).toBeInViewport();
    await page.screenshot({ animations: 'disabled', path: info.outputPath('report-' + name + '-' + width + '-' + scheme + '.png') });
  }
  await page.emulateMedia({ colorScheme: previous });
  await page.setViewportSize(viewport);
}

async function openNamedProjectInIde(page: Page, projectName = PROJECT_NAME): Promise<void> {
  await page.goto('/#/ide');
  await expect(page.locator('.shell')).toBeVisible({ timeout: 20_000 });
  // The switcher mounts with no target before the IDE restores the project.
  // Opening it then races restoration, which detaches an open menu on WebKit.
  await expect(page.getByTestId('ide-project-tree')).toBeVisible({ timeout: 20_000 });
  const switcher = page.getByTestId('ide-target-switcher');
  await expect(switcher).toBeVisible({ timeout: 20_000 });
  const currentText = (await switcher.textContent()) ?? '';
  if (!currentText.includes(projectName)) {
    await switcher.click();
    await page.getByTestId('ide-named-project-option').filter({ hasText: projectName }).first().click();
  }
  await expect(switcher).toContainText(projectName, { timeout: 20_000 });
}

async function mockReviewWorkspace(page: Page) {
  const workspace = { id: 'review-workspace', name: 'Reviews', root_path: baseDir, role: 'owner' };
  await page.addInitScript(id => localStorage.setItem('otto_workspace', id), workspace.id);
  await page.route('**/api/v1/workspaces', route => route.fulfill({ json: [workspace] }));
  await page.route('**/security-targets', route => route.fulfill({ json: [] }));
  await page.route('**/thread-flows?limit=100', route => route.fulfill({ json: { runs: [] } }));
  return workspace.id;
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
      // The return-to-location case opens an actual column on line 51.
      writeFileSync(join(root, 'README.md'), `# ${name}\n` + 'Sample text\n'.repeat(52));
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
    const live = await ctx.get(`${base}/api/v1/ide/projects/${PROJECT_ID}/security${OVERVIEW_QUERY}`);
    expect(live.ok()).toBe(true);
    checkOverviewFixture(await live.json() as ProjectScans, baseDir);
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

  test('report controls explain saved views, CI decisions and producer rules before first use', async ({ page }, info) => {
    await installSecurityMocks(page, PROJECT_ID, repoRoots, overview => { overview.scans = []; });
    const writes: string[] = [];
    page.on('request', req => {
      if (req.url().includes('/security/') && req.method() !== 'GET') writes.push(req.method());
    });
    await openNamedProjectInIde(page);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    for (const step of ['first-report', 'settings']) {
      if (step === 'settings') {
        await page.getByTestId('page-header').getByRole('button', { name: 'Settings', exact: true }).click();
        await expect(panel.getByTestId('security-settings-panel')).toBeVisible();
      }
      const guide = panel.getByText('What changes a report or a build?', { exact: true });
      await guide.press('Enter');
      const explanation = panel.locator('dl').filter({ hasText: 'CI policy' });
      await expect(explanation.locator('dt')).toHaveText(['Saved view', 'CI policy', 'Detection rule']);
      await expect(explanation).toContainText('on this device');
      await expect(explanation).toContainText('can fail a build');
      await expect(explanation).toContainText('can’t edit');
      await captureReport(page, info, step, explanation);
    }
    expect(writes).toEqual([]);
  });

  test('Settings and API Routes opened from a scrolled report come into view', async ({ page }) => {
    await installSecurityMocks(page, PROJECT_ID, repoRoots);
    await openNamedProjectInIde(page);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    await expect(panel.getByTestId('security-finding-group').first()).toBeVisible({ timeout: 15_000 });
    const header = page.getByTestId('page-header');
    const scroller = page.locator('.page-body').filter({ has: panel });
    const toBottom = async () => {
      await scroller.evaluate(el => { el.scrollTop = el.scrollHeight; });
      await expect.poll(() => scroller.evaluate(el => el.scrollTop)).toBeGreaterThan(400);
    };

    // Its top edge, not one stray pixel: the panel starts where the reader looks.
    const expectAtTop = (id: string) => expect.poll(() => panel.getByTestId(id).evaluate(el => {
      const top = el.getBoundingClientRect().top;
      return top >= 0 && top < innerHeight / 2;
    })).toBe(true);

    await toBottom();
    await header.getByRole('button', { name: 'Settings', exact: true }).click();
    await expectAtTop('security-settings-panel');

    await header.getByRole('button', { name: 'Settings', exact: true }).click();
    await expect(panel.getByTestId('security-settings-panel')).toHaveCount(0);
    await toBottom();
    await header.getByRole('button', { name: 'API routes', exact: true }).click();
    await expectAtTop('security-routes-panel');
  });

  // The daemon's overview carries `verifier_catalog`, where C and C++ share one
  // module. Keyed by module, the catalog threw while rendering, so Settings
  // mounted nothing and stayed pressed. Use the daemon's recorded catalog,
  // not a hand-written one, at the reporter's window size.
  test('Settings opens with the daemon’s real overview and never fails silently', async ({ page }, info) => {
    await page.setViewportSize({ width: 1560, height: 900 });
    const errors: string[] = [];
    page.on('pageerror', e => errors.push(e.message));
    // The daemon's catalog: beforeAll checks the recording against it.
    const catalog = recordedOverview().verifier_catalog!;
    expect(catalog.languages.length).toBeGreaterThan(1);
    let current = catalog;
    await installSecurityMocks(page, PROJECT_ID, repoRoots, overview => {
      Object.defineProperty(overview, 'verifier_catalog', { enumerable: true, get: () => current });
    });
    await openNamedProjectInIde(page);
    const ideSecurity = page.getByRole('button', { name: 'Security', exact: true });
    await ideSecurity.click();
    const panel = page.getByTestId('ide-security-page');
    await expect(panel.getByTestId('security-finding-group').first()).toBeVisible({ timeout: 15_000 });
    const header = page.getByTestId('page-header');
    const settingsButton = header.getByRole('button', { name: 'Settings', exact: true });
    const scroller = page.locator('.page-body').filter({ has: panel });
    const settingsPanel = panel.getByTestId('security-settings-panel');
    const atTop = (target: Locator) => expect.poll(() => target.evaluate(el => {
      const top = el.getBoundingClientRect().top;
      return top >= 0 && top < innerHeight / 2;
    })).toBe(true);

    // Unscrolled, then from the bottom of the report.
    for (const scrolled of [false, true]) {
      if (scrolled) await scroller.evaluate(el => { el.scrollTop = el.scrollHeight; });
      await expect(settingsButton).toHaveAttribute('aria-expanded', 'false');
      await settingsButton.click();
      await expect(settingsPanel).toBeVisible();
      await atTop(settingsPanel);
      // Only the report scrolls: the header and its Settings button stay on screen.
      await expect(settingsButton).toBeInViewport({ ratio: 1 });
      await expect(settingsButton).toHaveAttribute('aria-expanded', 'true');
      const coverage = settingsPanel.getByTestId('security-verifier-catalog');
      await coverage.locator('summary').click();
      for (const lang of catalog.languages) await expect(coverage).toContainText(lang.language);
      if (scrolled) await captureReport(page, info, 'settings-open', settingsPanel);
      await settingsButton.click();
      await expect(settingsPanel).toHaveCount(0);
    }

    // Left open, then the page is left and reopened: it starts closed, so the
    // first click opens it rather than closing a panel above the fold.
    await settingsButton.click();
    await expect(settingsPanel).toBeVisible();
    await header.getByRole('button', { name: /Back to IDE/ }).click();
    await ideSecurity.click();
    await expect(panel.getByTestId('security-finding-group').first()).toBeVisible({ timeout: 15_000 });
    await expect(settingsPanel).toHaveCount(0);
    await expect(settingsButton).toHaveAttribute('aria-expanded', 'false');
    await settingsButton.click();
    await expect(settingsPanel).toBeVisible();
    expect(errors).toEqual([]);

    // Any panel that still throws says so in its place, with Retry, in view.
    await settingsButton.click();
    current = { ...catalog, languages: [catalog.languages[0], catalog.languages[0]] };
    await page.reload();
    await expect(panel.getByTestId('security-finding-group').first()).toBeVisible({ timeout: 15_000 });
    await scroller.evaluate(el => { el.scrollTop = el.scrollHeight; });
    await settingsButton.click();
    const failed = panel.getByTestId('security-panel-failed');
    await expect(failed).toBeVisible();
    await expect(failed).toContainText('Couldn’t show security settings');
    await atTop(failed);
    await expect(settingsButton).toBeInViewport({ ratio: 1 });
    await captureReport(page, info, 'settings-render-failure', failed);
    current = catalog;
    await failed.getByRole('button', { name: 'Retry' }).click();
    await expect(settingsPanel).toBeVisible();
    await expect(failed).toHaveCount(0);
  });

  test('an empty custom scope cannot silently start a project scan', async ({ page }) => {
    await installSecurityMocks(page, PROJECT_ID, repoRoots, overview => { overview.scans = []; });
    let started = 0;
    await page.route('**/security/scans', route => { started++; return route.abort(); });
    await openNamedProjectInIde(page);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    await panel.getByLabel('Scan scope').selectOption('__custom__');
    for (const box of await panel.locator('.sec-custom-scope input').all()) await box.uncheck();
    await expect(panel.getByRole('button', { name: 'Done' })).toBeDisabled();
    const start = panel.getByRole('button', { name: 'Scan now' });
    await expect(start).toBeDisabled();
    await panel.getByRole('button', { name: 'Reset to all' }).click();
    await expect(start).toBeEnabled();
    expect(started).toBe(0);
  });

  test('selection is paged and review decisions can be inspected without duplicating alerts', async ({ page }) => {
    await installSecurityMocks(page, PROJECT_ID, repoRoots, (_, detail) => {
      const one = detail.findings[0];
      detail.findings = Array.from({ length: 152 }, (_, i) => ({
        ...one, rule: `item-${i}`, title: `Item ${i}`, fingerprint: `id-${i}`, cve_ids: [], relevance: 'applicable',
      }));
      detail.scan.count = 154;
      detail.finding_count = 152;
      detail.annotations.in_progress = { 'id-0': { repo_id: 'r', number: 25 } };
      detail.annotations.suppressions = { 'id-1': 'Already reviewed' };
      detail.annotations.false_positives = ['id-1'];
    });
    await openNamedProjectInIde(page);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    await expect(panel).toContainText('1 in progress · 1 not relevant');
    const groups = panel.getByTestId('security-finding-group');
    await expect(groups).toHaveCount(100);
    const totals = panel.getByTestId('security-report-counts');
    await totals.locator('summary').click();
    await expect(totals).toContainText('154 saved · 152 loaded · 150 matching across all pages');
    await expect(totals).toContainText('Review counts cover loaded rows only.');
    await expect(totals).toContainText('Loaded report · 150 open · 2 reviewed');
    await totals.locator('summary').click();
    await groups.first().getByRole('checkbox').check();
    await panel.getByRole('button', { name: 'Select displayed groups' }).click();
    await expect(panel).toContainText('100 findings selected');
    await panel.getByRole('button', { name: 'Select all matching' }).click();
    await expect(panel).toContainText('150 findings selected · 50 outside displayed groups');
    await panel.getByRole('button', { name: 'Clear selection' }).click();
    await panel.getByRole('button', { name: 'Include reviewed findings' }).click();
    const tracked = groups.filter({ hasText: 'Item 0' }).first();
    await tracked.locator('.sec-row-toggle').click();
    await expect(tracked.getByRole('button', { name: 'In progress · PR #25' })).toBeVisible();
    await expect(tracked.getByRole('button', { name: 'Follow up…' })).toHaveCount(0);
    await expect(tracked.getByRole('checkbox')).toBeDisabled();
    const filter = panel.getByRole('combobox', { name: 'Review status' });
    await filter.selectOption('in_progress');
    await expect(groups).toHaveCount(1);
    await expect(groups).toContainText('Item 0');
    await filter.selectOption('false_positive');
    await expect(groups).toHaveCount(1);
    await expect(groups).toContainText('Item 1');
    await expect(groups).toContainText('False positive');
    await panel.getByRole('button', { name: 'Back to open findings' }).click();
    await expect(filter).toHaveCount(0);
    await expect(groups).toHaveCount(100);
    await panel.getByRole('button', { name: 'Include reviewed findings' }).click();
    await expect(filter).toHaveValue('all');
  });

  test('saved report accessibility covers search, dialogs, recovery, long labels and keyboard focus', async ({ page }, info) => {
    await installSecurityMocks(page, PROJECT_ID, repoRoots, (_, report) => {
      report.findings = [1, 2].map((line): SecurityFinding => ({
        fingerprint: 'display-' + line, path: 'examples/' + 'sample'.repeat(15) + '.fixture',
        line, root: repoRoots[0], engine: 'demo', check: 'license', severity: 'medium',
        rule: 'example', title: 'Example terms', description: 'Example report metadata',
        package_name: 'example-' + 'a'.repeat(130), fix: '',
      }));
      report.scan.count = report.finding_count = 2;
    });
    await page.route('**/api/v1/ide/fs/file?*', route =>
      new URL(route.request().url()).searchParams.get('path')?.endsWith('.fixture')
        ? route.fulfill({ status: 404, json: { message: 'Moved' } }) : route.fallback());
    await openNamedProjectInIde(page);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    await checkSavedReportAccess(page, info);
  });

  test('20 saved groups reconcile eight locations, two fixes and mixed review decisions', async ({ page }, info) => {
    // Simulate the reported shape. We do not have the original saved rows.
    await installSecurityMocks(page, PROJECT_ID, repoRoots, (_, report) => {
      report.findings = Array.from({ length: 27 }, (_, i): SecurityFinding => ({
        fingerprint: 'sample-' + i, path: i < 8 ? 'grouped-' + i + '.fixture' : 'single-' + i + '.fixture',
        line: 1, root: repoRoots[0], engine: 'demo', check: 'vulnerability',
        severity: i === 7 ? 'low' : i < 8 ? 'high' : 'medium',
        rule: i < 8 ? 'shared' : 'single-' + i, title: i < 8 ? 'Shared example' : 'Single ' + i,
        description: '', package_name: 'example', installed_version: '1',
        fix: i >= 8 ? '' : i % 2 ? 'Edition B' : 'Edition A', fixed_version: i >= 8 ? null : i % 2 ? '3' : '2',
        reachability: { state: i % 2 ? 'dependency_only' : 'called', truncated: false, steps: [] },
      }));
      report.scan.count = report.finding_count = report.findings.length;
      report.annotations.in_progress = { 'sample-0': { repo_id: 'demo', number: 9 } };
      report.annotations.suppressions = { 'sample-1': 'Already reviewed' };
      report.annotations.false_positives = ['sample-1'];
    });
    await openNamedProjectInIde(page);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    const counts = panel.getByTestId('security-report-counts');
    await expect(counts).toContainText('Showing 20 groups (25 findings)');
    await counts.locator('summary').press('Enter');
    await expect(counts).toContainText('27 saved · 27 loaded · 25 matching across all pages');
    await expect(counts).toContainText('Loaded report · 25 open · 2 reviewed (1 in progress · 1 not relevant, including 1 false positive)');
    await expect(counts).toContainText('Current view · 25 open · 0 reviewed');
    await panel.getByRole('button', { name: 'Include reviewed findings' }).click();
    await expect(counts).toContainText('Showing 20 groups (27 findings)');
    const groups = panel.getByTestId('security-finding-group');
    await expect(groups).toHaveCount(20);
    const group = groups.filter({ hasText: 'Shared example' });
    await expect(group).toContainText('Mixed evidence');
    await group.getByRole('button', { name: 'Expand locations' }).press('Enter');
    await expect(group).toContainText('8 occurrences · 8 recorded locations · 2 reported fixes');
    await expect(group).toContainText('6 open · 1 in progress · 1 not relevant');
    const child = group.locator('.sec-occ');
    await expect(child).toHaveCount(8);
    await captureReport(page, info, 'grouped', group.getByRole('region', { name: 'Review guidance' }));
    await expect(child.filter({ hasText: 'Edition B' }).filter({ hasText: 'Dependency only' })).toHaveCount(4);
    await expect(child.filter({ hasText: 'Edition A' }).filter({ hasText: 'Symbol called' })).toHaveCount(4);
    await expect(child.getByRole('checkbox', { disabled: true })).toHaveCount(2);
    await group.getByRole('checkbox').first().check();
    await expect(panel).toContainText('6 findings selected');
    await panel.getByRole('button', { name: 'Clear selection' }).click();
    await panel.getByLabel('Search findings').fill('grouped-');
    await expect(counts).toContainText('Showing 1 group (8 findings)');
    await expect(counts).toContainText('Current view · 6 open · 2 reviewed');
    await counts.screenshot({ path: info.outputPath('saved-report-counts.png') });
    await captureReport(page, info, 'counts', counts);
    await panel.getByLabel('Group findings by').selectOption('flat');
    await expect(counts).toContainText('Showing 8 groups (8 findings)');
    await panel.getByRole('button', { name: /^Filters/ }).click();
    await panel.getByRole('checkbox', { name: 'Hide Low', exact: true }).check();
    await expect(counts).toContainText('Current view · 5 open · 2 reviewed');
    await captureReport(page, info, 'hidden', counts);
    await panel.getByLabel('Review status').selectOption('in_progress');
    await expect(counts).toContainText('Current view · 0 open · 1 reviewed (1 in progress · 0 not relevant)');
    await expect(counts).toContainText('1 hidden by severity');
    await expect(panel.getByTestId('security-category-pills')).toContainText('All (1)');
    await expect(panel.getByRole('group', { name: 'Filter by severity' }).locator('.high strong')).toHaveText('1');
    await expect(groups).toHaveCount(1);
    await panel.getByLabel('Review status').selectOption('false_positive');
    await expect(counts).toContainText('Current view · 0 open · 1 reviewed (0 in progress · 1 not relevant, including 1 false positive)');
    await expect(counts).toContainText('Loaded report · 25 open · 2 reviewed');
  });

  test('returning to a saved occurrence restores both pages and focus exactly once', async ({ page }) => {
    await installSecurityMocks(page, PROJECT_ID, repoRoots, (_, detail) => {
      const row: SecurityFinding = {
        fingerprint: 'row', engine: 'sarif', check: 'sast', severity: 'low', root: repoRoots[0],
        path: 'README.md', line: 1, rule: 'Formatting', title: 'Formatting', description: '', fix: '',
        sarif_source: { name: 'Example formatter', version: '1.2', start_column: 5 },
      };
      detail.findings = [
        ...Array.from({ length: 101 }, (_, i): SecurityFinding => ({
          ...row, severity: 'medium', rule: `entry-${i}`, fingerprint: `entry-${i}`,
        })),
        ...Array.from({ length: 52 }, (_, i) => ({ ...row, line: i + 1, fingerprint: `row-${i}` })),
      ];
      detail.scan.count = detail.finding_count = detail.findings.length;
    });
    await openNamedProjectInIde(page);
    const open = page.getByRole('button', { name: 'Security', exact: true });
    const panel = page.getByTestId('ide-security-page');
    const groups = panel.getByTestId('security-finding-group');
    await open.click();
    await expect(groups).toHaveCount(100);
    await panel.getByRole('button', { name: /Show more findings/ }).click();
    await expect(groups).toHaveCount(102);
    const group = groups.last();
    await group.getByRole('button', { name: 'Expand locations' }).click();
    await group.getByRole('button', { name: /Show 2 more/ }).click();
    const occurrence = group.locator('.sec-occ').filter({ hasText: 'README.md:51:5' });
    const location = occurrence.locator('.sec-location');
    await expect(occurrence).toContainText('Imported from Example formatter 1.2');
    await location.click();
    await expect(panel).toBeHidden();
    await open.click();
    await expect(location).toBeFocused();
    await expect(location).toBeInViewport();
    await expect(groups).toHaveCount(102);
    await expect(group.locator('.sec-occ')).toHaveCount(52);
    await occurrence.getByRole('button', { name: 'Ask an agent to fix' }).click();
    await expect(panel).toBeHidden();
    await open.click();
    await expect(location).toBeFocused();
    await page.getByRole('button', { name: 'Back to IDE' }).click();
    await open.click();
    await expect(groups).toHaveCount(100);
    await expect(panel.locator('.sec-occ')).toHaveCount(0);
  });

  test('returning to a saved occurrence from a linked PR preserves the reviewed list', async ({ page }) => {
    await installSecurityMocks(page, PROJECT_ID, repoRoots, (_, detail) => {
      detail.annotations.in_progress = { [detail.findings[20].fingerprint]: { repo_id: 'fixture', number: 25 } };
    });
    await openNamedProjectInIde(page);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    await panel.getByRole('button', { name: 'Include reviewed findings' }).click();
    await panel.getByRole('combobox', { name: 'Review status' }).selectOption('in_progress');
    const pr = panel.getByRole('button', { name: 'In progress · PR #25' });
    await pr.click();
    await expect(page).toHaveURL(/#\/git\/fixture\/pr\/25/);
    await expect(panel).toBeHidden();
    await page.goBack();
    await expect(panel.locator('.sec-occ').filter({ hasText: 'In progress · PR #25' }).locator('.sec-location')).toBeFocused();
    await expect(pr).toBeVisible();
  });

  test('a saved occurrence hidden by review does not reopen after filters change', async ({ page }) => {
    const suppressions: Record<string, string> = {};
    await installSecurityMocks(page, PROJECT_ID, repoRoots, (_, detail) => {
      detail.findings = [1, 2, 3].map(line => ({
        ...detail.findings[0], fingerprint: `row-${line}`, path: 'README.md', line, relevance: 'applicable',
      }));
      detail.annotations.suppressions = suppressions;
    });
    await openNamedProjectInIde(page);
    const open = page.getByRole('button', { name: 'Security', exact: true });
    const panel = page.getByTestId('ide-security-page');
    const expand = panel.getByRole('button', { name: 'Expand locations' });
    await open.click();
    await expand.click();
    await panel.locator('.sec-location').filter({ hasText: 'README.md:2' }).click();
    await expect(panel).toBeHidden();
    suppressions['row-2'] = 'Already reviewed';
    await open.click();
    await expect(expand).toBeVisible();
    await panel.getByRole('button', { name: 'Include reviewed findings' }).click();
    await expect(expand).toBeVisible();
    await expect(panel.locator('.sec-occ')).toHaveCount(0);
    await expand.click();
    await expect(panel.locator('.sec-occ')).toHaveCount(3);
  });

  test('saved coverage distinguishes unavailable checks from measured zero and rejects a different report', async ({ page }, info) => {
    await mockReviewWorkspace(page);
    await installSecurityMocks(page, PROJECT_ID, repoRoots);
    await openNamedProjectInIde(page);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    await panel.locator('.sec-scope-summary').click();
    const coverage = panel.getByTestId('saved-coverage');
    await expect(coverage).toContainText('Per-language coverage is unrecorded');
    const rows = repoRoots.map(repository => ({
      repository, language: 'Go', producer: 'Fixture', family: 'sca', version: '1', status: 'complete', findings: 0,
    }));
    const saved = { version: 1, report: SCAN_ID, rows: [
      ...rows, { ...rows[0], language: 'Java', status: 'unavailable', version: null, findings: null },
    ] };
    const select = (data: object) => coverage.locator('input[type=file]').setInputFiles({
      name: 'coverage.json', mimeType: 'application/json', buffer: Buffer.from(JSON.stringify(data)),
    });
    await select({ ...saved, report: 'other' });
    await expect(coverage).toContainText('different report');
    await select(saved);
    await expect(coverage.getByText('Complete · 0 findings', { exact: true }).first()).toBeVisible();
    await captureReport(page, info, 'coverage', coverage);
    await coverage.getByRole('checkbox', { name: 'Incomplete in this file (1)', exact: true }).check();
    await expect(coverage.locator('li')).toHaveCount(1);
    await expect(coverage.locator('li')).toContainText('Java');
    await expect(coverage.locator('li')).toContainText('Unavailable');
    await expect(coverage.locator('li')).not.toContainText('0 findings');
    await coverage.screenshot({ path: info.outputPath('checked-coverage.png') });
    const savedFile = page.waitForEvent('download');
    await coverage.getByRole('button', { name: 'Export coverage JSON' }).click();
    const { readFile } = await import('node:fs/promises');
    const filePath = await (await savedFile).path();
    expect(JSON.parse(await readFile(filePath, 'utf8'))).toEqual(saved);
    await coverage.getByRole('button', { name: 'Clear', exact: true }).click();
    await expect(coverage).toContainText('Per-language coverage is unrecorded');
  });

  test('review history retries independently and stays loaded across report switches', async ({ page }) => {
    await mockReviewWorkspace(page);
    await installSecurityMocks(page, PROJECT_ID, repoRoots, overview => {
      overview.scans.push({ ...overview.scans[0], id: 'earlier', count: 175, created_at: '2026-11-01T10:00:00Z' });
    });
    let attempts = 0;
    await page.route('**/thread-flows?limit=100', route => {
      // Not a 5xx: the client silently retries those while the daemon is warming
      // up (daemonReads), so the failure would never reach the page.
      if (++attempts === 1) return route.fulfill({ status: 400, json: { message: 'Unavailable' } });
      return route.fulfill({ json: { runs: [{
        id: 'history-1', root_session_id: null, status: 'completed', title: 'Prior review',
        created_at: '2026-11-02T10:00:00Z', config: { security: { targets: [], repos: [repoRoots[0]] } },
      }] } });
    });
    await openNamedProjectInIde(page);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    await expect(panel.getByText('Couldn’t load recent security reviews')).toBeVisible();
    await panel.getByRole('button', { name: 'Retry', exact: true }).click();
    const reviews = panel.getByTestId('ide-security-reviews');
    await reviews.locator('summary').click();
    // A review without a lead thread opens too: Factory shows the run itself.
    await expect(reviews.getByRole('button', { name: /Prior review/ })).toBeEnabled();
    await panel.locator('.sec-scope-summary').click();
    await expect(panel.getByText('Running app (DAST)')).toBeVisible();
    await expect(panel.getByText('Edge / CDN')).toBeVisible();
    await panel.locator('summary').filter({ hasText: 'Finding trend' }).click();
    await expect(panel.getByText('5 fewer reported findings')).toBeVisible();
    await expect(panel.locator('meter')).toHaveCount(2);
    await page.route('**/security/scans/earlier', route => route.fulfill({ status: 404, json: { message: 'No report' } }));
    const picker = panel.getByRole('combobox', { name: 'Report', exact: true });
    await picker.selectOption('earlier');
    await expect(panel.getByText('Couldn’t load report')).toBeVisible();
    await picker.selectOption(SCAN_ID);
    await expect(panel.getByTestId('security-scan-summary')).toBeVisible();
    await expect(reviews.getByRole('button', { name: /Prior review/ })).toBeVisible();
    expect(attempts).toBe(2);
  });

  async function openHistoricalReport(page: Page) {
    const files = [
      { path: 'crypto/crypto_test.go', label: 'Test file' },
      { path: 'testsutil/mysql_init_ms.go', label: 'Test helper' },
    ];
    await installSecurityMocks(page, PROJECT_ID, repoRoots, (_, report) => {
      report.findings = files.map(({ path }, index): SecurityFinding => ({
        fingerprint: `history-${index}`, check: 'secret', engine: 'gitleaks', severity: 'high',
        root: repoRoots[0], path, line: 10, rule: 'example', title: 'Example historical finding', fix: '',
        description: "Gitleaks rule 'example' detected a potential secret in git history (commit be68f83b). Secret values are redacted and never persisted.",
      }));
      report.scan.count = files.length;
      report.finding_count = files.length;
      report.scan.engines = [{ ...report.scan.engines[0], name: 'gitleaks' }];
    });
    const requests: string[] = [];
    await page.route('**/api/v1/ide/fs/file?*', route => {
      const path = new URL(route.request().url()).searchParams.get('path') ?? '';
      // The IDE may also open the disposable project's README on startup.
      if (!files.some(file => path.endsWith(file.path))) return route.fallback();
      requests.push(path);
      return route.fulfill({ status: 404, json: { message: 'File missing' } });
    });
    await openNamedProjectInIde(page);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const group = page.getByTestId('security-finding-group');
    await group.getByRole('button', { name: 'Expand locations' }).click();
    return { group, files, requests };
  }

  test('historical findings distinguish test files from helpers and explain missing checkout files', async ({ page }, info) => {
    const { group, files, requests } = await openHistoricalReport(page);
    await expect(group.getByRole('button', { name: 'View code', exact: true })).toHaveCount(0);
    for (const { path, label } of files) {
      const location = group.locator('.sec-occ').filter({ hasText: path });
      await expect(location).toContainText(label);
      await expect(location).toContainText('Git history');
      await expect(location).toContainText('be68f83b');
      await expect(location.getByRole('button', { name: 'View current code' })).toBeVisible();
    }
    expect(requests).toEqual([]);
    const first = group.locator('.sec-occ').filter({ hasText: files[0].path });
    await first.getByRole('button', { name: 'View current code' }).click();
    const snippet = first.getByTestId('security-code-snippet');
    await expect(snippet).toContainText(/current checkout/i);
    await snippet.getByRole('button', { name: 'Retry', exact: true }).click();
    const expected = join(repoRoots[0], files[0].path);
    await expect.poll(() => requests).toEqual([expected, expected]);
    await expect(snippet).toContainText(/current checkout/i);
    await group.screenshot({ path: info.outputPath('history-checkout.png'), animations: 'disabled' });
  });

  test('opening a missing historical location in the IDE keeps the report visible', async ({ page }) => {
    const { group, files, requests } = await openHistoricalReport(page);
    const location = group.locator('.sec-occ').filter({ hasText: files[1].path });
    await location.getByRole('button', { name: 'Open current file in IDE', exact: true }).click();
    const snippet = location.getByTestId('security-code-snippet');
    await expect(snippet).toContainText(/current checkout/i);
    await expect(snippet).toContainText('be68f83b');
    await expect(snippet.getByRole('button', { name: 'Retry', exact: true })).toBeVisible();
    await expect(page).toHaveURL(/#\/ide\/security$/);
    await expect(group).toBeVisible();
    expect(requests).toEqual([join(repoRoots[0], files[1].path)]);
  });

  test('an unavailable saved location retries in place and opens only its original root', async ({ page }, info) => {
    const path = 'reports/example.ts';
    const destination = join(repoRoots[1], path);
    await installSecurityMocks(page, PROJECT_ID, repoRoots, (_, report) => {
      report.findings = [{
        fingerprint: 'desk', engine: 'sarif', sarif_source: { name: 'Desk', start_column: 3 },
        check: 'license', severity: 'medium', root: repoRoots[1], path, line: 2, rule: 'Example',
        title: 'Example entry', description: 'Example report metadata', fix: '',
      }];
      report.scan.count = report.finding_count = 1;
    });
    const reads: string[] = [];
    await page.route('**/api/v1/ide/fs/file?*', route => {
      const params = new URL(route.request().url()).searchParams;
      const target = params.get('path') ?? '';
      if (!target.endsWith(path)) return route.fallback();
      // The project store can spell the same macOS temporary root as /var.
      reads.push(target.replace(/^\/private(?=\/var\/)/, ''));
      if (reads.length < 3) return route.fulfill({ status: reads.length === 1 ? 404 : 403, json: { message: 'Unavailable' } });
      const content = reads.length === 3 ? 'One' : 'One\nTwo\n';
      return route.fulfill({ json: {
        path: target, content, language: 'typescript', truncated: false, size: content.length,
        line_count: content.split('\n').length, sha256: 'demo', read_only: true, gutter: [], symbols: [],
      } });
    });
    await openNamedProjectInIde(page);
    const open = page.getByRole('button', { name: 'Security', exact: true });
    await open.click();
    const panel = page.getByTestId('ide-security-page');
    const row = panel.getByTestId('security-finding-group');
    const location = row.locator('.sec-location');
    await expect(location).toContainText('reports/example.ts:2:3');
    const guidance = row.getByRole('region', { name: 'Review guidance' });
    await expect(guidance).toContainText('how the project is distributed');
    await expect(guidance).toContainText('Confidence unspecified');
    await expect(guidance).toContainText('Owner unavailable');
    await expect(guidance).toContainText('distribution policy');
    await location.click();
    const failure = row.getByTestId('load-error');
    await expect(failure).toContainText('renamed or been deleted');
    await captureReport(page, info, 'missing', failure);
    await expect(row).toContainText('Example report metadata');
    const retry = failure.getByRole('button', { name: 'Retry', exact: true });
    await retry.press('Enter');
    await expect(failure).toContainText('permission');
    await retry.click();
    await expect(failure).toContainText('reported position is unavailable');
    await retry.click();
    await expect(panel).toBeHidden();
    await expect(page.locator('.cm-content').filter({ hasText: 'Two' }).first()).toBeVisible();
    expect(reads).toEqual(Array(4).fill(destination.replace(/^\/private(?=\/var\/)/, '')));
    await open.click();
    await expect(location).toBeFocused();
    await expect(failure).toHaveCount(0);
  });

  async function openEvidenceReport(page: Page, projectId = PROJECT_ID, projectName = PROJECT_NAME) {
    await installSecurityMocks(page, projectId, repoRoots, (_, report) => {
      const flow = report.findings.find(f => f.reachability?.state === 'flow_reported')!;
      const called = report.findings.find(f => f.reachability?.state === 'called')!;
      report.findings = [
        { ...flow, title: 'Reported flow', severity: 'critical' },
        { ...called, title: 'Reported call', severity: 'high' },
        { ...flow, title: 'Location only', severity: 'medium', fingerprint: 'source', rule: 'location', reachability: null },
        { ...called, title: 'Version only', severity: 'low', fingerprint: 'version', rule: 'version', cve_ids: [], reachability: null },
      ];
      report.scan.count = report.findings.length;
      report.finding_count = report.findings.length;
    });
    await openNamedProjectInIde(page, projectName);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    const rows = panel.getByTestId('security-finding-group');
    await expect(rows).toHaveCount(4);
    return { panel, rows };
  }

  test('finding rows distinguish source and package matches from reported flows and calls', async ({ page }) => {
    const { rows } = await openEvidenceReport(page);
    const source = rows.filter({ hasText: 'Location only' });
    await expect(source).toContainText('Source location');
    await expect(source).toContainText('No flow trace');
    const dependency = rows.filter({ hasText: 'Version only' });
    await expect(dependency).toContainText('Package and version');
    await expect(dependency).toContainText('No call evidence');
    const flow = rows.filter({ hasText: 'Reported flow' });
    const call = rows.filter({ hasText: 'Reported call' });
    await expect(flow).toContainText('Flow reported');
    await expect(call).toContainText('Symbol called');
    await expect(flow).not.toContainText('No flow trace');
    await expect(call).not.toContainText('No call evidence');
  });

  test('generic review advice stays out of Fix available while a reported upgrade remains', async ({ page }) => {
    await installSecurityMocks(page, PROJECT_ID, repoRoots, (_, report) => {
      report.findings = [
        {
          fingerprint: 'review-only', engine: 'gosec', check: 'sast', rule: 'G101',
          severity: 'high', relevance: 'low_confidence', root: repoRoots[0], path: 'example.go', line: 12,
          title: 'Source review example', description: 'Synthetic source finding.',
          fix: 'Review the Go AST security finding and replace the unsafe construct with a hardened alternative.',
        },
        {
          fingerprint: 'upgrade', engine: 'govulncheck', check: 'vulnerability', rule: 'GO-2026-1234',
          severity: 'medium', relevance: 'applicable', root: repoRoots[0], path: 'go.mod', line: 5,
          title: 'Dependency review example', description: 'Synthetic module finding.', fix: '',
          package_name: 'example.org/demo', installed_version: 'v1.2.0', fixed_version: 'v1.2.1',
          reachability: { state: 'dependency_only', steps: [], truncated: false },
        },
      ];
      report.scan.count = report.findings.length;
      report.finding_count = report.findings.length;
      report.scan.engines = ['gosec', 'govulncheck'].map(name => ({ ...report.scan.engines[0], name }));
    });
    await openNamedProjectInIde(page);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    await panel.getByRole('button', { name: 'Show all', exact: true }).click();
    const rows = panel.getByTestId('security-finding-group');
    await expect(rows).toHaveCount(2);
    const source = rows.filter({ hasText: 'Source review example' });
    await expect(source.getByText('Review needed', { exact: true })).toBeVisible();
    await expect(source).not.toContainText('Fix available');
    await source.locator('.sec-row-toggle').click();
    await expect(source.locator('.sec-detail')).toContainText('Low confidence');
    await expect(source.locator('.sec-detail')).toContainText(/potential impact/i);
    const dependency = rows.filter({ hasText: 'Dependency review example' });
    await dependency.locator('.sec-row-toggle').click();
    await expect(dependency.locator('.sec-detail')).toContainText(/go\.mod lists a module/i);
    await expect(dependency).toContainText('Dependency only');
    await expect(dependency).toContainText('Upgrade to v1.2.1');
    await panel.getByRole('button', { name: /^Filters/ }).click();
    await panel.getByRole('button', { name: 'Fix available', exact: true }).click();
    await expect(rows).toHaveCount(1);
    await expect(dependency).toBeVisible();
    await expect(source).toHaveCount(0);
  });

  test('review gaps and Secrets replace incompatible filters from shortcuts and dropdowns', async ({ page }) => {
    await installSecurityMocks(page, PROJECT_ID, repoRoots, (_, report) => {
      const source = report.findings.find(f => f.reachability?.state === 'flow_reported')!;
      report.findings = [
        source,
        { ...source, fingerprint: 'missing', rule: 'missing', title: 'Missing flow evidence', reachability: null },
        ...Array.from({ length: 11 }, (_, i): SecurityFinding => ({
          fingerprint: `secret-${i}`, check: 'secret', engine: 'gitleaks', severity: 'high',
          root: repoRoots[0], path: 'example.txt', line: i + 1, rule: `fixture-${i}`,
          title: `Synthetic secret finding ${i}`, description: 'Redacted fixture', fix: '',
        })),
      ];
      report.scan.count = report.findings.length;
      report.finding_count = report.findings.length;
    });
    await openNamedProjectInIde(page);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    const rows = panel.getByTestId('security-finding-group');
    const secrets = rows.filter({ hasText: 'Synthetic secret finding' });
    const needsReview = panel.getByRole('button', { name: 'Remove filter Needs review' });
    await panel.getByRole('button', { name: 'Review gaps (1)' }).click();
    await expect(needsReview).toBeVisible();
    await expect(rows).toHaveCount(1);
    await expect(rows).toContainText('Missing flow evidence');
    await panel.getByRole('button', { name: 'Secrets (11)', exact: true }).click();
    await expect(needsReview).toHaveCount(0);
    await expect(rows).toHaveCount(11);
    await expect(secrets).toHaveCount(11);

    await panel.getByRole('button', { name: /^Filters/ }).click();
    const category = panel.getByRole('combobox', { name: 'Category', exact: true });
    const reach = panel.getByRole('combobox', { name: 'Reachability', exact: true });
    await expect(category).toHaveValue('secret');
    await expect(reach).toHaveValue('all');
    await reach.selectOption('needs_review');
    await expect(category).toHaveValue('all');
    await expect(rows).toHaveCount(1);
    await expect(rows).toContainText('Missing flow evidence');
    await category.selectOption('sast');
    await expect(reach).toHaveValue('needs_review');
    await expect(rows).toHaveCount(1);
    await category.selectOption('secret');
    await expect(reach).toHaveValue('all');
    await expect(rows).toHaveCount(11);
    await expect(secrets).toHaveCount(11);
  });

  test('saved views preview open matches, survive reload and never edit the report', async ({ page }, info) => {
    const { panel, rows } = await openEvidenceReport(page);
    const writes: string[] = [];
    page.on('request', req => {
      if (req.url().includes('/security/') && req.method() !== 'GET') writes.push(req.method());
    });
    const rules = panel.getByTestId('security-review-rules');
    const button = (name: string) => rules.getByRole('button', { name, exact: true });
    await rules.locator('summary').click();
    await button('New view').click();
    await expect(button('Save view')).toBeDisabled();
    await rules.getByLabel('View name').fill('Needs context');
    await rules.getByLabel('View category').selectOption('secret');
    await rules.getByLabel('View evidence').selectOption('unassessed');
    await expect(button('Save view')).toBeDisabled();
    await rules.getByLabel('View category').selectOption('vulnerability');
    await expect(rules.getByRole('status')).toHaveText('1 open of 4 · 3 outside filters');
    await rules.screenshot({ path: info.outputPath('saved-review-rule.png') });
    await button('Save view').click();
    await expect(rows).toHaveCount(4);
    await page.reload();
    await expect(rows).toHaveCount(4);
    await rules.locator('summary').click();
    await button('Show Needs context').click();
    await expect(rows).toHaveCount(1);
    await expect(rows.first()).toContainText('Version only');
    await button('Edit Needs context').click();
    await rules.getByLabel('View category').selectOption('sast');
    await button('Save view').click();
    await page.getByRole('dialog').getByRole('button', { name: 'Save', exact: true }).click();
    await expect(rows).toHaveCount(1);
    await expect(rows.first()).toContainText('Location only');
    await button('Clear view').click();
    await expect(rows).toHaveCount(4);
    await button('Delete Needs context').click();
    await page.getByRole('dialog').getByRole('button', { name: 'Delete', exact: true }).click();
    await expect(button('Show Needs context')).toHaveCount(0);
    await expect(rows).toHaveCount(4);
    expect(writes).toEqual([]);
  });

  test('extended saved views reconcile exclusions, duplicate independently and clear without writes', async ({ page }, info) => {
    await installSecurityMocks(page, PROJECT_ID, repoRoots, (_, report) => {
      const item = (id: string, fields: Partial<SecurityFinding> = {}): SecurityFinding => ({
        fingerprint: id, engine: 'sarif', sarif_source: { name: 'Desk' }, check: 'license',
        severity: 'high', root: repoRoots[0], path: 'tests/' + id + '.ts', line: 1, rule: 'sample-' + id,
        title: 'Example ' + id, description: '', fix: '', package_name: 'sample', ...fields,
      });
      report.findings = [
        item('open'), item('pending'), item('hidden', { severity: 'low' }),
        item('missing', { package_name: null }), item('elsewhere', { path: 'src/example.ts' }),
        item('other', { sarif_source: { name: 'Another' } }),
      ];
      report.scan.count = report.finding_count = report.findings.length;
      report.annotations.in_progress = { pending: { repo_id: 'demo', number: 9 } };
    });
    const writes: string[] = [];
    page.on('request', req => {
      if (req.url().includes('/security/') && req.method() !== 'GET') writes.push(req.method());
    });
    await openNamedProjectInIde(page);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    const rows = panel.getByTestId('security-finding-group');
    const rules = panel.getByTestId('security-review-rules');
    const button = (name: string) => rules.getByRole('button', { name, exact: true });
    const toggle = panel.getByRole('button', { name: /^Filters/ });
    await expect(rows).toHaveCount(5);
    await toggle.click();
    await panel.getByLabel('Hide Low', { exact: true }).check();
    await toggle.click();
    await expect(rows).toHaveCount(4);
    await rules.locator('summary').click();
    await button('New view').click();
    await button('More conditions').click();
    await rules.getByLabel('View name').fill('Team helpers');
    await rules.getByLabel('Producer').selectOption('Desk');
    await rules.getByLabel('Repository name').selectOption(REPO_NAMES[0]);
    await rules.getByLabel('Path context').selectOption('test');
    await rules.getByLabel('Package name').fill('sample');
    await expect(rules.getByRole('status')).toHaveText('1 open of 6 · 1 hidden by severity · 1 already reviewed · 1 missing fields · 2 outside filters');
    await expect(rules).toContainText('Preview includes all pages');
    await captureReport(page, info, 'views', rules.getByRole('status'));
    await rules.screenshot({ path: info.outputPath('saved-view.png') });
    await page.emulateMedia({ colorScheme: 'dark' });
    await expect(page.locator('html')).toHaveAttribute('data-scheme', 'dark');
    await rules.screenshot({ path: info.outputPath('saved-view-dark.png') });
    for (const width of [768, 390, 320]) {
      await page.setViewportSize({ width, height: 844 });
      for (const dir of ['ltr', 'rtl']) {
        await panel.evaluate((el, direction) => el.setAttribute('dir', direction), dir);
        await expectNoHorizontalOverflow(page);
        expect(await rules.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
      }
    }
    await panel.evaluate(el => el.removeAttribute('dir'));
    await page.setViewportSize({ width: 1280, height: 800 });
    await button('Save view').click();
    await button('Duplicate Team helpers').click();
    await rules.getByLabel('View name').fill('Waiting');
    await rules.getByLabel('Review state').selectOption('in_progress');
    await rules.getByLabel('Exact identifier').fill('sample-pending');
    await expect(rules.getByRole('status')).toHaveText('1 in progress of 6 · 5 outside filters');
    await button('Save view').click();
    await button('Show Waiting').click();
    await expect(rows).toHaveCount(1);
    await expect(rows).toContainText('Example pending');
    await expect(panel).toContainText('5 of 6 loaded findings outside this view');
    await button('Show Team helpers').click();
    await expect(rows).toHaveCount(1);
    await expect(rows).toContainText('Example open');
    await toggle.click();
    await panel.getByRole('button', { name: 'Remove filter All test paths' }).click();
    await expect(rows).toHaveCount(2);
    await toggle.click();
    await button('Show Team helpers').click();
    await button('Clear view').click();
    await expect(rows).toHaveCount(4);
    await page.reload();
    await expect(rows).toHaveCount(4);
    await rules.locator('summary').click();
    await button('Show Team helpers').click();
    await expect(rows).toHaveCount(1);
    await expect(rows).toContainText('Example open');
    await button('Export views').click();
    const download = page.waitForEvent('download');
    await page.getByRole('dialog').getByRole('button', { name: 'Export', exact: true }).click();
    const { readFile } = await import('node:fs/promises');
    const content = await readFile((await (await download).path())!, 'utf8');
    expect(JSON.parse(content).version).toBe(2);
    expect(content).not.toContain(repoRoots[0]);
    expect(content).not.toContain('Example open');
    await rules.locator('input[type=file]').setInputFiles({
      name: 'views.json', mimeType: 'application/json', buffer: Buffer.from(content),
    });
    await expect(rules.getByRole('region')).toContainText('0 new · 2 skipped');
    expect(writes).toEqual([]);
  });

  test('hidden severities persist per project, clear hidden selections, and reset independently', async ({ page }) => {
    const { panel, rows } = await openEvidenceReport(page);
    await rows.first().getByRole('checkbox').check();
    await panel.getByRole('button', { name: 'Select displayed groups' }).click();
    await expect(panel).toContainText('4 findings selected');
    const filters = panel.getByRole('button', { name: /^Filters/ });
    await filters.click();
    await panel.getByRole('checkbox', { name: 'Hide Low', exact: true }).check();
    await panel.getByRole('checkbox', { name: 'Hide Medium', exact: true }).check();
    await expect(rows).toHaveCount(2);
    await expect(panel).toContainText('2 findings selected');
    await expect(panel).not.toContainText('outside displayed groups');
    await filters.click();
    await page.reload();
    await expect(rows).toHaveCount(2);
    await expect(rows.filter({ hasText: 'Reported flow' })).toHaveCount(1);
    await expect(rows.filter({ hasText: 'Reported call' })).toHaveCount(1);
    const key = 'otto.security.hiddenSeverities.' + PROJECT_ID;
    expect(await page.evaluate(k => JSON.parse(localStorage.getItem(k) ?? '[]').sort(), key)).toEqual(['low', 'medium']);
    await panel.getByRole('button', { name: 'Remove filter Hidden Low' }).click();
    await expect(rows).toHaveCount(3);
    await expect(rows.filter({ hasText: 'Version only' })).toHaveCount(1);
    await expect(panel.getByRole('button', { name: 'Remove filter Hidden Medium' })).toBeVisible();
    await panel.getByRole('button', { name: 'Reset', exact: true }).click();
    await expect(rows).toHaveCount(4);
    await page.reload();
    await expect(rows).toHaveCount(4);
    await expect(panel.getByRole('button', { name: /^Remove filter Hidden/ })).toHaveCount(0);
  });

  test('exact identifier search excludes prefixes and prose while plain search still finds both', async ({ page }) => {
    await installSecurityMocks(page, PROJECT_ID, repoRoots, (_, report) => {
      const sample = report.findings[0];
      report.findings = [
        { ...sample, relevance: 'applicable', title: 'Exact advisory' },
        { ...sample, relevance: 'applicable', fingerprint: 'longer', rule: 'longer', title: 'Longer identifier',
          cwe_ids: ['CWE-4441'], cve_ids: ['CVE-2025-666301'] },
        { ...sample, relevance: 'applicable', fingerprint: 'prose', rule: 'prose', title: 'Mention only',
          cwe_ids: [], cve_ids: [], description: 'See CWE-444 and CVE-2025-66630' },
      ];
    });
    await openNamedProjectInIde(page);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    const search = panel.getByLabel('Search findings');
    const groups = panel.getByTestId('security-finding-group');
    await expect(groups).toHaveCount(3);
    await search.fill('id:CWE-444');
    await expect(groups).toHaveCount(1);
    await expect(groups).toContainText('Exact advisory');
    await search.fill('id:cve-2025-666301');
    await expect(groups).toContainText('Longer identifier');
    await expect(groups).toHaveCount(1);
    await search.fill('CVE-2025-66630');
    await expect(groups).toHaveCount(3);
  });

  test('preparing a PR uses the exact workspace and folder and only links after explicit creation', async ({ page }) => {
    const workspaceId = await mockReviewWorkspace(page);
    let annotations: SecurityScanDetail['annotations'];
    await installSecurityMocks(page, PROJECT_ID, repoRoots, (_, report) => {
      report.findings = [{ ...report.findings[0], fingerprint: 'tracked', relevance: 'applicable', description: 'Private report text' }];
      annotations = report.annotations;
    });
    const repo = { id: 'test-repo', name: 'Utilities', path: repoRoots[0], workspace_id: workspaceId,
      provider: 'github', forge: 'github', remote_url: 'https://example.test/team/utilities.git' };
    await page.route('**/api/v1/git/repos', route => route.fulfill({ json: [
      repo, { ...repo, id: 'other-ws', name: 'Other workspace', workspace_id: 'other' },
      { ...repo, id: 'other-folder', name: 'Other folder', path: repoRoots[1] },
    ] }));
    const writes: { path: string; body: unknown }[] = [];
    // Intercept every repository request, including unexpected writes.
    await page.route('**/api/v1/repos/**', route => {
      const req = route.request();
      const path = new URL(req.url()).pathname.slice('/api/v1/repos/'.length);
      if (req.method() !== 'GET') writes.push({ path, body: req.postDataJSON() });
      switch (path) {
        case 'test-repo/branches': return route.fulfill({ json: [{ name: 'fix', is_current: true }, { name: 'main' }] });
        case 'test-repo/refs': return route.fulfill({ json: { remote: [], local: [] } });
        case 'test-repo/push/preflight': return route.fulfill({ json: { ok: true } });
        case 'test-repo/push': return route.fulfill({ json: { branch: 'fix', changes: [] } });
        case 'test-repo/prs': return route.fulfill({ json: { number: 47, title: 'Reviewed fix' } });
        default: return route.fulfill({ status: 404, json: { message: 'No fixture' } });
      }
    });
    await page.route('**/security/manage', route => {
      writes.push({ path: 'link', body: route.request().postDataJSON() });
      annotations.in_progress = { tracked: { repo_id: repo.id, number: 47 } };
      return route.fulfill({ json: {} });
    });
    await openNamedProjectInIde(page);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    await panel.getByRole('button', { name: 'Follow up…' }).click();
    const follow = page.getByRole('dialog', { name: 'Follow up on finding' });
    const description = await follow.getByLabel('Description').inputValue();
    expect(description).toContain('Otto Security');
    expect(description).not.toContain('Private report text');
    await follow.getByLabel('Title').fill('Reviewed fix');
    await follow.getByRole('button', { name: 'Prepare pull request' }).click();
    const choices = follow.getByRole('button', { name: /Review PR/ });
    await expect(choices).toHaveCount(1);
    await expect(choices).toContainText('Utilities');
    await choices.click();
    const composer = page.getByRole('dialog', { name: 'New pull request' });
    await expect(composer.getByLabel('Title', { exact: true })).toHaveValue('Reviewed fix');
    await expect(composer.getByLabel('Description')).toHaveValue(description);
    await expect(composer.getByLabel('Source', { exact: true })).toHaveValue('fix');
    await expect(composer.getByLabel('Target', { exact: true })).toHaveValue('main');
    await expect(composer).toContainText('GitHub in Utilities');
    expect(writes).toEqual([]);
    await composer.getByRole('button', { name: 'Open pull request', exact: true }).click();
    await expect(panel).toContainText('1 in progress · 0 not relevant');
    expect(writes).toEqual([
      { path: 'test-repo/push/preflight', body: { branch: 'fix' } },
      { path: 'test-repo/push', body: { branch: 'fix', preflight_ack: true } },
      { path: 'test-repo/prs', body: { title: 'Reviewed fix', description, source_branch: 'fix', target_branch: 'main' } },
      { path: 'link', body: { action: 'review_finding', scan_id: SCAN_ID, fingerprint: 'tracked',
        decision: { state: 'in_progress', repo_id: repo.id, number: 47 } } },
    ]);
    await expect(panel.getByTestId('security-finding-group')).toHaveCount(0);
    await panel.getByRole('button', { name: 'Include reviewed findings' }).click();
    await expect(panel.getByRole('button', { name: 'In progress · PR #47' })).toBeVisible();
    await expect(panel.getByRole('button', { name: 'Follow up…' })).toHaveCount(0);
  });

  test('a reviewed Jira draft can include a Jenkins build without sending report text', async ({ page }, info) => {
    await installSecurityMocks(page, PROJECT_ID, repoRoots, (_, report) => {
      report.findings = [{ ...report.findings[0], relevance: 'applicable', description: 'Do not copy this detail' }];
    });
    const posts: unknown[] = [];
    const issue = { key: 'TEAM-23', url: 'https://jira.example.test/browse/TEAM-23' };
    let receiptId: string | null = null;
    await page.route('**/api/v1/issue/**', route => route.abort());
    await page.route('**/api/v1/issue/accounts', route => route.fulfill({ json: [
      { id: 'a', label: 'Example', provider: 'jira', base_url: 'https://jira.example.test' },
    ] }));
    await page.route('**/api/v1/issue/projects?*', route => route.fulfill({ json: [{ key: 'TEAM', name: 'Team' }] }));
    await page.route('**/api/v1/issue/a/TEAM/issue-types', route => route.fulfill({ json: ['Task'] }));
    await page.route('**/api/v1/issue/a/TEAM/issue-types?requirements_for=Task', route => route.fulfill({
      json: { description_allowed: true, description_required: true, additional_required: [] },
    }));
    await page.route('**/api/v1/issue/a/issues**', route => {
      const request = route.request();
      const id = new URL(request.url()).searchParams.get('follow_up_id');
      expect(id).toMatch(/^[a-f0-9]{64}$/);
      if (request.method() === 'GET') {
        receiptId = id;
        return route.fulfill({ json: posts.length ? { status: 'linked', issue } : { status: 'clear' } });
      }
      if (request.method() !== 'POST') return route.abort();
      expect(id).toBe(receiptId);
      posts.push(request.postDataJSON());
      return route.fulfill({ json: issue });
    });
    await page.route('**/api/v1/jenkins/controllers', route => route.fulfill({ json: [{ id: 'ci', name: 'Demo' }] }));
    await page.route('**/api/v1/jenkins/controllers/ci/job?*', route => route.fulfill({ json: {
      builds: [{ number: 47, result: 'SUCCESS', timestamp: 1730000000000, building: false }],
    } }));
    await openNamedProjectInIde(page);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    await page.getByRole('button', { name: 'Follow up…' }).click();
    const dialog = page.getByRole('dialog', { name: 'Follow up on finding' });
    await expect(dialog.getByLabel('Description')).not.toHaveValue(/Do not copy|\/Users\//);
    await dialog.getByRole('button', { name: 'Add Jenkins build' }).click();
    await dialog.getByLabel('Job path').fill('team/service/main');
    await dialog.getByRole('button', { name: 'Look up builds' }).click();
    await dialog.getByRole('button', { name: /Add #47/ }).click();
    await dialog.getByRole('button', { name: 'Jira issue' }).click();
    await dialog.getByLabel('Jira project').selectOption('TEAM');
    await expect(dialog.getByLabel('Issue type')).toHaveValue('Task');
    await page.screenshot({ path: info.outputPath('handoff.png') });
    await dialog.getByRole('button', { name: 'Review Jira issue…' }).click();
    expect(posts).toHaveLength(0);
    await page.getByRole('button', { name: 'Create issue', exact: true }).click();
    await expect(dialog).toContainText('Created TEAM-23');
    expect(posts).toHaveLength(1);
    expect(JSON.stringify(posts)).toContain('team/service/main #47');
    expect(JSON.stringify(posts)).not.toContain('Do not copy');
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

  test('incomplete Go coverage explains the missing checksum and keeps the diagnostic available', async ({ page }) => {
    const reason = 'govulncheck failed on demo: missing go.sum entry for module providing package example.org/abc (imported by';
    await installSecurityMocks(page, PROJECT_ID, repoRoots, (_, report) => {
      report.scan.skipped = [{ engine: 'govulncheck', failed: true, reason }];
      report.findings = [{ ...report.findings[0], severity: 'unknown', original_severity: null, relevance: 'applicable' }];
      report.scan.count = 1;
      report.finding_count = 1;
    });
    await openNamedProjectInIde(page);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    await expect(panel.getByText('Go coverage incomplete · demo', { exact: true })).toBeHidden();
    await panel.locator('.sec-scope-summary').click();
    await expect(panel.getByText('Go coverage incomplete · demo', { exact: true })).toBeVisible();
    await expect(panel.getByText('A required checksum for example.org/abc is missing from go.sum.')).toBeVisible();
    await expect(panel.getByText('The file can exist without an entry for the required version.')).toBeVisible();
    await expect(panel.getByText('This run cannot tell whether the application calls affected Go symbols.')).toBeVisible();
    const diagnostic = panel.getByText(reason, { exact: true });
    await expect(diagnostic).toBeHidden();
    await panel.getByText('Show diagnostic', { exact: true }).click();
    await expect(diagnostic).toBeVisible();
    const row = panel.getByTestId('security-finding-group');
    await expect(row.getByText('Unrated', { exact: true })).toBeVisible();
    await expect(row.getByText('This report provides no recognized severity.')).toBeVisible();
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
      overview.roots = repoRoots.map((root, i) => i === 1 ? root + '-replacement' : root);
    });
    await openNamedProjectInIde(page);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    await expect(panel.getByText('Repository scope changed')).toBeVisible();
    const scope = panel.locator('summary').filter({ hasText: '1 unavailable' });
    await scope.click();
    await expect(panel.getByRole('button', { name: /\(unavailable\)/ })).toBeDisabled();
    await scope.click();
    await panel.getByRole('button', { name: /^Show details.*SQL injection/ }).click();
    const details = panel.locator('summary').filter({ hasText: 'Flow reported' });
    await details.press('Enter');
    await expect(panel.getByText('Repository unavailable · internal/auth/token.go:3')).toBeVisible();
    await expect(panel.getByRole('button', { name: /token\.go:3/ })).toHaveCount(0);
    await expect(panel.getByRole('button', { name: 'go_utilities/internal/sql/query.go:7', exact: true })).toBeVisible();
  });

  test('mixed saved evidence keeps a 60-step trace ordered and filters each occurrence independently', async ({ page }) => {
    // Only display labels. No source paths or links to actual files in this trace.
    const labels = Array.from({ length: 60 }, (_, i) =>
      `demo.layer${Math.floor(i / 10)}.nested.component${i}.formatLabel`);
    await installSecurityMocks(page, PROJECT_ID, repoRoots, (_, report) => {
      function sample(name: string, reachability: SecurityFinding['reachability'], severity: SecuritySeverity = 'medium'): SecurityFinding {
        return {
          fingerprint: name, path: `${name}.fixture`, line: null, root: repoRoots[0],
          engine: 'demo', rule: 'saved-example', title: 'Synthetic report', description: '', fix: '',
          check: 'vulnerability', severity, relevance: 'applicable', package_name: 'example.org/demo',
          installed_version: 'v1.0.0', reachability,
        };
      }
      report.findings = [
        sample('complete', { state: 'called', truncated: false, steps: labels.map(symbol => ({ symbol })) }),
        sample('partial', { state: 'called', truncated: true, steps: [{ symbol: 'demo.partial' }] }),
        { ...sample('uncalled', { state: 'no_call_found', truncated: false, steps: [] }, 'low'),
          relevance: 'unreachable', original_severity: 'high' },
        sample('missing', null),
        sample('module-one', { state: 'dependency_only', truncated: false, steps: [] }),
        sample('module-two', { state: 'dependency_only', truncated: false, steps: [] }, 'high'),
      ];
      report.scan.engines = [{ ...report.scan.engines[0], name: 'demo' }];
      report.scan.count = report.findings.length;
      report.finding_count = report.findings.length;
    });
    await openNamedProjectInIde(page);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    await panel.getByRole('button', { name: 'Show all', exact: true }).click();
    const group = panel.getByTestId('security-finding-group');
    await expect(group).toHaveCount(1);
    await expect(group.getByText('Mixed evidence', { exact: true })).toBeVisible();
    await group.getByRole('button', { name: 'Expand locations' }).click();
    const summaries = group.locator('.sec-occ summary');
    await expect(summaries).toHaveCount(6);
    await expect(summaries.filter({ hasText: 'No call evidence' })).toHaveCount(1);
    await expect(summaries.filter({ hasText: 'No call in build' })).toHaveCount(1);
    await expect(summaries.filter({ hasText: 'Dependency only' })).toHaveCount(2);
    await expect(summaries.filter({ hasText: /Symbol called.*Partial trace/ })).toHaveCount(1);
    const deep = summaries.filter({ hasText: 'Symbol called · 60 steps' });
    await deep.press('Enter');
    const steps = group.locator('.sec-occ details[open] ol li');
    await expect(steps).toHaveText(labels);
    await expect(steps.getByRole('button')).toHaveCount(0);
    await steps.last().scrollIntoViewIfNeeded();
    await expect(steps.last()).toBeInViewport();
    await deep.press('Enter');

    await panel.getByRole('button', { name: 'Review gaps (4)' }).click();
    await expect(summaries).toHaveCount(4);
    await expect(summaries.filter({ hasText: /60 steps|No call in build/ })).toHaveCount(0);
    await panel.getByRole('button', { name: /^Filters/ }).click();
    const reach = panel.getByRole('combobox', { name: 'Reachability', exact: true });
    await expect(reach).toHaveValue('needs_review');
    await reach.selectOption('unassessed');
    await expect(summaries).toHaveText([/No call evidence/]);
    await reach.selectOption('partial');
    await expect(summaries).toHaveText([/Symbol called.*Partial trace/]);
    await reach.selectOption('called');
    await expect(summaries).toHaveCount(2);
    await expect(deep).toBeVisible();
    await reach.selectOption('no_call_found');
    await expect(summaries).toHaveText([/No call in build/]);
    await reach.selectOption('dependency_only');
    await expect(summaries).toHaveText([/Dependency only/, /Dependency only/]);
    await panel.getByRole('combobox', { name: 'Severity', exact: true }).selectOption('high');
    await expect(summaries).toHaveText([/Dependency only/]);
    await expect(group).toContainText('module-two.fixture');
    await expect(group).not.toContainText('module-one.fixture');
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
    await page.goBack();
    await expect(card.locator('.sec-location')).toBeFocused();
    await expect(card.locator('.sec-location')).toBeInViewport();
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
    await multiRepoGroup.getByRole('button', { name: /^Expand locations.*CVE-2025-90001/ }).click();
    await expect(multiRepoGroup.getByRole('button', { name: /^Hide locations.*CVE-2025-90001/ })).toBeVisible();
    for (const repoName of REPO_NAMES) {
      await expect(multiRepoGroup.locator('.sec-occ-list')).toContainText(repoName);
    }
    await multiRepoGroup.getByRole('button', { name: /^Hide locations.*CVE-2025-90001/ }).click();

    // 4. Expandable code snippet ("View code") loads mocked file snippet and highlights line 14.
    const sqliGroup = secPage
      .getByTestId('security-finding-group')
      .filter({ hasText: 'go.lang.security.audit.sqli.query-concat' });
    await expect(sqliGroup).toHaveCount(1);
    await sqliGroup.getByRole('button', { name: /^Show details.*SQL injection/ }).click();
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

  test('saved views transfer explicitly between projects and independent browser profiles', async ({ page, browser }, info) => {
    const { panel } = await openEvidenceReport(page);
    const views = panel.getByTestId('security-review-rules');
    const name = 'Team example';
    await views.locator('summary').click();
    await views.getByRole('button', { name: 'New view' }).click();
    await views.getByLabel('View name').fill(name);
    await views.getByLabel('View evidence').selectOption('called');
    await views.getByRole('button', { name: 'Save view' }).click();
    const downloading = page.waitForEvent('download');
    await views.getByRole('button', { name: 'Export views' }).click();
    const file = (await downloading).path();

    const id = PROJECT_ID + '-copy', target = PROJECT_NAME + ' copy';
    const { ctx, base } = await apiCtx();
    try {
      const created = await ctx.post(base + '/api/v1/ide/projects', {
        data: { id, name: target, primary_root: repoRoots[1], folders: repoRoots, pinned: true },
      });
      expect(created.ok()).toBe(true);
    } finally {
      await ctx.dispose();
    }

    // Start from the original isolated test profile, without the first window's local storage.
    const profile = await browser.newContext({ serviceWorkers: 'block', viewport: { width: 1280, height: 844 } });
    try {
      const other = await profile.newPage();
      await other.addInitScript(project => {
        localStorage.setItem('otto.ide.activeProjectId.v1', project);
        localStorage.setItem('otto.ide.agentOpen', '0');
      }, id);
      const writes: string[] = [];
      other.on('request', req => {
        if (req.url().includes('/security/') && req.method() !== 'GET') writes.push(req.method());
      });
      const { panel: copy, rows } = await openEvidenceReport(other, id, target);
      const imported = copy.getByTestId('security-review-rules');
      await imported.locator('summary').click();
      const show = imported.getByRole('button', { name: 'Show ' + name });
      await expect(show).toHaveCount(0);
      await imported.locator('input[type=file]').setInputFiles(await file);
      await expect(imported.getByRole('region')).toContainText('1 new · 0 skipped');
      await expect(rows).toHaveCount(4);
      await imported.getByRole('button', { name: 'Add new views' }).click();
      await show.click();
      await expect(rows).toHaveCount(1);
      await expect(rows).toContainText('Reported call');
      await imported.screenshot({ path: info.outputPath('imported-view.png') });
      await imported.getByRole('button', { name: 'Clear view' }).click();
      await expect(rows).toHaveCount(4);
      await expect(imported.getByRole('button', { name: 'Delete ' + name })).toBeVisible();
      expect(writes).toEqual([]);
    } finally {
      await profile.close();
    }
    await expect(views.getByRole('button', { name: 'Show ' + name })).toBeVisible();
  });

  test('saved view JSON previews local additions, handles conflicts and keeps the current report unchanged', async ({ page }, info) => {
    const { panel, rows } = await openEvidenceReport(page);
    const rules = panel.getByTestId('security-review-rules');
    const button = (name: string) => rules.getByRole('button', { name, exact: true });
    const writes: string[] = [];
    page.on('request', request => { if (request.method() !== 'GET' && request.url().includes('/security/')) writes.push(request.method()); });
    await rules.locator('summary').click();
    await button('New view').click();
    await rules.getByLabel('View name').fill('Open calls');
    await rules.getByLabel('View evidence').selectOption('called');
    await button('Save view').click();
    const downloading = page.waitForEvent('download');
    await button('Export views').click();
    const download = await downloading;
    expect(download.suggestedFilename()).toBe('otto-review-rules.json');
    const { readFile } = await import('node:fs/promises');
    const exported = JSON.parse(await readFile((await download.path())!, 'utf8'));
    const original = { name: 'Open calls', checkFilter: 'all', severity: 'all', reachFilter: 'called', relevanceFilter: 'all' };
    expect(exported).toEqual({ format: 'otto-review-rules', version: 1, rules: [original] });
    const upload = (value: unknown) => rules.locator('input[type=file]').setInputFiles({
      name: 'review-rules.json', mimeType: 'application/json', buffer: Buffer.from(JSON.stringify(value)),
    });
    await upload({ ...exported, version: 3 });
    await expect(rules.getByRole('alert')).toContainText('Unsupported saved views version');
    const extra = { ...original, name: 'Flows', reachFilter: 'flow_reported' };
    const incoming = { ...exported, rules: [{ ...original, name: 'open calls', severity: 'low' }, extra] };
    await upload(incoming);
    const preview = rules.getByRole('region', { name: 'Saved view import preview' });
    await expect(preview).toContainText('1 new · 1 skipped');
    await expect(preview).toContainText('Name conflict');
    await preview.screenshot({ path: info.outputPath('rule-import-preview.png') });
    await button('Cancel').click();
    await expect(button('Show Flows')).toHaveCount(0);
    await upload(incoming);
    await button('Add new views').click();
    await expect(rows).toHaveCount(4);
    await expect(button('Show Flows')).toBeVisible();
    await upload(exported);
    await expect(preview).toContainText('Already saved');
    await expect(button('Add new views')).toBeDisabled();
    await button('Cancel').click();
    await page.reload();
    await expect(rows).toHaveCount(4);
    await rules.locator('summary').click();
    await button('Show Open calls').click();
    await expect(rows).toHaveCount(1);
    await expect(rows).toContainText('Reported call');
    await button('Show Flows').click();
    await expect(rows).toHaveCount(1);
    await expect(rows).toContainText('Reported flow');
    await rules.locator('input[type=file]').setInputFiles('../examples/security-review/otto-review-rules.json');
    await expect(preview).toContainText('5 new · 0 skipped');
    await button('Add new views').click();
    await expect(rows).toContainText('Reported flow');
    await button('Show Source locations without a trace').click();
    await expect(rows).toHaveCount(1);
    await expect(rows).toContainText('Location only');
    await button('Show Dependencies without call evidence').click();
    await expect(rows).toHaveCount(1);
    await expect(rows).toContainText('No call evidence');
    expect(writes).toEqual([]);
  });

  test('report comparison bounds crowded lines, pages results and retries without reselecting the file', async ({ page }) => {
    await installSecurityMocks(page, PROJECT_ID, repoRoots);
    const fixture = (count: number, file: string, start = 1) => ({
      version: '2.1.0', runs: [{
        tool: { driver: { name: 'Sample' } },
        results: Array.from({ length: count }, (_, i) => ({
          ruleId: 'layout', level: 'note',
          locations: [{ physicalLocation: { artifactLocation: { uri: file }, region: { startLine: 2, startColumn: i + start } } }],
        })),
      }],
    });
    let reads = 0;
    await page.route('**/security/scans/' + SCAN_ID + '/sarif', route => {
      if (++reads === 1) return route.fulfill({ status: 400, json: { message: 'Unavailable' } }); // 5xx is retried while warming
      return route.fulfill({ json: fixture(1, 'labels.ts', 302) });
    });
    await openNamedProjectInIde(page);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    await expect(page.getByTestId('security-finding-group').first()).toBeVisible();
    await page.getByRole('button', { name: 'More actions', exact: true }).first().click();
    await page.getByText('Compare with SARIF…', { exact: true }).click();
    const modal = page.getByRole('dialog', { name: 'Compare reports' });
    const select = (file: string) => modal.getByLabel('Report file').setInputFiles({
      name: 'local.sarif', mimeType: 'application/json', buffer: Buffer.from(JSON.stringify(fixture(301, file))),
    });
    await select('labels.ts');
    await modal.getByRole('button', { name: 'Retry' }).click();
    await expect(modal).toContainText('1 saved · 301 in file');
    await expect(modal).toContainText('File · 1–5 of 301');
    await modal.getByRole('button', { name: 'Next File items on this line' }).click();
    await expect(modal).toContainText('File · 6–10 of 301');
    await expect(modal.locator('li strong')).toHaveCount(6);
    await select('other.ts');
    await modal.getByRole('button', { name: 'File only (301)' }).click();
    await expect(modal.locator('li strong')).toHaveCount(30);
    await modal.getByRole('button', { name: 'Next', exact: true }).click();
    await expect(modal).toContainText('31–60 of 301');
    await expect(modal.locator('li strong').first()).toHaveText('other.ts:2:31');
    expect(reads).toBe(3);
  });
});
