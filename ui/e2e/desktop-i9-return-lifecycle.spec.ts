// I9 follow-through (i9-return / i9-194-return / i9-199-reports): verifies
// one-shot reportBacklink cleanup across Browser Back/Forward and IDE
// project-switch navigation, plus fallback focus to Back to IDE when a
// bookmarked report or occurrence is gone on return, using offline synthetic
// local placeholder records only.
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
const PROJ_A_ID = `i9ret-alpha-${RUN_TAG}`;
const PROJ_A_NAME = `I9Ret Alpha ${RUN_TAG}`;
const PROJ_B_ID = `i9ret-beta-${RUN_TAG}`;
const PROJ_B_NAME = `I9Ret Beta ${RUN_TAG}`;
const REPO_ID = `unavailable-lifecycle-${RUN_TAG}`;

function makeSettings(): ProjectScans['settings'] {
  return {
    checks: ['sast'],
    excludes: [],
    include_tests: true,
    excluded_roots: [],
    root_excludes: {},
    parallelism: 2,
    memory_mib: 1024,
    timeout_secs: 60,
  };
}

function makeOverview(root: string): ProjectScans {
  const createdAt = '2026-12-14T10:00:00Z';
  const finding: SecurityFinding = {
    fingerprint: 'i9ret-linked-fp',
    engine: 'opengrep',
    check: 'sast',
    severity: 'high',
    relevance: 'applicable',
    root,
    path: 'src/placeholder.ts',
    line: 1,
    end_line: 1,
    rule: 'PLACEHOLDER-RET-01',
    title: 'Placeholder backlink lifecycle record',
    description: 'Offline local placeholder item.',
    fix: '',
    fixed_version: '2.0.0',
    cve_ids: ['example-id'],
  };
  const scan: SecurityScanSummary = {
    id: 'scan-i9ret-1',
    status: 'completed',
    trigger: 'manual',
    created_at: createdAt,
    started_at: createdAt,
    finished_at: createdAt,
    count: 1,
    truncated: false,
    engine: null,
    metrics: null,
    error: null,
    skipped: [],
    scanned_roots: [root],
    engines: [
      {
        name: 'opengrep',
        mode: 'full',
        metrics: { wall_ms: 50, peak_cpu_percent: 5, peak_rss_bytes: 32 * 1024 * 1024 },
        version: { version: '1.0.0', updated_at: createdAt, checked_at: createdAt },
      },
    ],
  };
  const detail: SecurityScanDetail = {
    scan,
    findings: [finding],
    truncated: false,
    annotations: {
      suppressions: {},
      false_positives: [],
      in_progress: { 'i9ret-linked-fp': { repo_id: REPO_ID, number: 19 } },
      outcomes: {},
      existing: [finding.fingerprint],
      baseline: [],
    },
  };
  return {
    settings: makeSettings(),
    schedule: null,
    engine: null,
    opengrep: null,
    nuclei: null,
    roots: [root],
    scans: [scan],
    baseline: null,
    latest_detail: detail,
  };
}

function makeReturnMissFixture(root: string) {
  const olderAt = '2026-12-13T10:00:00Z';
  const newerAt = '2026-12-14T10:00:00Z';
  const olderScanId = 'scan-i9ret-older';
  const newerScanId = 'scan-i9ret-newer';
  const makeEngine = (at: string): SecurityScanSummary['engines'] => [
    {
      name: 'opengrep',
      mode: 'full',
      metrics: { wall_ms: 50, peak_cpu_percent: 5, peak_rss_bytes: 32 * 1024 * 1024 },
      version: { version: '1.0.0', updated_at: at, checked_at: at },
    },
  ];
  const olderFinding: SecurityFinding = {
    fingerprint: 'i9ret-older-linked-fp',
    engine: 'opengrep',
    check: 'sast',
    severity: 'high',
    relevance: 'applicable',
    root,
    path: 'src/placeholder.ts',
    line: 1,
    end_line: 1,
    rule: 'PLACEHOLDER-RET-OLD',
    title: 'Placeholder older report record',
    description: 'Offline local placeholder item on older report.',
    fix: '',
  };
  const newerFinding: SecurityFinding = {
    ...olderFinding,
    fingerprint: 'i9ret-newer-open-fp',
    rule: 'PLACEHOLDER-RET-NEW',
    title: 'Placeholder newer fallback record',
    description: 'Offline local placeholder item on newer fallback report.',
  };
  const olderScan: SecurityScanSummary = {
    id: olderScanId,
    status: 'completed',
    trigger: 'manual',
    created_at: olderAt,
    started_at: olderAt,
    finished_at: olderAt,
    count: 1,
    truncated: false,
    engine: null,
    metrics: null,
    error: null,
    skipped: [],
    scanned_roots: [root],
    engines: makeEngine(olderAt),
  };
  const newerScan: SecurityScanSummary = {
    ...olderScan,
    id: newerScanId,
    created_at: newerAt,
    started_at: newerAt,
    finished_at: newerAt,
    engines: makeEngine(newerAt),
  };
  const olderDetail: SecurityScanDetail = {
    scan: olderScan,
    findings: [olderFinding],
    truncated: false,
    annotations: {
      suppressions: {},
      false_positives: [],
      in_progress: { 'i9ret-older-linked-fp': { repo_id: REPO_ID, number: 19 } },
      outcomes: {},
      existing: [],
      baseline: [],
    },
  };
  const newerDetail: SecurityScanDetail = {
    scan: newerScan,
    findings: [newerFinding],
    truncated: false,
    annotations: {
      suppressions: {},
      false_positives: [],
      in_progress: {},
      outcomes: {},
      existing: [],
      baseline: [],
    },
  };
  const baseOverview = {
    settings: makeSettings(),
    schedule: null,
    engine: null,
    opengrep: null,
    nuclei: null,
    roots: [root],
    baseline: null,
    latest_detail: newerDetail,
  };
  const withOlder: ProjectScans = { ...baseOverview, scans: [newerScan, olderScan] };
  const withoutOlder: ProjectScans = { ...baseOverview, scans: [newerScan] };
  return { olderScanId, newerScanId, olderDetail, newerDetail, withOlder, withoutOlder };
}

