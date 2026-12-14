import { expect, test, type Page } from '@playwright/test';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type {
  ProjectScans,
  ReviewHistory,
  SecurityFinding,
  SecurityScanDetail,
  SecurityScanSummary,
} from '../src/lib/api/types';
import { expectNoHorizontalOverflow } from './helpers';
import { apiCtx } from './seed';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block', viewport: { width: 1280, height: 800 } });

const RUN_TAG = `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`;
const PROJECT_A_ID = `r23-alpha-${RUN_TAG}`;
const PROJECT_A_NAME = `R23 Alpha ${RUN_TAG}`;
const PROJECT_B_ID = `r23-beta-${RUN_TAG}`;
const PROJECT_B_NAME = `R23 Beta ${RUN_TAG}`;

function emptySettings(): ProjectScans['settings'] {
  return {
    checks: ['vulnerability', 'sast'],
    excludes: [],
    include_tests: true,
    excluded_roots: [],
    root_excludes: {},
    parallelism: 2,
    memory_mib: 1024,
    timeout_secs: 60,
  };
}

function makeSummary(
  id: string,
  _projectId: string,
  createdAt: string,
  roots: string[],
  findings: SecurityFinding[],
): SecurityScanSummary {
  return {
    id,
    status: 'completed',
    trigger: 'manual',
    created_at: createdAt,
    started_at: createdAt,
    finished_at: createdAt,
    count: findings.length,
    truncated: false,
    engine: null,
    metrics: null,
    error: null,
    skipped: [],
    scanned_roots: roots,
    engines: [
      { name: 'opengrep', mode: 'full', metrics: { wall_ms: 140, peak_cpu_percent: 12, peak_rss_bytes: 64 * 1024 * 1024 }, version: { version: '1.0.0', updated_at: createdAt, checked_at: createdAt } },
      { name: 'trivy', mode: 'full', metrics: { wall_ms: 190, peak_cpu_percent: 14, peak_rss_bytes: 96 * 1024 * 1024 }, version: { version: '0.60.0', updated_at: createdAt, checked_at: createdAt } },
    ],
  };
}

function makeDetail(
  summary: SecurityScanSummary,
  findings: SecurityFinding[],
  annotations: Partial<SecurityScanDetail['annotations']> = {},
): SecurityScanDetail {
  return {
    scan: summary,
    findings,
    truncated: false,
    annotations: {
      suppressions: annotations.suppressions ?? {},
      false_positives: annotations.false_positives ?? [],
      in_progress: annotations.in_progress ?? {},
      outcomes: annotations.outcomes ?? {},
      existing: annotations.existing ?? [],
      baseline: annotations.baseline ?? [],
    },
  };
}

