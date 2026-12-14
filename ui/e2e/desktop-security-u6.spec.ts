import { test, expect, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type {
  ProjectEdgeSecurity,
  ProjectPassiveAudit,
  ProjectScans,
  SecurityFinding,
  SecurityReviewStatus,
  SecurityScanDetail,
  SecurityScanSummary,
} from '../src/lib/api/types/ide-security';
import { expectNoHorizontalOverflow } from './helpers';
import { apiCtx } from './seed';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block', viewport: { width: 1280, height: 800 } });

const stamp = `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`;
const PROJECT_ID = `proj-u6-${stamp}`;
const PROJECT_NAME = `Offline Policy ${stamp}`;
const SCAN_CURRENT = 'scan-u6-current';
const SCAN_PREV = 'scan-u6-previous';

let baseDir = '';
let alphaRoot = '';

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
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

test.describe('U6 offline saved-counts policy comparison and fail-closed states', () => {
  test.beforeAll(async () => {
    baseDir = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-u6-')));
    alphaRoot = join(baseDir, 'alpha-service');
    mkdirSync(alphaRoot, { recursive: true });
    writeFileSync(join(alphaRoot, 'README.md'), '# alpha-service\n');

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

  test('U6: policy preview ignores hidden severities and display filters, repeats identical Reference vs Proposed decisions, exports matching CLI policy and fails closed on incomplete counts', async ({ page }, info) => {
    await taskTheme(page);
    const errors: string[] = [];
    const writes: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('request', (req) => {
      if (req.url().includes('/security/') && req.method() !== 'GET') writes.push(`${req.method()} ${req.url()}`);
    });

    const now = '2026-12-01T10:00:00Z';
    const ver = { version: '0.60.0', updated_at: now, checked_at: now };
    const currentSummary: SecurityScanSummary = {
      id: SCAN_CURRENT,
      status: 'completed',
      created_at: now,
      started_at: now,
      finished_at: '2026-12-01T10:00:10Z',
      engine: ver,
      metrics: { wall_ms: 800, peak_cpu_percent: 10, peak_rss_bytes: 16 * 1024 * 1024 },
      error: null,
      count: 5,
      engines: [{ name: 'trivy', version: ver, metrics: { wall_ms: 800, peak_cpu_percent: 10, peak_rss_bytes: 16 * 1024 * 1024 }, mode: 'full' }],
      trigger: 'manual',
      skipped: [],
      scanned_roots: [alphaRoot],
    };
    const prevSummary: SecurityScanSummary = {
      ...currentSummary,
      id: SCAN_PREV,
      created_at: '2026-11-28T10:00:00Z',
      count: 3,
    };

    const findings: SecurityFinding[] = [
      { fingerprint: 'u6-1', engine: 'trivy', check: 'vulnerability', severity: 'high', relevance: 'applicable', root: alphaRoot, path: 'README.md', line: 1, rule: 'U6-1', title: 'High item one', description: '', fix: '' },
      { fingerprint: 'u6-2', engine: 'trivy', check: 'vulnerability', severity: 'high', relevance: 'applicable', root: alphaRoot, path: 'README.md', line: 1, rule: 'U6-2', title: 'High item two', description: '', fix: '' },
      { fingerprint: 'u6-3', engine: 'trivy', check: 'vulnerability', severity: 'medium', relevance: 'applicable', root: alphaRoot, path: 'README.md', line: 1, rule: 'U6-3', title: 'Medium item three', description: '', fix: '' },
      { fingerprint: 'u6-4', engine: 'trivy', check: 'vulnerability', severity: 'low', relevance: 'applicable', root: alphaRoot, path: 'README.md', line: 1, rule: 'U6-4', title: 'In-progress item', description: '', fix: '' },
      { fingerprint: 'u6-5', engine: 'trivy', check: 'vulnerability', severity: 'low', relevance: 'applicable', root: alphaRoot, path: 'README.md', line: 1, rule: 'U6-5', title: 'Dismissed item', description: '', fix: '' },
    ];

    const detail: SecurityScanDetail = {
      scan: currentSummary,
      findings,
      annotations: {
        existing: [],
        baseline: [],
        suppressions: { 'u6-4': 'Linked', 'u6-5': 'Not relevant' },
        in_progress: { 'u6-4': { repo_id: 'alpha', number: 7 } },
      },
      finding_count: 5,
    };

    const overview: ProjectScans = {
      settings: { checks: ['vulnerability'], excludes: [], parallelism: 2, memory_mib: 1024, timeout_secs: 300, include_tests: true, excluded_roots: [], root_excludes: {} },
      engine: ver,
      opengrep: null,
      nuclei: null,
      scans: [currentSummary, prevSummary],
      schedule: null,
      baseline: null,
      roots: [alphaRoot],
    };

    const passive: ProjectPassiveAudit = { confirmed: null, candidates: [], active_schedule: { grant: null, offer: null, blocked: null } };
    const edge: ProjectEdgeSecurity = { providers: [], supported: [] };

    const validCurrentCounts: SecurityReviewStatus = {
      total: 5,
      open: 3,
      in_progress: 1,
      not_relevant: 1,
      false_positives: 0,
      skipped_engines: 0,
      truncated: false,
      scope_changed: false,
    };
    const validPrevCounts: SecurityReviewStatus = {
      total: 3,
      open: 1,
      in_progress: 1,
      not_relevant: 1,
      false_positives: 0,
      skipped_engines: 0,
      truncated: false,
      scope_changed: false,
    };

    let currentStatusMode: 'ok' | 'truncated' | 'scope_changed' | 'skipped' | 'inconsistent' | '503' = 'truncated';
    let prevStatusTruncated = false;

    const secRe = new RegExp(`/api/v1/ide/projects/${escapeRegExp(PROJECT_ID)}/security(?:/([^?]+))?(?:\\?.*)?$`);
    await page.route(secRe, async (route) => {
      const url = new URL(route.request().url());
      const sub = secRe.exec(url.pathname)?.[1] ?? '';
      if (!sub) return route.fulfill({ json: overview });
      if (sub === `scans/${SCAN_CURRENT}`) return route.fulfill({ json: detail });
      if (sub === `scans/${SCAN_CURRENT}/review-status`) {
        if (currentStatusMode === '503') return route.fulfill({ status: 503, json: { message: 'Review totals busy' } });
        if (currentStatusMode === 'truncated') return route.fulfill({ json: { ...validCurrentCounts, truncated: true } });
        if (currentStatusMode === 'scope_changed') return route.fulfill({ json: { ...validCurrentCounts, scope_changed: true } });
        if (currentStatusMode === 'skipped') return route.fulfill({ json: { ...validCurrentCounts, skipped_engines: 1 } });
        if (currentStatusMode === 'inconsistent') return route.fulfill({ json: { ...validCurrentCounts, total: 99 } });
        return route.fulfill({ json: validCurrentCounts });
      }
      if (sub === `scans/${SCAN_PREV}/review-status`) {
        return route.fulfill({ json: { ...validPrevCounts, truncated: prevStatusTruncated } });
      }
      if (sub === 'dast') return route.fulfill({ json: passive });
      if (sub === 'edge') return route.fulfill({ json: edge });
      return route.continue();
    });

    await openProjectSecurity(page);
    const panel = page.getByTestId('ide-security-page');
    const rows = panel.getByTestId('security-finding-group');
    await expect(rows).toHaveCount(3);

    // 1) Apply aggressive display preferences (Hide High + Hide Medium + non-matching search -> 0 visible rows)
    const filtersToggle = panel.getByRole('button', { name: /^Filters/ });
    await filtersToggle.click();
    await panel.getByRole('checkbox', { name: 'Hide High', exact: true }).check();
    await panel.getByRole('checkbox', { name: 'Hide Medium', exact: true }).check();
    await filtersToggle.click();
    await panel.getByLabel('Search findings').fill('no-match-u6');
    await expect(panel).toContainText('No matching findings');

    // Open Compare CI policies…
    await panel.getByTestId('security-review-rules').locator('summary').click();
    await panel.getByRole('button', { name: 'Compare CI policies…' }).click();
    const dialog = page.getByRole('dialog', { name: 'Compare CI policies' });

    // 2) Fail-closed completeness checks + 503 retry
    await expect(dialog).toContainText('Current report. Some rows were omitted.');
    currentStatusMode = 'scope_changed';
    await dialog.getByRole('button', { name: /Retry/i }).click();
    await expect(dialog).toContainText('Current report. Project folders have changed.');

    currentStatusMode = 'skipped';
    await dialog.getByRole('button', { name: /Retry/i }).click();
    await expect(dialog).toContainText('Current report. One or more checks did not finish.');

    currentStatusMode = 'inconsistent';
    await dialog.getByRole('button', { name: /Retry/i }).click();
    await expect(dialog).toContainText('Current report. The saved counts are inconsistent.');

    currentStatusMode = '503';
    await dialog.getByRole('button', { name: /Retry/i }).click();
    await expect(dialog).toContainText('Review totals busy');

    // 3) Recover to complete saved totals -> completely unaffected by hidden severities or search filter!
    currentStatusMode = 'ok';
    await dialog.getByRole('button', { name: /Retry/i }).click();
    await expect(dialog).toContainText('5 total · 3 open · 1 in progress · 1 not relevant');

    const referenceGroup = dialog.getByRole('group', { name: /Reference/ });
    const proposedGroup = dialog.getByRole('group', { name: /Proposed/ });
    const exportBtn = dialog.getByRole('button', { name: 'Export proposed policy' });
    await expect(exportBtn).toBeDisabled();

    // Side-by-side Reference (passes) vs Proposed (fails) on same saved counts
    await referenceGroup.getByLabel('Open items', { exact: true }).fill('3');
    await referenceGroup.getByLabel('In progress', { exact: true }).fill('1');
    await expect(referenceGroup).toContainText('Would pass');

    await proposedGroup.getByLabel('Open items', { exact: true }).fill('2');
    await proposedGroup.getByLabel('Increase in open items').fill('1');
    await expect(proposedGroup).toContainText('Choose an earlier report');

    // Incomplete earlier report fails closed cleanly
    prevStatusTruncated = true;
    await dialog.getByRole('combobox').selectOption(SCAN_PREV);
    await expect(dialog).toContainText('Earlier report. Some rows were omitted.');

    // Complete earlier report evaluates total vs net growth accurately
    prevStatusTruncated = false;
    await dialog.getByRole('button', { name: /Retry/i }).click();
    await expect(referenceGroup).toContainText('Would pass');
    await expect(proposedGroup).toContainText('Would fail');
    await expect(proposedGroup).toContainText('Open items · 3 > 2');
    await expect(proposedGroup).toContainText('Increase in open items · 2 > 1');
    await expect(exportBtn).toBeEnabled();

    await taskEvidence(page, 'u6-policy-preview', true);

    // 4) Exported proposed policy matches offline CLI preview verdict with zero mutations
    const proposedPath = info.outputPath('u6-proposed.json');
    const referencePath = info.outputPath('u6-reference.json');
    const prevCountsPath = info.outputPath('u6-prev.json');
    writeFileSync(referencePath, JSON.stringify({ version: 1, max_open: 3, max_in_progress: 1 }));
    writeFileSync(prevCountsPath, JSON.stringify(validPrevCounts));

    const downloadPromise = page.waitForEvent('download');
    await exportBtn.click();
    await (await downloadPromise).saveAs(proposedPath);
    expect(JSON.parse(readFileSync(proposedPath, 'utf8'))).toEqual({
      version: 1,
      max_open: 2,
      max_unreviewed_growth: 1,
    });

    const cliResult = JSON.parse(execFileSync(process.execPath, [
      'scripts/security-review-status.mjs',
      '--previous', prevCountsPath,
      '--policy', referencePath,
      '--compare-policy', proposedPath,
    ], { input: JSON.stringify(validCurrentCounts), encoding: 'utf8' }));
    expect(cliResult.status).toBe('passed');
    expect(cliResult.preview.status).toBe('policy_failed');
    expect(cliResult.preview.checks).toEqual([
      { rule: 'max_open', actual: 3, limit: 2, passed: false },
      { rule: 'max_unreviewed_growth', actual: 2, limit: 1, passed: false },
    ]);

    // 5) Repeatability check: close & reopen modal -> same saved totals & repeatable verdicts
    await page.keyboard.press('Escape');
    await expect(dialog).toBeHidden();
    await panel.getByRole('button', { name: 'Compare CI policies…' }).click();
    await expect(dialog).toContainText('5 total · 3 open · 1 in progress · 1 not relevant');
    await referenceGroup.getByLabel('Open items', { exact: true }).fill('3');
    await expect(referenceGroup).toContainText('Would pass');

    await page.keyboard.press('Escape');
    await expect(dialog).toBeHidden();
    await expectNoHorizontalOverflow(page);
    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  });
});