async function openProjectIde(page: Page, project: { id: string; root: string }, projectName: string): Promise<void> {
  const { ctx, base } = await apiCtx();
  let workspaceId = '';
  try {
    const created = await ctx.post(`${base}/api/v1/workspaces`, {
      data: { name: `I9Ret ws ${project.id.slice(-6)}`, root_path: project.root },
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
  }, [project.id, workspaceId]);
  await page.goto('/#/ide');
  const switcher = page.getByTestId('ide-target-switcher');
  await expect(switcher).toBeVisible({ timeout: 25_000 });
  const adopted = await expect(switcher).toContainText(projectName, { timeout: 10_000 }).then(() => true, () => false);
  if (!adopted) {
    await switcher.click();
    const opt = page.getByTestId('ide-named-project-option').filter({ hasText: projectName }).first();
    await expect(opt).toBeVisible({ timeout: 15_000 });
    await opt.click();
  }
  await expect(switcher).toContainText(projectName, { timeout: 20_000 });
}

test.describe('I9 one-shot reportBacklink lifecycle (Browser Back/Forward and project switch)', () => {
  test.describe.configure({ mode: 'serial' });

  let baseDir = '';
  let rootA = '';
  let rootB = '';

  test.beforeAll(async () => {
    baseDir = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-i9ret-')));
    rootA = join(baseDir, 'alpha-svc');
    rootB = join(baseDir, 'beta-svc');
    for (const dir of [rootA, rootB]) {
      mkdirSync(join(dir, 'src'), { recursive: true });
      writeFileSync(join(dir, 'src', 'placeholder.ts'), 'export const ok = 1;\n');
    }

    const { ctx, base } = await apiCtx();
    for (const proj of [
      { id: PROJ_A_ID, name: PROJ_A_NAME, primary_root: rootA, folders: [rootA] },
      { id: PROJ_B_ID, name: PROJ_B_NAME, primary_root: rootB, folders: [rootB] },
    ]) {
      const resp = await ctx.post(`${base}/api/v1/ide/projects`, { data: { ...proj, pinned: true } });
      expect(resp.ok(), `POST /api/v1/ide/projects (${proj.id})`).toBe(true);
    }
    await ctx.dispose();
  });

  test.afterAll(async () => {
    try {
      const { ctx, base } = await apiCtx();
      for (const id of [PROJ_A_ID, PROJ_B_ID]) {
        await ctx.delete(`${base}/api/v1/ide/projects/${encodeURIComponent(id)}`);
      }
      await ctx.dispose();
    } catch { /* best-effort */ }
    if (baseDir) rmSync(baseDir, { recursive: true, force: true });
  });

  async function routeProjectA(page: Page) {
    const overviewA = makeOverview(rootA);
    await page.route(`**/api/v1/ide/projects/${encodeURIComponent(PROJ_A_ID)}/security**`, async (route) => {
      const url = route.request().url();
      if (url.includes('/dast')) {
        await route.fulfill({ json: { candidates: [], confirmed: null, scheduled_active: null } });
        return;
      }
      if (url.includes('/review-history')) {
        await route.fulfill({ json: {
          current: { state: 'in_progress', repo_id: REPO_ID, number: 19 },
          events: [], next_before: null, latest_event: 1, outcome: null,
        } });
        return;
      }
      if (url.includes('/scans/scan-i9ret-1')) {
        await route.fulfill({ json: overviewA.latest_detail });
        return;
      }
      await route.fulfill({ json: overviewA });
    });
  }

  test('Browser Back consumes one-shot Back to report so Browser Forward shows no stale button', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    await routeProjectA(page);

    await openProjectIde(page, { id: PROJ_A_ID, root: rootA }, PROJ_A_NAME);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    await expect(panel).toBeVisible({ timeout: 20_000 });
    await panel.getByRole('button', { name: 'Include reviewed findings' }).click();
    await panel.getByRole('button', { name: /^Filters/ }).click();
    const pills = panel.getByRole('group', { name: 'Quick filters' });
    const filters = ['Fix available', 'Has CVE', 'Persisted'];
    for (const name of filters) await pills.getByRole('button', { name, exact: true }).click();
    await panel.getByRole('button', { name: 'In progress · PR #19' }).click();

    await expect(page).toHaveURL(new RegExp(`#/git/${REPO_ID}/pr/19$`));
    await expect(page.getByText('Repository not found')).toBeVisible({ timeout: 15_000 });
    await expect(page.getByRole('button', { name: 'Back to report' })).toBeVisible();

    // Return via Browser Back -> exact occurrence restored on Project A
    await page.goBack();
    await expect(panel).toBeVisible({ timeout: 20_000 });
    await expect(page.getByRole('banner')).toContainText(PROJ_A_NAME);
    const restored = panel.getByTestId('security-finding-group').filter({ hasText: 'Placeholder backlink lifecycle record' });
    await expect(restored).toHaveCount(1);
    await expect(restored.locator(':focus')).toHaveCount(1, { timeout: 10_000 });

    for (const name of filters) {
      await expect(pills.getByRole('button', { name, exact: true })).toHaveAttribute('aria-pressed', 'true');
    }
    await taskEvidence(page, 'i9-return-quick-filters', true);

    // Browser Forward back to the PR -> one-shot backlink was cleared (no stale button)
    await page.goForward();
    await expect(page).toHaveURL(new RegExp(`#/git/${REPO_ID}/pr/19$`));
    await expect(page.getByText('Repository not found')).toBeVisible({ timeout: 15_000 });
    await expect(page.getByRole('button', { name: 'Back to report' })).toHaveCount(0);
    await taskEvidence(page, 'i9ret-forward-no-stale-backlink', true);

    await expectNoHorizontalOverflow(page);
    expect(errors, errors.join('\n')).toEqual([]);
  });

  test('Review history checks a linked PR explicitly and returns to the original occurrence', async ({ page }) => {
    await taskTheme(page);
    await routeProjectA(page);
    let reads = 0;
    await page.route('**/api/v1/repos/' + REPO_ID + '/prs/19', async route => {
      expect(route.request().method()).toBe('GET');
      reads++;
      if (reads === 1) await route.fulfill({ status: 403, json: { message: 'Hidden title marker' } });
      else await route.fulfill({ json: { number: 19, state: 'merged', title: 'Hidden title marker' } });
    });
    await openProjectIde(page, { id: PROJ_A_ID, root: rootA }, PROJ_A_NAME);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    await panel.getByRole('button', { name: 'Include reviewed findings' }).click();
    await panel.getByRole('button', { name: 'Review history' }).click();
    const links = page.getByRole('group', { name: 'Linked work' });
    await expect(links).toContainText('PR status not checked');
    expect(reads).toBe(0);
    await links.getByRole('button', { name: 'Check PR status' }).click();
    await expect(links).toContainText('item is unavailable');
    await expect(links).not.toContainText('Hidden title marker');
    await links.getByRole('button', { name: 'Check PR status' }).click();
    await expect(links).toContainText('Merged · Checked');
    await expect(links).toContainText('Review unchanged');
    const history = page.getByRole('dialog', { name: 'Review history' });
    await expect(history).toContainText('Restoring this finding won’t change the pull request.');
    await expect(history).not.toContainText('Project suppression');
    expect(reads).toBe(2);
    await page.setViewportSize({ width: 390, height: 844 });
    await expectNoHorizontalOverflow(page);
    await taskEvidence(page, 'i9-pr-review-phone', true);
    await page.setViewportSize({ width: 1280, height: 800 });
    await links.getByRole('button', { name: 'Open PR #19' }).click();
    await page.getByRole('button', { name: 'Back to report' }).click();
    const restored = panel.getByTestId('security-finding-group').filter({ hasText: 'Placeholder backlink lifecycle record' });
    await expect(restored.locator(':focus')).toHaveCount(1);
  });

  test('leaving linked PR to switch IDE projects clears Back to report so revisiting never routes to the wrong project', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    await routeProjectA(page);

    await openProjectIde(page, { id: PROJ_A_ID, root: rootA }, PROJ_A_NAME);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    await expect(panel).toBeVisible({ timeout: 20_000 });
    await panel.getByRole('button', { name: 'Include reviewed findings' }).click();
    await panel.getByRole('button', { name: 'In progress · PR #19' }).click();

    await expect(page).toHaveURL(new RegExp(`#/git/${REPO_ID}/pr/19$`));
    await expect(page.getByRole('button', { name: 'Back to report' })).toBeVisible({ timeout: 15_000 });

    // Leave PR for IDE and switch active project from Project A -> Project B
    await page.goto('/#/ide');
    const switcher = page.getByTestId('ide-target-switcher');
    await expect(switcher).toBeVisible({ timeout: 20_000 });
    await switcher.click();
    const optB = page.getByTestId('ide-named-project-option').filter({ hasText: PROJ_B_NAME }).first();
    await expect(optB).toBeVisible({ timeout: 15_000 });
    await optB.click();
    await expect(switcher).toContainText(PROJ_B_NAME, { timeout: 20_000 });

    // Revisit the PR route -> Back to report must be gone so it cannot jump to Project B's Security report
    await page.goto(`/#/git/${REPO_ID}/pr/19`);
    await expect(page.getByText('Repository not found')).toBeVisible({ timeout: 15_000 });
    await expect(page.getByRole('button', { name: 'Back to report' })).toHaveCount(0);
    await taskEvidence(page, 'i9ret-project-switch-cleared', true);

    await expectNoHorizontalOverflow(page);
    expect(errors, errors.join('\n')).toEqual([]);
  });

  test('returning via Back to report from an unavailable PR restores focus to Back to IDE when the saved report is gone', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));

    const fx = makeReturnMissFixture(rootA);
    let hideOlder = false;
    await page.route(`**/api/v1/ide/projects/${encodeURIComponent(PROJ_A_ID)}/security**`, async (route) => {
      const url = route.request().url();
      if (url.includes('/dast')) {
        await route.fulfill({ json: { candidates: [], confirmed: null, scheduled_active: null } });
        return;
      }
      if (url.includes(`/scans/${fx.olderScanId}`)) {
        if (hideOlder) {
          await route.fulfill({ status: 404, json: { code: 'not_found', message: 'Report not found.' } });
          return;
        }
        await route.fulfill({ json: fx.olderDetail });
        return;
      }
      if (url.includes(`/scans/${fx.newerScanId}`)) {
        await route.fulfill({ json: fx.newerDetail });
        return;
      }
      await route.fulfill({ json: hideOlder ? fx.withoutOlder : fx.withOlder });
    });

    await openProjectIde(page, { id: PROJ_A_ID, root: rootA }, PROJ_A_NAME);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    await expect(panel).toBeVisible({ timeout: 20_000 });

    const picker = panel.getByRole('combobox', { name: 'Report' });
    await expect(picker).toHaveValue(fx.newerScanId, { timeout: 20_000 });
    await picker.selectOption(fx.olderScanId);
    await panel.getByRole('button', { name: 'Include reviewed findings' }).click();

    const olderGroup = panel.getByTestId('security-finding-group').filter({ hasText: 'Placeholder older report record' });
    await expect(olderGroup).toHaveCount(1, { timeout: 15_000 });
    const toggle = olderGroup.locator('.sec-row-toggle');
    if ((await toggle.getAttribute('aria-expanded')) !== 'true') await toggle.click();
    await olderGroup.getByRole('button', { name: 'In progress · PR #19' }).click();

    // Unavailable PR destination: shows Repository not found + Back to report banner.
    await expect(page).toHaveURL(new RegExp(`#/git/${REPO_ID}/pr/19$`));
    await expect(page.getByText('Repository not found')).toBeVisible({ timeout: 15_000 });
    const backlink = page.getByRole('button', { name: 'Back to report' });
    await expect(backlink).toBeVisible();

    // Simulate the bookmarked older report disappearing before return (forces reportReturn.restore() miss).
    hideOlder = true;
    await backlink.click();

    await expect(panel).toBeVisible({ timeout: 20_000 });
    await expect(page).toHaveURL(/#\/ide\/security$/);
    await expect(page.getByRole('banner')).toContainText(PROJ_A_NAME);
    await expect(picker).toHaveValue(fx.newerScanId, { timeout: 15_000 });
    // Fallback report loads cleanly and no wrong item claims the stale occurrence bookmark.
    await expect(panel.getByTestId('security-finding-group').filter({ hasText: 'Placeholder newer fallback record' })).toHaveCount(1);
    await expect(panel.locator('[data-return-here]')).toHaveCount(0);
    // Focus must fall back to Back to IDE instead of dropping to document.body.
    await expect(page.locator('button[data-report-back]')).toBeFocused({ timeout: 10_000 });
    await taskEvidence(page, 'i9ret-missing-report-fallback-focus', true);

    // One-shot Back to report stays cleared on revisit to the unavailable PR.
    await page.goto(`/#/git/${REPO_ID}/pr/19`);
    await expect(page.getByText('Repository not found')).toBeVisible({ timeout: 15_000 });
    await expect(page.getByRole('button', { name: 'Back to report' })).toHaveCount(0);

    await expectNoHorizontalOverflow(page);
    expect(errors, errors.join('\n')).toEqual([]);
  });

  test('returning via Back to report restores focus to Back to IDE when the bookmarked occurrence is gone from the same report', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));

    const initialOverview = makeOverview(rootA);
    const remainingFinding: SecurityFinding = {
      ...initialOverview.latest_detail!.findings[0],
      fingerprint: 'i9ret-remaining-open-fp',
      rule: 'PLACEHOLDER-RET-REMAINING',
      title: 'Placeholder remaining report record',
      description: 'Offline local placeholder item remaining on the same report.',
    };
    const withoutOccurrenceDetail: SecurityScanDetail = {
      ...initialOverview.latest_detail!,
      findings: [remainingFinding],
      annotations: {
        ...initialOverview.latest_detail!.annotations,
        in_progress: {},
      },
    };
    const withoutOccurrenceOverview: ProjectScans = {
      ...initialOverview,
      latest_detail: withoutOccurrenceDetail,
    };

    let dropOccurrence = false;
    await page.route(`**/api/v1/ide/projects/${encodeURIComponent(PROJ_A_ID)}/security**`, async (route) => {
      const url = route.request().url();
      if (url.includes('/dast')) {
        await route.fulfill({ json: { candidates: [], confirmed: null, scheduled_active: null } });
        return;
      }
      if (url.includes('/scans/scan-i9ret-1')) {
        await route.fulfill({ json: dropOccurrence ? withoutOccurrenceDetail : initialOverview.latest_detail });
        return;
      }
      await route.fulfill({ json: dropOccurrence ? withoutOccurrenceOverview : initialOverview });
    });

    await openProjectIde(page, { id: PROJ_A_ID, root: rootA }, PROJ_A_NAME);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    await expect(panel).toBeVisible({ timeout: 20_000 });
    await panel.getByRole('button', { name: 'Include reviewed findings' }).click();
    await panel.getByRole('button', { name: 'In progress · PR #19' }).click();

    await expect(page).toHaveURL(new RegExp(`#/git/${REPO_ID}/pr/19$`));
    await expect(page.getByText('Repository not found')).toBeVisible({ timeout: 15_000 });
    const backlink = page.getByRole('button', { name: 'Back to report' });
    await expect(backlink).toBeVisible();

    // Same report stays selected, but the bookmarked occurrence is absent on return.
    dropOccurrence = true;
    await backlink.click();

    await expect(panel).toBeVisible({ timeout: 20_000 });
    await expect(page).toHaveURL(/#\/ide\/security$/);
    await expect(page.getByRole('banner')).toContainText(PROJ_A_NAME);
    const picker = panel.getByRole('combobox', { name: 'Report' });
    await expect(picker).toHaveValue('scan-i9ret-1', { timeout: 15_000 });
    await expect(panel.getByTestId('security-finding-group').filter({ hasText: 'Placeholder remaining report record' })).toHaveCount(1);
    await expect(panel.locator('[data-return-here]')).toHaveCount(0);
    await expect(page.locator('button[data-report-back]')).toBeFocused({ timeout: 10_000 });
    await taskEvidence(page, 'i9ret-missing-occurrence-fallback-focus', true);

    await page.goto(`/#/git/${REPO_ID}/pr/19`);
    await expect(page.getByText('Repository not found')).toBeVisible({ timeout: 15_000 });
    await expect(page.getByRole('button', { name: 'Back to report' })).toHaveCount(0);

    await expectNoHorizontalOverflow(page);
    expect(errors, errors.join('\n')).toEqual([]);
  });
});
