import { expect, test, type Page } from '@playwright/test';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type {
  Notice,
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
const PROJECT_A_ID = `r23x-alpha-${RUN_TAG}`;
const PROJECT_A_NAME = `R23X Alpha ${RUN_TAG}`;
const PROJECT_B_ID = `r23x-beta-${RUN_TAG}`;
const PROJECT_B_NAME = `R23X Beta ${RUN_TAG}`;

function makeSettings(): ProjectScans['settings'] {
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
      {
        name: 'opengrep',
        mode: 'full',
        metrics: { wall_ms: 120, peak_cpu_percent: 10, peak_rss_bytes: 48 * 1024 * 1024 },
        version: { version: '1.0.0', updated_at: createdAt, checked_at: createdAt },
      },
      {
        name: 'trivy',
        mode: 'full',
        metrics: { wall_ms: 160, peak_cpu_percent: 12, peak_rss_bytes: 64 * 1024 * 1024 },
        version: { version: '0.60.0', updated_at: createdAt, checked_at: createdAt },
      },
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

async function openProjectIde(page: Page, project: { id: string; root: string }, projectName: string): Promise<void> {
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
}

async function openSecurityFromIde(page: Page): Promise<void> {
  const secBtn = page.getByRole('button', { name: 'Security', exact: true });
  await expect(secBtn).toBeVisible({ timeout: 20_000 });
  await secBtn.click();
  await expect(page.getByTestId('ide-security-page')).toBeVisible({ timeout: 20_000 });
}

test.describe('R2 & R3 independent cross-surface verification (notifications, editor badges, report, follow-up, reloads, project isolation)', () => {
  test.describe.configure({ mode: 'serial' });

  let baseDir = '';
  let alphaRoot = '';
  let betaRoot = '';
  let projectBRoot = '';

  test.beforeAll(async () => {
    baseDir = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-r23x-')));
    alphaRoot = join(baseDir, 'alpha-service');
    betaRoot = join(baseDir, 'beta-service');
    projectBRoot = join(baseDir, 'peer-service');
    for (const dir of [alphaRoot, betaRoot, projectBRoot]) {
      mkdirSync(join(dir, 'src'), { recursive: true });
      writeFileSync(join(dir, 'src', 'auth.go'), 'package auth\n\nfunc Helper() {}\n// inserted lines\nfunc Auth() {}\n');
      writeFileSync(join(dir, 'go.mod'), 'module example.invalid/svc\n\ngo 1.23\n');
    }

    const { ctx, base } = await apiCtx();
    for (const proj of [
      { id: PROJECT_A_ID, name: PROJECT_A_NAME, primary_root: alphaRoot, folders: [alphaRoot, betaRoot] },
      { id: PROJECT_B_ID, name: PROJECT_B_NAME, primary_root: projectBRoot, folders: [projectBRoot] },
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

  test('R2 cross-surface: unchanged carried review emits zero notifications, zero editor badges, zero follow-up tickets across repeated reloads, while a second project stays open', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    const writes: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('request', (req) => {
      if (req.url().includes('/security/') && req.method() !== 'GET') writes.push(`${req.method()} ${req.url()}`);
      if (req.url().includes('/issues') && req.method() === 'POST') writes.push(`${req.method()} ${req.url()}`);
    });

    const baseFindingsA: SecurityFinding[] = [
      {
        fingerprint: 'r2x-sast-base',
        engine: 'opengrep',
        check: 'sast',
        severity: 'high',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'src/auth.go',
        line: 4,
        end_line: 4,
        rule: 'GO-SQLI-1',
        title: 'Unchanged SQL query review item',
        description: 'Synthetic SAST finding carried across line shift.',
        fix: '',
      },
      {
        fingerprint: 'r2x-sca-base',
        engine: 'trivy',
        check: 'vulnerability',
        severity: 'high',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'go.mod',
        line: 3,
        rule: 'CVE-2099-5101',
        title: 'Linked PR dependency item',
        description: 'Synthetic SCA finding with carried PR link.',
        fix: 'Upgrade core-lib to 1.4.2.',
        package_name: 'core-lib',
        installed_version: '1.4.0',
        fixed_version: '1.4.2',
      },
    ];

    // Shifted lines + unrelated function edit + reordered project roots [betaRoot, alphaRoot]
    const shiftedFindingsA: SecurityFinding[] = [
      { ...baseFindingsA[0], fingerprint: 'r2x-sast-shifted', line: 14, end_line: 14 },
      { ...baseFindingsA[1], fingerprint: 'r2x-sca-reordered' },
    ];

    const sumBaseA = makeSummary('scan-r2x-base', '2026-12-13T08:00:00Z', [alphaRoot, betaRoot], baseFindingsA);
    const sumShiftedA = makeSummary('scan-r2x-shifted', '2026-12-14T08:00:00Z', [betaRoot, alphaRoot], shiftedFindingsA);
    const detailBaseA = makeDetail(sumBaseA, baseFindingsA, {
      suppressions: { 'r2x-sast-base': 'Accepted at API gateway' },
      in_progress: { 'r2x-sca-base': { repo_id: 'alpha-service', number: 112 } },
    });
    const detailShiftedA = makeDetail(sumShiftedA, shiftedFindingsA, {
      suppressions: { 'r2x-sast-shifted': 'Accepted at API gateway' },
      in_progress: { 'r2x-sca-reordered': { repo_id: 'alpha-service', number: 112 } },
      existing: ['r2x-sast-shifted', 'r2x-sca-reordered'],
    });

    const findingsB: SecurityFinding[] = [
      {
        fingerprint: 'r2x-proj-b-open',
        engine: 'opengrep',
        check: 'sast',
        severity: 'high',
        relevance: 'applicable',
        root: projectBRoot,
        path: 'src/auth.go',
        line: 14,
        end_line: 14,
        rule: 'GO-SQLI-1',
        title: 'Unchanged SQL query review item',
        description: 'Independent second project finding must stay open.',
        fix: '',
      },
    ];
    const sumB = makeSummary('scan-r2x-proj-b', '2026-12-14T08:05:00Z', [projectBRoot], findingsB);
    const detailB = makeDetail(sumB, findingsB);

    const historyA: ReviewHistory = {
      outcome: null,
      latest_event: 9,
      current: { state: 'not_relevant', reason: 'Accepted at API gateway', false_positive: false },
      events: [
        {
          id: 9,
          created_at: '2026-12-13T08:30:00Z',
          actor_id: 'reviewer-ops',
          scan_id: 'scan-r2x-base',
          scope: 'occurrence',
          previous: null,
          decision: { state: 'not_relevant', reason: 'Accepted at API gateway', false_positive: false },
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
        await route.fulfill({ json: historyA });
        return;
      }
      if (url.includes('/scans/scan-r2x-base')) {
        await route.fulfill({ json: detailBaseA });
        return;
      }
      if (url.includes('/scans/scan-r2x-shifted')) {
        await route.fulfill({ json: detailShiftedA });
        return;
      }
      const overview: ProjectScans = {
        settings: makeSettings(),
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
      if (url.includes('/scans/scan-r2x-proj-b')) {
        await route.fulfill({ json: detailB });
        return;
      }
      const overview: ProjectScans = {
        settings: makeSettings(),
        schedule: null,
        engine: null,
        opengrep: null,
        nuclei: null,
        roots: [projectBRoot],
        scans: [sumB],
        baseline: null,
        latest_detail: detailB,
      };
      await route.fulfill({ json: overview });
    });

    const sentinelId = `sentinel-unrelated-${RUN_TAG}`;
    const sentinelTitle = `Unrelated fixture sentinel ${RUN_TAG}`;
    const reportTokens = [
      PROJECT_A_ID,
      PROJECT_A_NAME,
      'scan-r2x-base',
      'scan-r2x-shifted',
      'r2x-sast-base',
      'r2x-sast-shifted',
      'r2x-sca-base',
      'r2x-sca-reordered',
      'GO-SQLI-1',
      'CVE-2099-5101',
      'Unchanged SQL query review item',
      'Linked PR dependency item',
      'Accepted at API gateway',
    ];
    const isReportRelated = (n: Notice): boolean => {
      const blob = JSON.stringify([n.id, n.source_key, n.title, n.body, n.action]);
      return reportTokens.some((tok) => blob.includes(tok));
    };
    const fetchBackendNotices = async (): Promise<Notice[]> => {
      const { ctx, base } = await apiCtx();
      try {
        const resp = await ctx.get(`${base}/api/v1/notifications`);
        expect(resp.ok(), `GET /api/v1/notifications failed: ${resp.status()}`).toBe(true);
        return (await resp.json()) as Notice[];
      } finally {
        await ctx.dispose();
      }
    };
    const baselineNotices = await fetchBackendNotices();
    const baselineIds = new Set(baselineNotices.map((n) => n.id));
    expect(baselineNotices.filter(isReportRelated), 'pre-existing notices tied to this report').toEqual([]);

    // Pass through the real daemon feed and append one unrelated sentinel so the bell badge
    // and inbox rendering are actively verified even when shared fixtures add unrelated items.
    await page.route('**/api/v1/notifications', async (route) => {
      if (route.request().method() !== 'GET') {
        await route.continue();
        return;
      }
      const upstream = await route.fetch();
      const body = (await upstream.json()) as Notice[];
      const sentinel: Notice = {
        id: sentinelId,
        created_at: '2026-12-13T07:00:00Z',
        read: false,
        kind: 'system',
        severity: 'info',
        title: sentinelTitle,
        body: 'Baseline unrelated notice from another fixture.',
        source_key: `sentinel:${RUN_TAG}`,
        action: null,
      };
      await route.fulfill({
        status: upstream.status(),
        contentType: 'application/json',
        body: JSON.stringify([sentinel, ...body]),
      });
    });

    await openProjectIde(page, { id: PROJECT_A_ID, root: alphaRoot }, PROJECT_A_NAME);

    // Verify helper across initial open, full reload, and repeated reopen
    const verifyProjectASurfaces = async (captureName?: string) => {
      await openSecurityFromIde(page);
      const panel = page.getByTestId('ide-security-page');

      // 1. Report surface: zero open items, 1 in progress + 1 not relevant
      await expect(panel).toContainText('No open findings among loaded results');
      await expect(panel).toContainText('1 in progress');
      await expect(panel).toContainText('1 not relevant');

      // 2. Notification feed & bell inbox: unrelated sentinel renders, while exact backend ID
      // comparison proves zero notifications tied to this unchanged carried report appeared.
      const bell = page.locator('button.bell-btn').first();
      await expect(bell).toBeVisible();
      await expect(bell.locator('.count-bubble')).toBeVisible({ timeout: 10_000 });
      const afterNotices = await fetchBackendNotices();
      const relatedNotices = afterNotices.filter(isReportRelated);
      expect(relatedNotices, 'notifications tied to unchanged carried report').toEqual([]);
      const addedSecurityNotices = afterNotices.filter(
        (n) => !baselineIds.has(n.id) && (isReportRelated(n) || (n.source_key ?? '').startsWith('security:')),
      );
      expect(addedSecurityNotices, 'new security notifications added during cycle').toEqual([]);

      await bell.click();
      const inbox = page.getByRole('dialog', { name: 'Notifications' });
      await expect(inbox).toBeVisible({ timeout: 10_000 });
      await expect(inbox).toContainText(sentinelTitle);
      for (const tok of [PROJECT_A_NAME, 'scan-r2x-', 'Unchanged SQL query', 'Linked PR dependency', 'Accepted at API gateway', 'GO-SQLI-1', 'CVE-2099-5101']) {
        await expect(inbox).not.toContainText(tok);
      }
      await page.keyboard.press('Escape');
      await expect(inbox).toBeHidden({ timeout: 10_000 });

      // 3. Follow-up actions: reviewed items expose NO Follow up… action (no duplicate ticket/PR)
      await panel.getByRole('button', { name: 'Include reviewed findings' }).click();
      await expect(panel.getByTestId('security-finding-group')).toHaveCount(2);
      const sastRow = panel.getByTestId('security-finding-group').filter({ hasText: 'Unchanged SQL query review item' });
      await sastRow.locator('.sec-row-toggle').click();
      await expect(sastRow).toContainText('Accepted at API gateway');
      await expect(sastRow.getByRole('button', { name: 'Follow up…' })).toHaveCount(0);
      const scaRow = panel.getByTestId('security-finding-group').filter({ hasText: 'Linked PR dependency item' });
      await scaRow.locator('.sec-row-toggle').click();
      await expect(scaRow).toContainText('In progress · PR #112');
      await expect(scaRow.getByRole('button', { name: 'Follow up…' })).toHaveCount(0);

      if (captureName) {
        await taskEvidence(page, captureName, true);
      }

      // Reset reviewed toggle so next revisit checks default open queue cleanly
      await panel.getByRole('button', { name: 'Back to open findings' }).click();
      await expect(panel).toContainText('No open findings among loaded results');

      // 4. Editor badges / Status strip / Problems dock: zero security diagnostics on Project A
      await page.getByRole('button', { name: 'Back to IDE' }).click();
      await expect(page.getByTestId('ide-project-tree')).toBeVisible({ timeout: 20_000 });
      const statusProblems = page.getByTestId('ide-status-problems');
      await expect(statusProblems).toBeVisible({ timeout: 15_000 });
      await expect(statusProblems.locator('.st-err')).toHaveCount(0);
      await expect(statusProblems.locator('.st-warn')).toHaveCount(0);
      const problemsTab = page.getByTestId('ide-tab-problems');
      if (!(await problemsTab.isVisible().catch(() => false))) {
        await statusProblems.click();
      }
      await expect(problemsTab).toBeVisible({ timeout: 10_000 });
      await expect(problemsTab.locator('.dock-badge, .badge, .count')).toHaveCount(0);
      await expect(problemsTab).not.toContainText('1');
      await expect(problemsTab).not.toContainText('2');
    };

    // Cycle 1: initial visit
    await verifyProjectASurfaces('r2x-project-a-carried-surfaces');
    // Cycle 2: full browser reload of unchanged stored report -> still zero notifications, badges, editor diagnostics, or writes
    await page.reload();
    const switcherAfterReload = page.getByTestId('ide-target-switcher');
    await expect(switcherAfterReload).toBeVisible({ timeout: 25_000 });
    await expect(switcherAfterReload).toContainText(PROJECT_A_NAME, { timeout: 20_000 });
    await verifyProjectASurfaces();
    // Cycle 3: second repeated reopen of unchanged report
    await verifyProjectASurfaces();

    // 5. Switch to independent Project B (identical file path & rule) -> MUST remain open with Follow up… and editor diagnostic!
    const switcher = page.getByTestId('ide-target-switcher');
    await switcher.click();
    const optB = page.getByTestId('ide-named-project-option').filter({ hasText: PROJECT_B_NAME }).first();
    await expect(optB).toBeVisible({ timeout: 15_000 });
    await optB.click();
    await expect(switcher).toContainText(PROJECT_B_NAME, { timeout: 20_000 });

    await openSecurityFromIde(page);
    const panelB = page.getByTestId('ide-security-page');
    const groupB = panelB.getByTestId('security-finding-group');
    await expect(groupB).toHaveCount(1);
    await expect(groupB.getByTestId('occurrence-status')).toContainText('New');
    await expect(groupB.getByRole('button', { name: 'Follow up…' })).toBeVisible();
    await expect(panelB).not.toContainText('Accepted at API gateway');

    await taskEvidence(page, 'r2x-project-b-isolated-open', true);

    // Return to IDE on Project B -> open finding DOES produce an editor error badge (1) in status strip & Problems tab
    await page.getByRole('button', { name: 'Back to IDE' }).click();
    await expect(page.getByTestId('ide-project-tree')).toBeVisible({ timeout: 20_000 });
    const statusProblemsB = page.getByTestId('ide-status-problems');
    await expect(statusProblemsB).toBeVisible({ timeout: 15_000 });
    await expect(statusProblemsB.locator('.st-err')).toContainText('1', { timeout: 10_000 });
    const problemsTabB = page.getByTestId('ide-tab-problems');
    if (!(await problemsTabB.isVisible().catch(() => false))) {
      await statusProblemsB.click();
    }
    await expect(problemsTabB).toBeVisible({ timeout: 10_000 });
    await expect(problemsTabB).toContainText('1', { timeout: 10_000 });

    await expectNoHorizontalOverflow(page);
    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  });

  test('R3 cross-surface: changed basis returns once with reason & Follow up… available, while reviewing one duplicate-looking occurrence never suppresses its sibling', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    const commands: Array<Record<string, unknown>> = [];
    page.on('pageerror', (e) => errors.push(e.message));

    const priorFindings: SecurityFinding[] = [
      {
        fingerprint: 'r3x-ev-old',
        engine: 'opengrep',
        check: 'sast',
        severity: 'high',
        relevance: 'applicable',
        reachability: { state: 'no_call_found', steps: [], truncated: false },
        root: alphaRoot,
        path: 'src/ev.go',
        line: 10,
        end_line: 10,
        rule: 'R3X-EV',
        title: 'Changed evidence record',
        description: 'Synthetic finding whose reachability changed.',
        fix: '',
      },
      {
        fingerprint: 'r3x-ver-old',
        engine: 'trivy',
        check: 'vulnerability',
        severity: 'high',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'go.mod',
        line: 3,
        rule: 'CVE-2099-5201',
        title: 'Changed installed version record',
        description: 'Synthetic finding whose installed version changed.',
        fix: 'Upgrade to 2.0.0.',
        package_name: 'pkg-x',
        installed_version: '1.0.0',
        fixed_version: '2.0.0',
      },
      {
        fingerprint: 'r3x-scope-old',
        engine: 'trivy',
        check: 'vulnerability',
        severity: 'medium',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'go.mod',
        line: 4,
        rule: 'CVE-2099-5202',
        title: 'Changed dependency scope record',
        description: 'Synthetic finding whose manifest scope changed.',
        fix: '',
        package_name: 'pkg-scope-x',
        installed_version: '3.0.0',
      },
      {
        fingerprint: 'r3x-span-old',
        engine: 'opengrep',
        check: 'sast',
        severity: 'medium',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'src/span.go',
        line: 20,
        end_line: 22,
        rule: 'R3X-SPAN',
        title: 'Altered reported span record',
        description: 'Synthetic finding whose span grew.',
        fix: '',
      },
      {
        fingerprint: 'r3x-dup-old-1',
        engine: 'opengrep',
        check: 'sast',
        severity: 'medium',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'src/dup.go',
        line: 5,
        end_line: 5,
        rule: 'R3X-DUP',
        title: 'Duplicate-looking block pattern',
        description: 'Identical repeated block.',
        fix: '',
      },
      {
        fingerprint: 'r3x-dup-old-2',
        engine: 'opengrep',
        check: 'sast',
        severity: 'medium',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'src/dup.go',
        line: 15,
        end_line: 15,
        rule: 'R3X-DUP',
        title: 'Duplicate-looking block pattern',
        description: 'Identical repeated block.',
        fix: '',
      },
    ];

    const currentFindings: SecurityFinding[] = [
      { ...priorFindings[0], fingerprint: 'r3x-ev-new', reachability: { state: 'called', steps: [], truncated: false } },
      { ...priorFindings[1], fingerprint: 'r3x-ver-new', installed_version: '1.2.0' },
      { ...priorFindings[2], fingerprint: 'r3x-scope-new', root: betaRoot, path: 'services/api/go.mod' },
      { ...priorFindings[3], fingerprint: 'r3x-span-new', end_line: 26 },
      { ...priorFindings[4], fingerprint: 'r3x-dup-new-1', line: 6, end_line: 6 },
      { ...priorFindings[5], fingerprint: 'r3x-dup-new-2', line: 16, end_line: 16 },
    ];

    const sumPrior = makeSummary('scan-r3x-prior', '2026-12-13T10:00:00Z', [alphaRoot, betaRoot], priorFindings);
    const sumCurrent = makeSummary('scan-r3x-current', '2026-12-14T10:00:00Z', [alphaRoot, betaRoot], currentFindings);
    const detailPrior = makeDetail(sumPrior, priorFindings, {
      suppressions: {
        'r3x-ev-old': 'No call found in prior build',
        'r3x-ver-old': 'Accepted on 1.0.0',
        'r3x-scope-old': 'Scoped to alpha-service',
        'r3x-span-old': 'False positive in earlier span',
        'r3x-dup-old-1': 'Reviewed first duplicate copy only',
      },
      false_positives: ['r3x-span-old'],
    });
    const curSuppressions: Record<string, string> = {};

    await page.route(`**/api/v1/ide/projects/${encodeURIComponent(PROJECT_A_ID)}/security**`, async (route) => {
      const req = route.request();
      const url = req.url();
      if (url.includes('/dast')) {
        await route.fulfill({ json: { candidates: [], confirmed: null, scheduled_active: null } });
        return;
      }
      if (url.includes('/manage') && req.method() === 'POST') {
        const body = req.postDataJSON() as Record<string, unknown>;
        commands.push(body);
        if (body.action === 'review_finding' && body.fingerprint === 'r3x-dup-new-1') {
          const dec = body.decision as { reason?: string };
          curSuppressions['r3x-dup-new-1'] = dec.reason ?? 'Reviewed copy 1';
        }
        await route.fulfill({ json: { ok: true } });
        return;
      }
      if (url.includes('/scans/scan-r3x-prior')) {
        await route.fulfill({ json: detailPrior });
        return;
      }
      const detailCurrent = makeDetail(sumCurrent, currentFindings, {
        suppressions: { ...curSuppressions },
      });
      if (url.includes('/scans/scan-r3x-current')) {
        await route.fulfill({ json: detailCurrent });
        return;
      }
      const overview: ProjectScans = {
        settings: makeSettings(),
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

    await openProjectIde(page, { id: PROJECT_A_ID, root: alphaRoot }, PROJECT_A_NAME);
    await openSecurityFromIde(page);
    const panel = page.getByTestId('ide-security-page');

    // Every changed item returned once in the report + Follow up… is available on reopened items
    const evGroup = panel.getByTestId('security-finding-group').filter({ hasText: 'Changed evidence record' });
    await expect(evGroup).toHaveCount(1);
    await evGroup.locator('.sec-row-toggle').click();
    await expect(evGroup.getByRole('button', { name: 'Follow up…' })).toBeVisible();

    // Open Review continuity: 4 reopened with exact field reasons + prior decisions, 2 ambiguous with zero confirm buttons
    await page.getByRole('button', { name: 'More actions', exact: true }).first().click();
    await page.getByText('Review continuity…', { exact: true }).click();
    const contDialog = page.getByRole('dialog', { name: 'Review continuity' });
    await expect(contDialog).toBeVisible();
    await expect(contDialog.getByTestId('continuity-reopened')).toHaveCount(4);
    await expect(contDialog.getByTestId('continuity-ambiguous')).toHaveCount(2);
    await expect(contDialog).toContainText('Evidence changed (No call in build → Symbol called)');
    await expect(contDialog).toContainText('Installed version changed (1.0.0 → 1.2.0)');
    await expect(contDialog).toContainText('Dependency scope changed (alpha-service/go.mod → beta-service/services/api/go.mod)');
    await expect(contDialog).toContainText('Reported span changed (src/span.go:20-22 → src/span.go:20-26)');
    await expect(contDialog).toContainText('Identical repeated blocks in this file — ambiguous match; prior decision not reused.');
    await expect(contDialog.getByRole('button', { name: 'Confirm carryover' })).toHaveCount(0);
    await contDialog.getByRole('button', { name: 'Close' }).click();

    // Review ONE of the two duplicate-looking occurrences (src/dup.go:6) -> sibling (src/dup.go:16) MUST stay open!
    const dupGroup = panel.getByTestId('security-finding-group').filter({ hasText: 'Duplicate-looking block pattern' });
    await expect(dupGroup).toHaveCount(1);
    await dupGroup.locator('.sec-row-toggle').click();
    const firstCopy = dupGroup.locator('.sec-occ').filter({ hasText: 'src/dup.go:6' });
    await firstCopy.getByRole('button', { name: 'Suppress' }).click();
    const suppressDialog = page.getByRole('dialog');
    await suppressDialog.getByRole('textbox').fill('Reviewed line 6 copy only');
    await suppressDialog.getByRole('button', { name: 'Suppress' }).click();

    // Confirm only r3x-dup-new-1 was suppressed; r3x-dup-new-2 remains OPEN in default queue!
    expect(commands).toHaveLength(1);
    expect(commands[0]).toMatchObject({
      action: 'review_finding',
      scan_id: 'scan-r3x-current',
      fingerprint: 'r3x-dup-new-1',
    });
    await expect(panel).toContainText('1 not relevant');
    const remainingDup = panel.getByTestId('security-finding-group').filter({ hasText: 'Duplicate-looking block pattern' });
    await expect(remainingDup).toHaveCount(1);
    await expect(remainingDup).toContainText('src/dup.go:16');
    await expect(remainingDup).not.toContainText('src/dup.go:6');

    await taskEvidence(page, 'r3x-duplicate-sibling-stays-open', true);
    await expectNoHorizontalOverflow(page);
    expect(errors, errors.join('\n')).toEqual([]);
  });
});