async function openProjectSecurity(page: Page, project: { id: string; root: string }, projectName: string): Promise<void> {
  const { ctx, base } = await apiCtx();
  let workspaceId = '';
  try {
    const created = await ctx.post(`${base}/api/v1/workspaces`, {
      data: { name: `Fixture ws ${project.id.slice(-6)}`, root_path: project.root },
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
  const secBtn = page.getByRole('button', { name: 'Security', exact: true });
  await expect(secBtn).toBeVisible({ timeout: 20_000 });
  await secBtn.click();
  await expect(page.getByTestId('ide-security-page')).toBeVisible({ timeout: 20_000 });
}

async function switchIdeProjectToSecurity(page: Page, projectName: string): Promise<void> {
  const switcher = page.getByTestId('ide-target-switcher');
  await expect(switcher).toBeVisible({ timeout: 20_000 });
  if (!((await switcher.textContent()) ?? '').includes(projectName)) {
    await switcher.click();
    await page.getByTestId('ide-named-project-option').filter({ hasText: projectName }).first().click();
  }
  await expect(switcher).toContainText(projectName, { timeout: 20_000 });
  await page.getByRole('button', { name: 'Security', exact: true }).click();
  await expect(page.getByTestId('ide-security-page')).toBeVisible({ timeout: 20_000 });
}

test.describe('R2 & R3 offline review continuity across edits and reopened basis changes', () => {
  test.describe.configure({ mode: 'serial' });

  let baseDir = '';
  let alphaRoot = '';
  let betaRoot = '';
  let isolatedRoot = '';

  test.beforeAll(async () => {
    baseDir = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-r23-')));
    alphaRoot = join(baseDir, 'alpha-service');
    betaRoot = join(baseDir, 'beta-service');
    isolatedRoot = join(baseDir, 'isolated-service');
    for (const dir of [alphaRoot, betaRoot, isolatedRoot]) {
      mkdirSync(join(dir, 'src'), { recursive: true });
      writeFileSync(join(dir, 'src', 'auth.go'), 'package auth\n\nfunc Helper() {}\n// line shift\nfunc Auth() {}\n');
      writeFileSync(join(dir, 'go.mod'), 'module example.invalid/svc\n\ngo 1.23\n');
    }

    const { ctx, base } = await apiCtx();
    for (const proj of [
      { id: PROJECT_A_ID, name: PROJECT_A_NAME, primary_root: alphaRoot, folders: [alphaRoot, betaRoot] },
      { id: PROJECT_B_ID, name: PROJECT_B_NAME, primary_root: isolatedRoot, folders: [isolatedRoot] },
    ]) {
      const resp = await ctx.post(`${base}/api/v1/ide/projects`, {
        data: { ...proj, pinned: true },
      });
      expect(resp.ok(), `POST /api/v1/ide/projects (${proj.id}) failed: ${resp.status()}`).toBe(true);
    }
    await ctx.dispose();
  });

  test.afterAll(async () => {
    try {
      const { ctx, base } = await apiCtx();
      for (const id of [PROJECT_A_ID, PROJECT_B_ID]) {
        await ctx.delete(`${base}/api/v1/ide/projects/${encodeURIComponent(id)}`);
      }
      await ctx.dispose();
    } catch { /* best-effort */ }
    if (baseDir) rmSync(baseDir, { recursive: true, force: true });
  });

  test('R3: saved report actions become available in the open menu when detail arrives', async ({ page }) => {
    await taskTheme(page);
    const roots = [alphaRoot, betaRoot];
    const summary = makeSummary('r3-pending-detail', PROJECT_A_ID, '2026-12-12T10:00:00Z', roots, []);
    const overview: ProjectScans = {
      settings: emptySettings(), roots, scans: [summary], latest_detail: null, baseline: summary.id,
      schedule: null, engine: null, opengrep: null, nuclei: null,
    };
    let release!: () => void;
    const held = new Promise<void>((resolve) => { release = resolve; });
    let waiting = false;
    const base = `/api/v1/ide/projects/${PROJECT_A_ID}/security`;
    await page.route(`**${base}**`, async (route) => {
      const path = new URL(route.request().url()).pathname;
      if (route.request().method() !== 'GET') return route.abort();
      if (path === base) return route.fulfill({ json: overview });
      if (path === base + '/dast') return route.fulfill({ json: { candidates: [], confirmed: null, scheduled_active: null } });
      if (path !== `${base}/scans/${summary.id}`) return route.abort();
      waiting = true;
      await held;
      await route.fulfill({ json: makeDetail(summary, []) });
    });
    const menu = page.getByRole('menu', { name: 'Context menu' });
    const actions = ['Review continuity…', 'Export report (Markdown)', 'Export report (JSON)',
      'Export review counts (JSON)', 'Export SARIF', 'Compare with SARIF…']
      .map((name) => menu.getByRole('menuitem', { name, exact: true }));
    try {
      await openProjectSecurity(page, { id: PROJECT_A_ID, root: alphaRoot }, PROJECT_A_NAME);
      await expect.poll(() => waiting).toBe(true);
      await page.getByRole('button', { name: 'More actions', exact: true }).first().click();
      for (const item of actions) await expect(item).toBeDisabled();
      await expect(menu.getByRole('menuitem', { name: 'Set baseline', exact: true })).toBeDisabled();
      await taskEvidence(page, 'r3-menu-waiting');
    } finally {
      release();
    }
    await expect(page.getByRole('combobox', { name: 'Report', exact: true })).toHaveValue(summary.id);
    for (const item of actions) await expect(item).toBeEnabled();
    await expect(menu.getByRole('menuitem', { name: 'Clear baseline', exact: true })).toBeEnabled();
    await taskEvidence(page, 'r3-menu-ready');
    await actions[0].click();
    await expect(page.getByRole('dialog', { name: 'Review continuity' })).toBeVisible();
  });

  test('R2: carried suppression and PR link survive line shift, unrelated edit, root reorder, and reload with zero diagnostics and project isolation', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    const writes: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('request', (req) => {
      if (req.url().includes('/security/') && req.method() !== 'GET') writes.push(`${req.method()} ${req.url()}`);
    });

    const baseFindingsA: SecurityFinding[] = [
      {
        fingerprint: 'r2-sast-old',
        engine: 'opengrep',
        check: 'sast',
        severity: 'high',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'src/auth.go',
        line: 4,
        end_line: 4,
        rule: 'GO-SQLI-1',
        title: 'SQL query construction',
        description: 'Synthetic SAST finding.',
        fix: '',
      },
      {
        fingerprint: 'r2-sca-old',
        engine: 'trivy',
        check: 'vulnerability',
        severity: 'high',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'go.mod',
        line: 3,
        rule: 'CVE-2099-1001',
        title: 'lib-core advisory',
        description: 'Synthetic dependency finding.',
        fix: 'Upgrade lib-core to 1.2.5.',
        package_name: 'lib-core',
        installed_version: '1.2.0',
        fixed_version: '1.2.5',
      },
    ];

    // After inserting lines above, editing an unrelated function, and reordering roots [betaRoot, alphaRoot]
    const shiftedFindingsA: SecurityFinding[] = [
      { ...baseFindingsA[0], fingerprint: 'r2-sast-shifted', line: 14, end_line: 14 },
      { ...baseFindingsA[1], fingerprint: 'r2-sca-reordered' },
    ];

    const sumBaseA = makeSummary('scan-r2-base', PROJECT_A_ID, '2026-12-13T09:00:00Z', [alphaRoot, betaRoot], baseFindingsA);
    const sumShiftedA = makeSummary('scan-r2-shifted', PROJECT_A_ID, '2026-12-14T09:00:00Z', [betaRoot, alphaRoot], shiftedFindingsA);
    const detailBaseA = makeDetail(sumBaseA, baseFindingsA, {
      suppressions: { 'r2-sast-old': 'Handled in gateway middleware' },
      in_progress: { 'r2-sca-old': { repo_id: 'alpha-service', number: 84 } },
    });
    const detailShiftedA = makeDetail(sumShiftedA, shiftedFindingsA, {
      suppressions: { 'r2-sast-shifted': 'Handled in gateway middleware' },
      in_progress: { 'r2-sca-reordered': { repo_id: 'alpha-service', number: 84 } },
      existing: ['r2-sast-shifted', 'r2-sca-reordered'],
    });

    // Separate project B with identical relative file src/auth.go & rule — must remain OPEN
    const findingsB: SecurityFinding[] = [
      {
        fingerprint: 'r2-proj-b-sast',
        engine: 'opengrep',
        check: 'sast',
        severity: 'high',
        relevance: 'applicable',
        root: isolatedRoot,
        path: 'src/auth.go',
        line: 14,
        end_line: 14,
        rule: 'GO-SQLI-1',
        title: 'SQL query construction',
        description: 'Synthetic SAST finding in independent project.',
        fix: '',
      },
    ];
    const sumB = makeSummary('scan-r2-proj-b', PROJECT_B_ID, '2026-12-14T09:05:00Z', [isolatedRoot], findingsB);
    const detailB = makeDetail(sumB, findingsB);

    const historyShifted: ReviewHistory = {
      outcome: null,
      latest_event: 12,
      current: { state: 'not_relevant', reason: 'Handled in gateway middleware', false_positive: false },
      events: [
        {
          id: 12,
          created_at: '2026-12-13T09:15:00Z',
          actor_id: 'reviewer-1',
          scan_id: 'scan-r2-base',
          scope: 'occurrence',
          previous: null,
          decision: { state: 'not_relevant', reason: 'Handled in gateway middleware', false_positive: false },
          expires_at: null,
          expired: false,
          outcome: null,
          previous_outcome: null,
        },
      ],
      next_before: null,
    };

    await page.route(`**/api/v1/ide/projects/${encodeURIComponent(PROJECT_A_ID)}/security**`, async (route) => {
      const url = route.request().url();
      if (url.includes('/dast')) {
        await route.fulfill({ json: { candidates: [], confirmed: null, scheduled_active: null } });
        return;
      }
      if (url.includes('/review-history')) {
        await route.fulfill({ json: historyShifted });
        return;
      }
      if (url.includes('/scans/scan-r2-base')) {
        await route.fulfill({ json: detailBaseA });
        return;
      }
      if (url.includes('/scans/scan-r2-shifted')) {
        await route.fulfill({ json: detailShiftedA });
        return;
      }
      const overview: ProjectScans = {
        settings: emptySettings(),
        schedule: null,
        engine: null,
        opengrep: null,
        nuclei: null,
        roots: [betaRoot, alphaRoot],
        scans: [sumShiftedA, sumBaseA],
        baseline: null,
        latest_detail: detailShiftedA,
      };
      await route.fulfill({ json: overview });
    });

    await page.route(`**/api/v1/ide/projects/${encodeURIComponent(PROJECT_B_ID)}/security**`, async (route) => {
      const url = route.request().url();
      if (url.includes('/dast')) {
        await route.fulfill({ json: { candidates: [], confirmed: null, scheduled_active: null } });
        return;
      }
      if (url.includes('/scans/scan-r2-proj-b')) {
        await route.fulfill({ json: detailB });
        return;
      }
      const overview: ProjectScans = {
        settings: emptySettings(),
        schedule: null,
        engine: null,
        opengrep: null,
        nuclei: null,
        roots: [isolatedRoot],
        scans: [sumB],
        baseline: null,
        latest_detail: detailB,
      };
      await route.fulfill({ json: overview });
    });

    await openProjectSecurity(page, { id: PROJECT_A_ID, root: alphaRoot }, PROJECT_A_NAME);
    const panel = page.getByTestId('ide-security-page');

    // Default open queue has 0 open items — carried suppression & PR link stay reviewed
    await expect(panel).toContainText('No open findings among loaded results');
    await expect(panel).toContainText('1 in progress');
    await expect(panel).toContainText('1 not relevant');

    // Reveal reviewed items and inspect occurrence-scoped history referencing the earlier report
    await panel.getByRole('button', { name: 'Include reviewed findings' }).click();
    await expect(panel.getByTestId('security-finding-group')).toHaveCount(2);
    const sastGroup = panel.getByTestId('security-finding-group').filter({ hasText: 'SQL query construction' });
    await sastGroup.locator('.sec-row-toggle').click();
    await expect(sastGroup).toContainText('Handled in gateway middleware');
    await sastGroup.getByRole('button', { name: 'Review history', exact: true }).click();
    const histDialog = page.getByRole('dialog', { name: 'Review history' });
    await expect(histDialog).toContainText('Matching occurrence');
    await expect(histDialog).toContainText('Report scan-r2-base');
    await histDialog.getByRole('button', { name: 'Close' }).click();

    // Open Review continuity modal via ⋯ menu to inspect carried line-shift proof
    await page.getByRole('button', { name: 'More actions', exact: true }).first().click();
    await page.getByText('Review continuity…', { exact: true }).click();
    const contDialog = page.getByRole('dialog', { name: 'Review continuity' });
    await expect(contDialog).toBeVisible();
    await expect(contDialog).toContainText('2 carried');
    await expect(contDialog).toContainText('0 reopened');
    await expect(contDialog).toContainText('0 ambiguous');
    await expect(contDialog).toContainText('Carried across line shift (src/auth.go:4 → src/auth.go:14)');
    await expect(contDialog).toContainText('In progress · PR #84');
    await taskEvidence(page, 'r2-carried-continuity', true);
    await contDialog.getByRole('button', { name: 'Close' }).click();

    // Return to IDE and verify zero security editor diagnostics created for carried occurrences
    await page.getByRole('button', { name: 'Back to IDE' }).click();
    await expect(page.getByTestId('ide-project-tree')).toBeVisible({ timeout: 20_000 });
    const problemsTab = page.getByRole('tab', { name: /Problems/i }).first();
    if (await problemsTab.isVisible().catch(() => false)) {
      await problemsTab.click();
      await expect(page.getByText('SQL query construction')).toHaveCount(0);
    }

    // Switch to independent Project B via IDE switcher (no extra reload) — remains OPEN
    await switchIdeProjectToSecurity(page, PROJECT_B_NAME);
    const panelB = page.getByTestId('ide-security-page');
    await expect(panelB.getByTestId('security-finding-group')).toHaveCount(1);
    await expect(panelB.getByTestId('occurrence-status')).toContainText('New');
    await expect(panelB).not.toContainText('Handled in gateway middleware');

    await expectNoHorizontalOverflow(page);
    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  });

  test('R3: changed evidence, installed version, dependency scope, and altered span reopen once with prior decision while repeated identical blocks stay ambiguous', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    const writes: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('request', (req) => {
      if (req.url().includes('/security/') && req.method() !== 'GET') writes.push(`${req.method()} ${req.url()}`);
    });

    const priorFindings: SecurityFinding[] = [
      {
        fingerprint: 'r3-ev-old',
        engine: 'opengrep',
        check: 'sast',
        severity: 'high',
        relevance: 'applicable',
        reachability: { state: 'no_call_found', steps: [], truncated: false },
        root: alphaRoot,
        path: 'src/ev.go',
        line: 12,
        end_line: 12,
        rule: 'R3-EV',
        title: 'Evidence change item',
        description: 'Synthetic finding whose evidence changed.',
        fix: '',
      },
      {
        fingerprint: 'r3-ver-old',
        engine: 'trivy',
        check: 'vulnerability',
        severity: 'high',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'go.mod',
        line: 8,
        rule: 'CVE-2099-2001',
        title: 'Version bump item',
        description: 'Synthetic finding whose installed version changed.',
        fix: 'Upgrade to 1.5.0.',
        package_name: 'pkg-ver',
        installed_version: '1.0.0',
        fixed_version: '1.5.0',
      },
      {
        fingerprint: 'r3-scope-old',
        engine: 'trivy',
        check: 'vulnerability',
        severity: 'medium',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'go.mod',
        line: 9,
        rule: 'CVE-2099-2002',
        title: 'Dependency scope shift item',
        description: 'Synthetic finding whose manifest scope changed.',
        fix: '',
        package_name: 'pkg-scope',
        installed_version: '2.0.0',
      },
      {
        fingerprint: 'r3-span-old',
        engine: 'opengrep',
        check: 'sast',
        severity: 'medium',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'src/span.go',
        line: 20,
        end_line: 22,
        rule: 'R3-SPAN',
        title: 'Altered span item',
        description: 'Synthetic finding whose reported span changed.',
        fix: '',
      },
      {
        fingerprint: 'r3-dup-old-1',
        engine: 'opengrep',
        check: 'sast',
        severity: 'medium',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'src/dup.go',
        line: 5,
        end_line: 5,
        rule: 'R3-DUP',
        title: 'Repeated block pattern',
        description: 'First identical copy.',
        fix: '',
      },
      {
        fingerprint: 'r3-dup-old-2',
        engine: 'opengrep',
        check: 'sast',
        severity: 'medium',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'src/dup.go',
        line: 15,
        end_line: 15,
        rule: 'R3-DUP',
        title: 'Repeated block pattern',
        description: 'Second identical copy.',
        fix: '',
      },
    ];

    const currentFindings: SecurityFinding[] = [
      { ...priorFindings[0], fingerprint: 'r3-ev-new', reachability: { state: 'called', steps: [], truncated: false } },
      { ...priorFindings[1], fingerprint: 'r3-ver-new', installed_version: '1.1.0' },
      { ...priorFindings[2], fingerprint: 'r3-scope-new', root: betaRoot, path: 'services/api/go.mod' },
      { ...priorFindings[3], fingerprint: 'r3-span-new', end_line: 25 },
      { ...priorFindings[4], fingerprint: 'r3-dup-new-1', line: 6, end_line: 6 },
      { ...priorFindings[5], fingerprint: 'r3-dup-new-2', line: 16, end_line: 16 },
    ];

    const sumPrior = makeSummary('scan-r3-prior', PROJECT_A_ID, '2026-12-13T10:00:00Z', [alphaRoot, betaRoot], priorFindings);
    const sumCurrent = makeSummary('scan-r3-current', PROJECT_A_ID, '2026-12-14T10:00:00Z', [alphaRoot, betaRoot], currentFindings);
    const detailPrior = makeDetail(sumPrior, priorFindings, {
      suppressions: {
        'r3-ev-old': 'Unreachable in earlier build',
        'r3-ver-old': 'Accepted on 1.0.0',
        'r3-scope-old': 'Only in internal tool',
        'r3-span-old': 'Reviewed old implementation',
        'r3-dup-old-1': 'Reviewed first copy only',
      },
      false_positives: ['r3-span-old'],
    });
    const detailCurrent = makeDetail(sumCurrent, currentFindings);

    await page.route(`**/api/v1/ide/projects/${encodeURIComponent(PROJECT_A_ID)}/security**`, async (route) => {
      const url = route.request().url();
      if (url.includes('/dast')) {
        await route.fulfill({ json: { candidates: [], confirmed: null, scheduled_active: null } });
        return;
      }
      if (url.includes('/scans/scan-r3-prior')) {
        await route.fulfill({ json: detailPrior });
        return;
      }
      if (url.includes('/scans/scan-r3-current')) {
        await route.fulfill({ json: detailCurrent });
        return;
      }
      const overview: ProjectScans = {
        settings: emptySettings(),
        schedule: null,
        engine: null,
        opengrep: null,
        nuclei: null,
        roots: [alphaRoot, betaRoot],
        scans: [sumCurrent, sumPrior],
        baseline: null,
        latest_detail: detailCurrent,
      };
      await route.fulfill({ json: overview });
    });

    await openProjectSecurity(page, { id: PROJECT_A_ID, root: alphaRoot }, PROJECT_A_NAME);
    const panel = page.getByTestId('ide-security-page');
    await expect(panel.getByTestId('security-finding-group')).toHaveCount(5);

    await page.getByRole('button', { name: 'More actions', exact: true }).first().click();
    await page.getByText('Review continuity…', { exact: true }).click();
    const contDialog = page.getByRole('dialog', { name: 'Review continuity' });
    await expect(contDialog).toBeVisible();

    await expect(contDialog).toContainText('4 reopened');
    await expect(contDialog).toContainText('2 ambiguous');
    await expect(contDialog.getByTestId('continuity-reopened')).toHaveCount(4);
    await expect(contDialog.getByTestId('continuity-ambiguous')).toHaveCount(2);

    // Every reopened item explains the exact changed recorded field alongside its prior decision
    await expect(contDialog).toContainText('Evidence changed (No call in build → Symbol called)');
    await expect(contDialog).toContainText('Unreachable in earlier build');
    await expect(contDialog).toContainText('Installed version changed (1.0.0 → 1.1.0)');
    await expect(contDialog).toContainText('Accepted on 1.0.0');
    await expect(contDialog).toContainText('Dependency scope changed (alpha-service/go.mod → beta-service/services/api/go.mod)');
    await expect(contDialog).toContainText('Only in internal tool');
    await expect(contDialog).toContainText('Reported span changed (src/span.go:20-22 → src/span.go:20-25)');
    await expect(contDialog).toContainText('False positive');
    await expect(contDialog).toContainText('Reviewed old implementation');

    // Ambiguous repeated blocks never expose a carryover button
    await expect(contDialog).toContainText('Identical repeated blocks in this file — ambiguous match; prior decision not reused.');
    await expect(contDialog.getByRole('button', { name: 'Confirm carryover' })).toHaveCount(0);

    await taskEvidence(page, 'r3-reopened-and-ambiguous', true);
    await contDialog.getByRole('button', { name: 'Close' }).click();

    await expectNoHorizontalOverflow(page);
    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  });
});
