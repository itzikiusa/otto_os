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
const PROJECT_ID = `proj-sec1112-${stamp}`;
const PROJECT_NAME = `Offline DAST Secrets ${stamp}`;
const SCAN_ID = 'scan-offline-sec1112';

let baseDir = '';
let alphaRoot = '';

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

async function installOfflineReport(
  page: Page,
  findings: SecurityFinding[],
  skipped: SecurityScanSummary['skipped'] = [],
) {
  const roots = [alphaRoot];
  const now = '2026-12-01T10:00:00Z';
  const ver = { version: '1.0.0', updated_at: now, checked_at: now };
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
      { name: 'owasp-zap', version: { version: '2.16.0', updated_at: now, checked_at: now }, metrics: { wall_ms: 500, peak_cpu_percent: 10, peak_rss_bytes: 16 * 1024 * 1024 }, mode: 'full' },
      { name: 'gitleaks', version: { version: '8.24.0', updated_at: now, checked_at: now }, metrics: { wall_ms: 400, peak_cpu_percent: 8, peak_rss_bytes: 12 * 1024 * 1024 }, mode: 'full' },
      { name: 'opengrep', version: ver, metrics: { wall_ms: 300, peak_cpu_percent: 6, peak_rss_bytes: 8 * 1024 * 1024 }, mode: 'full' },
    ],
    trigger: 'manual',
    skipped,
    scanned_roots: roots,
  };

  const overview: ProjectScans = {
    settings: { checks: ['vulnerability', 'sast', 'secret', 'dast', 'edge'], excludes: [], parallelism: 2, memory_mib: 1024, timeout_secs: 300, include_tests: true, excluded_roots: [], root_excludes: {} },
    engine: ver,
    opengrep: ver,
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

test.describe('SEC11 & SEC12 offline dynamic separation and test/historical secret reviewability', () => {
  test.beforeAll(async () => {
    baseDir = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-sec1112-')));
    alphaRoot = join(baseDir, 'alpha-service');
    mkdirSync(join(alphaRoot, 'src'), { recursive: true });
    mkdirSync(join(alphaRoot, 'crypto'), { recursive: true });
    mkdirSync(join(alphaRoot, 'testsutil'), { recursive: true });
    mkdirSync(join(alphaRoot, '__fixtures__'), { recursive: true });
    writeFileSync(join(alphaRoot, 'README.md'), '# alpha-service\n');
    writeFileSync(join(alphaRoot, 'src', 'auth.go'), 'package auth\nconst sampleValue = "SYNTHETIC_DEMO_MARKER_999999"\n');
    writeFileSync(join(alphaRoot, 'crypto', 'auth_test.go'), 'package crypto\nconst fixtureVal = "test-placeholder"\n');
    writeFileSync(join(alphaRoot, 'testsutil', 'db_helper.go'), 'package testsutil\nconst helperVal = "helper-placeholder"\n');
    writeFileSync(join(alphaRoot, '__fixtures__', 'sample_token.env'), 'SAMPLE_KEY=fixture-placeholder\n');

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

  test('SEC11: dynamic DAST and Edge results stay separate from static reachability, flag skipped dynamic coverage and initiate zero live activity', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    const writes: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('request', (req) => {
      if (req.url().includes('/security/') && req.method() !== 'GET') writes.push(`${req.method()} ${req.url()}`);
      if (req.url().includes('example.invalid')) writes.push(`EXTERNAL ${req.url()}`);
    });

    const findings: SecurityFinding[] = [
      {
        fingerprint: 'sec11-dast-1',
        engine: 'owasp-zap',
        check: 'dast',
        severity: 'medium',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'https://staging.example.invalid/api/health',
        line: null,
        rule: 'ZAP-10021',
        title: 'Missing X-Content-Type-Options header (staging)',
        description: 'Recorded during authorized staging check.',
        fix: 'Set X-Content-Type-Options: nosniff.',
      },
      {
        fingerprint: 'sec11-edge-1',
        engine: 'cloudflare',
        check: 'edge',
        severity: 'low',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'https://staging.example.invalid/',
        line: null,
        rule: 'EDGE-HSTS',
        title: 'Edge HSTS preload advisory',
        description: 'Recorded edge configuration posture.',
        fix: 'Review edge TLS header settings.',
      },
      {
        fingerprint: 'sec11-sast-1',
        engine: 'opengrep',
        check: 'sast',
        severity: 'high',
        relevance: 'applicable',
        reachability: { state: 'flow_reported', steps: [], truncated: false },
        root: alphaRoot,
        path: 'src/auth.go',
        line: 2,
        rule: 'SEC11-STATIC',
        title: 'Static source analysis item',
        description: 'Synthetic static finding.',
        fix: '',
      },
    ];

    await installOfflineReport(page, findings, [
      { engine: 'nuclei', failed: false, reason: 'Stale target confirmation — skipped active dynamic pass' },
    ]);
    await openProjectSecurity(page);

    const panel = page.getByTestId('ide-security-page');
    const summary = panel.getByTestId('security-scan-summary');

    // Static reachability denominator is 1 (SAST only — DAST & Edge stay separate!)
    await expect(summary).toContainText('Reachability assessed for 1 of 1');
    await expect(panel).toContainText('Partial coverage');
    await expect(panel).toContainText('Nuclei skipped: Stale target confirmation — skipped active dynamic pass');

    // Area counts separate Running app (DAST) and Edge / CDN from Source code (SAST)
    await panel.locator('.sec-scope-summary').click();
    await expect(panel).toContainText('Running app (DAST)');
    await expect(panel).toContainText('Edge / CDN');

    // Category tabs keep Edge / WAF and DAST separate from Source analysis (single visible group auto-expands)
    await panel.getByRole('button', { name: 'Edge / WAF (1)' }).click();
    const edgeRow = panel.getByTestId('security-finding-group');
    await expect(edgeRow).toHaveCount(1);
    await expect(edgeRow).toContainText('Edge HSTS preload advisory');
    await expect(edgeRow.locator('.sec-row-toggle')).toHaveAttribute('aria-expanded', 'true');
    await expect(edgeRow.getByRole('button', { name: 'Open in IDE' })).toHaveCount(0);

    // Filter to DAST: auto-expanded single group shows environment/time caveat, Copy curl, and NO Open in IDE button
    await panel.getByRole('button', { name: 'DAST (1)' }).click();
    const dastRow = panel.getByTestId('security-finding-group');
    await expect(dastRow).toHaveCount(1);
    await expect(dastRow.locator('.sec-row-toggle')).toHaveAttribute('aria-expanded', 'true');
    await expect(dastRow).toContainText('The observation applies to the environment and time of this report. Current behavior may differ.');
    await expect(dastRow.getByRole('button', { name: 'Copy curl' })).toBeVisible();
    await expect(dastRow.getByRole('button', { name: 'Open in IDE' })).toHaveCount(0);

    await taskEvidence(page, 'sec11-dynamic-separation', true);
    await expectNoHorizontalOverflow(page);
    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  });

  test('SEC12: test, helper, fixture, production and historical secret contexts stay distinct, masked by default, and independently reviewable', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    const writes: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('request', (req) => {
      if (req.url().includes('/security/') && req.method() !== 'GET') writes.push(`${req.method()} ${req.url()}`);
    });

    const findings: SecurityFinding[] = [
      {
        fingerprint: 'sec12-prod',
        engine: 'gitleaks',
        check: 'secret',
        severity: 'high',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'src/auth.go',
        line: 2,
        rule: 'sample-prod-token',
        title: 'Production auth file secret candidate',
        description: 'Redacted production candidate.',
        fix: '',
      },
      {
        fingerprint: 'sec12-test',
        engine: 'gitleaks',
        check: 'secret',
        severity: 'high',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'crypto/auth_test.go',
        line: 2,
        rule: 'sample-test-token',
        title: 'Test file secret candidate',
        description: 'Redacted test candidate.',
        fix: '',
      },
      {
        fingerprint: 'sec12-helper',
        engine: 'gitleaks',
        check: 'secret',
        severity: 'high',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'testsutil/db_helper.go',
        line: 2,
        rule: 'sample-helper-token',
        title: 'Test helper secret candidate',
        description: 'Redacted helper candidate.',
        fix: '',
      },
      {
        fingerprint: 'sec12-fixture',
        engine: 'gitleaks',
        check: 'secret',
        severity: 'high',
        relevance: 'applicable',
        root: alphaRoot,
        path: '__fixtures__/sample_token.env',
        line: 1,
        rule: 'sample-fixture-token',
        title: 'Test fixture secret candidate',
        description: 'Redacted fixture candidate.',
        fix: '',
      },
      {
        fingerprint: 'sec12-history',
        engine: 'gitleaks',
        check: 'secret',
        severity: 'high',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'legacy/old.env',
        line: 4,
        rule: 'sample-history-token',
        title: 'Historical commit secret candidate',
        description: "Gitleaks rule 'sample-history-token' detected a potential secret in git history (commit a1b2c3d4). Secret values are redacted and never persisted.",
        fix: '',
      },
    ];

    await installOfflineReport(page, findings);
    await openProjectSecurity(page);

    const panel = page.getByTestId('ide-security-page');
    const rows = panel.getByTestId('security-finding-group');
    await expect(rows).toHaveCount(5);

    // 1) Each context carries its exact distinct label (and production has NO test label)
    const prodRow = rows.filter({ hasText: 'Production auth file secret candidate' });
    await expect(prodRow).not.toContainText('Test file');
    await expect(prodRow).not.toContainText('Test fixture');

    const testRow = rows.filter({ hasText: 'Test file secret candidate' });
    await expect(testRow).toContainText('Test file');

    const helperRow = rows.filter({ hasText: 'Test helper secret candidate' });
    await expect(helperRow).toContainText('Test helper');

    const fixtureRow = rows.filter({ hasText: 'Test fixture secret candidate' });
    await expect(fixtureRow).toContainText('Test fixture');
    await fixtureRow.locator('.sec-row-toggle').click();
    await expect(fixtureRow).toContainText('Test paths can contain sample data or real credentials. Confirm the value was only a fixture before marking it not relevant.');
    await expect(fixtureRow.getByRole('button', { name: 'Suppress' })).toBeVisible();

    // 2) Historical commit context explains earlier commit and labels current-checkout actions clearly
    const histRow = rows.filter({ hasText: 'Historical commit secret candidate' });
    await expect(histRow).toContainText('Git history');
    await histRow.locator('.sec-row-toggle').click();
    await expect(histRow).toContainText('a1b2c3d4');
    await expect(histRow).toContainText('This report describes an earlier commit. The current checkout may differ.');
    await expect(histRow.getByRole('button', { name: 'View current code', exact: true })).toBeVisible();
    await expect(histRow.getByRole('button', { name: 'Open current file in IDE', exact: true })).toBeVisible();

    // 3) Production current-file secret snippet is MASKED by default with explicit Reveal line control
    await prodRow.locator('.sec-row-toggle').click();
    await prodRow.getByRole('button', { name: 'View code', exact: true }).click();
    const snippet = prodRow.getByTestId('security-code-snippet');
    await expect(snippet).toBeVisible();
    await expect(snippet).not.toContainText('SYNTHETIC_DEMO_MARKER_999999');
    await expect(snippet.getByRole('button', { name: 'Reveal line', exact: true })).toBeVisible();

    await taskEvidence(page, 'sec12-secret-contexts', true);
    await expectNoHorizontalOverflow(page);
    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  });
});
