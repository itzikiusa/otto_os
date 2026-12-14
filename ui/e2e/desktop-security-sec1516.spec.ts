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
const PROJECT_ID = `proj-sec1516-${stamp}`;
const PROJECT_NAME = `Offline Reconcile ${stamp}`;
const SCAN_ID = 'scan-offline-sec1516';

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
    savedTotal?: number;
    suppressions?: Record<string, string>;
    inProgress?: Record<string, { repo_id: string; number: number }>;
    falsePositives?: string[];
  },
) {
  const roots = [alphaRoot, betaRoot];
  const now = '2026-12-01T10:00:00Z';
  const scanSummary: SecurityScanSummary = {
    id: SCAN_ID,
    status: 'completed',
    created_at: now,
    started_at: now,
    finished_at: '2026-12-01T10:00:14Z',
    engine: { version: '0.60.0', updated_at: now, checked_at: now },
    metrics: { wall_ms: 1400, peak_cpu_percent: 10, peak_rss_bytes: 32 * 1024 * 1024 },
    error: null,
    count: opts?.savedTotal ?? findings.length,
    engines: [
      {
        name: 'trivy',
        version: { version: '0.60.0', updated_at: now, checked_at: now },
        metrics: { wall_ms: 800, peak_cpu_percent: 10, peak_rss_bytes: 16 * 1024 * 1024 },
        mode: 'full',
      },
      {
        name: 'opengrep',
        version: { version: '1.0.0', updated_at: now, checked_at: now },
        metrics: { wall_ms: 600, peak_cpu_percent: 8, peak_rss_bytes: 16 * 1024 * 1024 },
        mode: 'full',
      },
    ],
    trigger: 'manual',
    skipped: [],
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
    nuclei: null,
    scans: [scanSummary],
    schedule: null,
    baseline: null,
    roots,
  };

  const detail: SecurityScanDetail = {
    scan: scanSummary,
    findings,
    annotations: {
      existing: [],
      baseline: [],
      suppressions: opts?.suppressions ?? {},
      in_progress: opts?.inProgress ?? {},
      false_positives: opts?.falsePositives ?? [],
    },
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

test.describe('SEC15 & SEC16 offline saved sample report reconciliation and plain-language first view', () => {
  test.beforeAll(async () => {
    baseDir = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-sec1516-')));
    alphaRoot = join(baseDir, 'alpha-service');
    betaRoot = join(baseDir, 'beta-service');
    mkdirSync(join(alphaRoot, 'src'), { recursive: true });
    mkdirSync(join(betaRoot, 'src'), { recursive: true });
    writeFileSync(join(alphaRoot, 'README.md'), '# alpha-service\n');
    writeFileSync(join(betaRoot, 'README.md'), '# beta-service\n');
    writeFileSync(join(alphaRoot, 'src', 'app.ts'), 'export const app = true;\nexport const line2 = 2;\n');
    writeFileSync(join(betaRoot, 'src', 'app.ts'), 'export const beta = true;\nexport const line2 = 2;\n');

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

  test('SEC15: 20-group report reconciles saved, loaded, grouped, open, reviewed and in-progress totals with 8-occurrence multi-fix group', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    const writes: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('request', (req) => {
      if (req.url().includes('/security/') && req.method() !== 'GET') writes.push(`${req.method()} ${req.url()}`);
    });

    // Group 1: 8 occurrences across 4 distinct locations, 2 distinct fixes, mixed evidence, 1 in-progress + 1 false positive
    const multiGroupRows: SecurityFinding[] = Array.from({ length: 8 }, (_, i) => {
      const isSecondFix = i >= 4;
      const root = i % 2 === 0 ? alphaRoot : betaRoot;
      const line = i < 4 ? 1 : 2;
      const reachability = i === 0
        ? { state: 'called' as const, steps: [], truncated: false }
        : i === 1
          ? { state: 'dependency_only' as const, steps: [], truncated: false }
          : null;
      return {
        fingerprint: `sec15-multi-${i}`,
        engine: 'trivy',
        check: 'vulnerability',
        severity: 'high',
        relevance: 'applicable',
        reachability,
        root,
        path: 'src/app.ts',
        line,
        rule: 'CVE-2026-15000',
        cve_ids: ['CVE-2026-15000'],
        cwe_ids: ['CWE-287'],
        title: 'Shared library validation issue',
        description: 'Synthetic multi-occurrence vulnerability across two repositories.',
        package_name: 'example.invalid/core',
        installed_version: isSecondFix ? '2.4.0' : '1.9.0',
        fixed_version: isSecondFix ? '2.4.3' : '1.9.5',
        fix: isSecondFix ? 'Upgrade example.invalid/core to 2.4.3.' : 'Upgrade example.invalid/core to 1.9.5.',
      };
    });

    // 19 additional distinct groups -> 20 groups total, 27 loaded rows, 30 saved total (3 missing samples explicitly labelled)
    const otherGroups: SecurityFinding[] = Array.from({ length: 19 }, (_, idx) => ({
      fingerprint: `sec15-other-${idx}`,
      engine: 'opengrep',
      check: 'sast',
      severity: 'medium',
      relevance: 'applicable',
      root: idx % 2 === 0 ? alphaRoot : betaRoot,
      path: 'src/app.ts',
      line: 1,
      rule: `SEC15-GROUP-${idx + 2}`,
      title: `Sample group entry ${idx + 2}`,
      description: 'Synthetic finding for 20-group reconciliation.',
      fix: '',
    }));

    const findings = [...multiGroupRows, ...otherGroups];
    await installOfflineReport(page, findings, {
      savedTotal: 30,
      suppressions: {
        'sec15-multi-6': 'Tracked in PR #42',
        'sec15-multi-7': 'Fixture only',
      },
      inProgress: {
        'sec15-multi-6': { repo_id: 'repo-alpha', number: 42 },
      },
      falsePositives: ['sec15-multi-7'],
    });

    await openProjectSecurity(page);
    const panel = page.getByTestId('ide-security-page');
    const groups = panel.getByTestId('security-finding-group');

    // 20 groups visible, 25 open findings (2 reviewed hidden until toggled)
    await expect(groups).toHaveCount(20);
    const counts = panel.getByTestId('security-report-counts');
    await expect(counts).toContainText('Showing 20 groups (25 findings)');
    await expect(counts).toContainText('2 of 27 loaded findings outside this view');

    // Expand ReportCounts to verify saved vs loaded mismatch + open/reviewed/in-progress/false-positive breakdown
    await counts.locator('summary').click();
    await expect(counts).toContainText('30 saved · 27 loaded · 25 matching across all pages');
    await expect(counts).toContainText('The saved total differs from the rows available in this project. Review counts cover loaded rows only.');
    await expect(counts).toContainText('Loaded report · 25 open · 2 reviewed (1 in progress · 1 not relevant, including 1 false positive)');
    await expect(counts).toContainText('Current view · 25 open · 0 reviewed');

    // Include reviewed findings -> still 20 groups (no inflated incident count!), all 8 occurrences visible inside Group 1
    await panel.getByRole('button', { name: /Include reviewed/i }).click();
    await expect(groups).toHaveCount(20);
    await expect(counts).toContainText('Showing 20 groups (27 findings)');

    const multiGroup = groups.filter({ hasText: 'Shared library validation issue' });
    await expect(multiGroup).toContainText('Mixed evidence');
    await multiGroup.locator('.sec-row-toggle').click();

    const guidance = multiGroup.getByRole('region', { name: 'Review guidance' });
    await expect(guidance).toContainText('8 occurrences · 4 recorded locations · 2 reported fixes');
    await expect(guidance).toContainText('6 open · 1 in progress · 1 not relevant');
    await expect(guidance).toContainText('Review the 6 open occurrences separately.');

    // Per-child fixes & mixed reachability evidence are visible on child rows
    await expect(multiGroup.locator('.sec-occ')).toHaveCount(8);
    await expect(multiGroup).toContainText('Upgrade example.invalid/core to 1.9.5.');
    await expect(multiGroup).toContainText('Upgrade example.invalid/core to 2.4.3.');
    await expect(multiGroup).toContainText('Symbol called');
    await expect(multiGroup).toContainText('Dependency only');
    await expect(multiGroup).toContainText('Package and version · No call evidence');
    await expect(multiGroup).toContainText('In progress · PR #42');
    await expect(multiGroup).toContainText('False positive · Fixture only');

    await taskEvidence(page, 'sec15-reconcile-groups', true);
    await expectNoHorizontalOverflow(page);
    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  });

  test('SEC16: plain-language first view shows impact, limits, next step, confidence and owner before raw metadata with expert detail one action away', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    const writes: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('request', (req) => {
      if (req.url().includes('/security/') && req.method() !== 'GET') writes.push(`${req.method()} ${req.url()}`);
    });

    const findings: SecurityFinding[] = [
      {
        fingerprint: 'sec16-partial-crit',
        engine: 'trivy',
        check: 'vulnerability',
        severity: 'critical',
        relevance: 'applicable',
        reachability: {
          state: 'flow_reported',
          truncated: true,
          steps: [
            { root_index: 0, path: 'src/app.ts', line: 1, symbol: 'entryHandler' },
            { root_index: 0, path: 'src/app.ts', line: 2, symbol: 'forwardInput' },
          ],
        },
        root: alphaRoot,
        path: 'src/app.ts',
        line: 2,
        rule: 'CVE-2026-16001',
        cve_ids: ['CVE-2026-16001'],
        cwe_ids: ['CWE-79'],
        package_name: 'example.invalid/render',
        installed_version: '1.0.0',
        fixed_version: '1.0.2',
        title: 'Template escaping gap in renderer',
        description: 'Unsanitized value passed to template helper.',
        fix: 'Upgrade example.invalid/render to 1.0.2.',
        references: ['https://example.invalid/advisory/CVE-2026-16001'],
      },
      {
        fingerprint: 'sec16-low-conf',
        engine: 'opengrep',
        check: 'sast',
        severity: 'high',
        relevance: 'low_confidence',
        root: alphaRoot,
        path: 'src/app.ts',
        line: 1,
        rule: 'SEC16-HEURISTIC',
        cwe_ids: ['CWE-89'],
        title: 'Heuristic query builder pattern',
        description: 'Static pattern matched string interpolation near query helper.',
        fix: 'Verify parameterized query usage.',
      },
      {
        fingerprint: 'sec16-license',
        engine: 'sarif',
        sarif_source: { name: 'Desk', version: '2.1', start_column: 3 },
        check: 'license',
        severity: 'medium',
        relevance: 'applicable',
        root: betaRoot,
        path: 'README.md',
        line: 1,
        rule: 'SEC16-LICENSE',
        title: 'Distribution license obligation',
        description: 'Third-party notice requires attribution when redistributed.',
        fix: '',
      },
    ];

    await installOfflineReport(page, findings);
    await openProjectSecurity(page);

    const panel = page.getByTestId('ide-security-page');
    // Show all relevance levels so low-confidence row is also verified alongside actionable rows
    await panel.getByRole('button', { name: 'Show all', exact: true }).click();
    const groups = panel.getByTestId('security-finding-group');
    await expect(groups).toHaveCount(3);

    // 1) Critical partial-trace finding: plain-language Review guidance appears BEFORE raw attribution/identifiers
    const critGroup = groups.filter({ hasText: 'Template escaping gap in renderer' });
    await expect(critGroup).toContainText('Partial trace');
    await expect(critGroup).toContainText('Upgrade to 1.0.2');
    await critGroup.locator('.sec-row-toggle').click();

    const critGuidance = critGroup.getByRole('region', { name: 'Review guidance' });
    await expect(critGuidance).toContainText('The report provides part of a path. Missing steps leave the full connection uncertain.');
    await expect(critGuidance).toContainText('Next step');
    await expect(critGuidance).toContainText('Confidence unspecified');
    await expect(critGuidance).toContainText('Owner unavailable in this report');

    // Confirm Review guidance precedes raw attribution metadata in DOM order
    const guidanceBeforeAttribution = await critGroup.evaluate((el) => {
      const g = el.querySelector('[aria-label="Review guidance"]');
      const a = el.querySelector('.sec-attribution');
      return Boolean(g && a && (g.compareDocumentPosition(a) & Node.DOCUMENT_POSITION_FOLLOWING));
    });
    expect(guidanceBeforeAttribution).toBe(true);

    // Expert detail (identifiers, trace steps, reference link, View code, Copy summary) is one action away
    await expect(critGroup.locator('.sec-attribution')).toContainText('CWE-79');
    await expect(critGroup.locator('.sec-attribution')).toContainText('example.invalid/render 1.0.0 → 1.0.2');
    await expect(critGroup.getByRole('button', { name: 'View code', exact: true })).toBeVisible();
    await expect(critGroup.getByRole('button', { name: 'Copy summary', exact: true })).toBeVisible();
    await expect(critGroup.getByRole('link', { name: /example\.invalid\/advisory/ })).toBeVisible();
    await critGroup.locator('.reach summary').click();
    await expect(critGroup.locator('.reach')).toContainText('entryHandler');
    await expect(critGroup.locator('.reach')).toContainText('forwardInput');

    // 2) Low-confidence High finding clearly separates severity from confidence
    const lowConfGroup = groups.filter({ hasText: 'Heuristic query builder pattern' });
    await expect(lowConfGroup).toContainText('High');
    await expect(lowConfGroup).toContainText('Low confidence');
    await lowConfGroup.locator('.sec-row-toggle').click();
    const lowConfGuidance = lowConfGroup.getByRole('region', { name: 'Review guidance' });
    await expect(lowConfGuidance).toContainText('Low confidence');
    await expect(lowConfGuidance).toContainText('Confirm the report applies here before deciding whether to assign work.');
    await expect(lowConfGroup).toContainText('Severity describes potential impact if the match is genuine. The report leaves that question open.');

    // 3) SARIF License finding shows distribution guidance + source attribution
    const licGroup = groups.filter({ hasText: 'Distribution license obligation' });
    await licGroup.locator('.sec-row-toggle').click();
    await expect(licGroup.getByRole('region', { name: 'Review guidance' })).toContainText('how the project is distributed');
    await expect(licGroup).toContainText('Imported from Desk 2.1');

    await taskEvidence(page, 'sec16-plain-language-view', true);
    await expectNoHorizontalOverflow(page);
    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  });
});
