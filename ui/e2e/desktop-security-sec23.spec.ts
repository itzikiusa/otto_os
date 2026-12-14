import { expect, test, type Page } from '@playwright/test';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type {
  ProjectPassiveAudit,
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
const PROJECT_A_ID = `sec23-proj-a-${RUN_TAG}`;
const PROJECT_A_NAME = `SEC23 MultiRoot ${RUN_TAG}`;
const PROJECT_B_ID = `sec23-proj-b-${RUN_TAG}`;
const PROJECT_B_NAME = `SEC23 Peer ${RUN_TAG}`;
const PROJECT_C_ID = `sec23-proj-c-${RUN_TAG}`;
const PROJECT_C_NAME = `SEC23 SavedScope ${RUN_TAG}`;

function makeSettings(excludedRoots: string[]): ProjectScans['settings'] {
  return {
    checks: ['vulnerability', 'sast'],
    excludes: [],
    include_tests: true,
    excluded_roots: excludedRoots,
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
  count: number,
  opts: {
    status?: SecurityScanSummary['status'];
    error?: string | null;
    skipped?: SecurityScanSummary['skipped'];
  } = {},
): SecurityScanSummary {
  return {
    id,
    status: opts.status ?? 'completed',
    trigger: 'manual',
    created_at: createdAt,
    started_at: createdAt,
    finished_at: createdAt,
    count,
    truncated: false,
    engine: null,
    metrics: null,
    error: opts.error ?? null,
    skipped: opts.skipped ?? [],
    scanned_roots: roots,
    engines: [
      {
        name: 'trivy',
        mode: 'full',
        metrics: { wall_ms: 150, peak_cpu_percent: 12, peak_rss_bytes: 64 * 1024 * 1024 },
        version: { version: '0.60.0', updated_at: createdAt, checked_at: createdAt },
      },
    ],
  };
}

function makeDetail(summary: SecurityScanSummary, findings: SecurityFinding[]): SecurityScanDetail {
  return {
    scan: summary,
    findings,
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

test.describe('SEC2 & SEC3 offline scope reconciliation, duplicate folder names, empty selection, and incomplete roots', () => {
  test.describe.configure({ mode: 'serial' });

  let baseDir = '';
  let paymentsApi = '';
  let billingApi = '';
  let sandboxExcluded = '';
  let sharedLib = '';
  let offlineLegacy = '';
  let teamAApi = '';
  let teamBApi = '';
  let teamCExcluded = '';
  let priorRemoved = '';

  test.beforeAll(async () => {
    baseDir = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-sec23-')));
    paymentsApi = join(baseDir, 'payments', 'api');
    billingApi = join(baseDir, 'billing', 'api');
    sandboxExcluded = join(baseDir, 'sandbox', 'scratch');
    sharedLib = join(baseDir, 'shared', 'lib');
    offlineLegacy = join(baseDir, 'offline', 'legacy');
    teamAApi = join(baseDir, 'team-a', 'api');
    teamBApi = join(baseDir, 'team-b', 'api');
    teamCExcluded = join(baseDir, 'team-c', 'excluded-pkg');
    priorRemoved = join(baseDir, 'archive', 'retired-svc');

    for (const dir of [paymentsApi, billingApi, sandboxExcluded, sharedLib, teamAApi, teamBApi, teamCExcluded]) {
      mkdirSync(dir, { recursive: true });
      writeFileSync(join(dir, 'go.mod'), 'module example.invalid/svc\n\ngo 1.23\n');
    }

    const { ctx, base } = await apiCtx();
    const respA = await ctx.post(`${base}/api/v1/ide/projects`, {
      data: {
        id: PROJECT_A_ID,
        name: PROJECT_A_NAME,
        primary_root: paymentsApi,
        folders: [paymentsApi, billingApi, sandboxExcluded],
        pinned: true,
      },
    });
    expect(respA.ok(), `POST project A failed: ${respA.status()}`).toBe(true);

    const respB = await ctx.post(`${base}/api/v1/ide/projects`, {
      data: {
        id: PROJECT_B_ID,
        name: PROJECT_B_NAME,
        primary_root: sharedLib,
        folders: [sharedLib, billingApi],
        pinned: true,
      },
    });
    expect(respB.ok(), `POST project B failed: ${respB.status()}`).toBe(true);

    const respC = await ctx.post(`${base}/api/v1/ide/projects`, {
      data: {
        id: PROJECT_C_ID,
        name: PROJECT_C_NAME,
        primary_root: teamAApi,
        folders: [teamAApi, teamBApi, teamCExcluded],
        pinned: true,
      },
    });
    expect(respC.ok(), `POST project C failed: ${respC.status()}`).toBe(true);
    await ctx.dispose();
  });

  test.afterAll(async () => {
    try {
      const { ctx, base } = await apiCtx();
      for (const id of [PROJECT_A_ID, PROJECT_B_ID, PROJECT_C_ID]) {
        await ctx.delete(`${base}/api/v1/ide/projects/${encodeURIComponent(id)}`);
      }
      await ctx.dispose();
    } catch { /* best-effort */ }
    if (baseDir) rmSync(baseDir, { recursive: true, force: true });
  });

  test('SEC2: duplicate folder names disambiguate, canonical roots deduplicate, empty selection starts nothing, and offline root remains incomplete', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    const writes: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('request', (req) => {
      if (req.url().includes('/security/') && req.method() !== 'GET') writes.push(`${req.method()} ${req.url()}`);
    });

    const findings: SecurityFinding[] = [
      {
        fingerprint: 'sec2-pay-1',
        engine: 'trivy',
        check: 'vulnerability',
        severity: 'high',
        relevance: 'applicable',
        root: paymentsApi,
        path: 'go.mod',
        line: 3,
        rule: 'CVE-2099-3001',
        title: 'Payments API dependency finding',
        description: 'Synthetic finding in payments/api.',
        fix: 'Upgrade to 2.0.0.',
        package_name: 'pay-core',
        installed_version: '1.0.0',
        fixed_version: '2.0.0',
      },
      {
        fingerprint: 'sec2-bill-1',
        engine: 'trivy',
        check: 'vulnerability',
        severity: 'medium',
        relevance: 'applicable',
        root: billingApi,
        path: 'go.mod',
        line: 3,
        rule: 'CVE-2099-3002',
        title: 'Billing API dependency finding',
        description: 'Synthetic finding in billing/api.',
        fix: 'Upgrade to 3.0.0.',
        package_name: 'bill-core',
        installed_version: '2.0.0',
        fixed_version: '3.0.0',
      },
    ];

    // Intentionally include a duplicate trailing-slash canonical root + an offline root not in current project folders
    const sum = makeSummary(
      'scan-sec2-reconcile',
      '2026-12-14T08:30:00Z',
      [paymentsApi, `${paymentsApi}/`, billingApi, offlineLegacy],
      findings.length,
      {
        skipped: [
          { engine: 'trivy', failed: false, reason: 'Offline root unreachable: legacy' },
        ],
      },
    );
    const detail = makeDetail(sum, findings);

    await page.route(`**/api/v1/ide/projects/${encodeURIComponent(PROJECT_A_ID)}/security**`, async (route) => {
      const url = route.request().url();
      if (url.includes('/dast')) {
        await route.fulfill({ json: { candidates: [], confirmed: null, scheduled_active: null } });
        return;
      }
      if (url.includes('/scans/scan-sec2-reconcile')) {
        await route.fulfill({ json: detail });
        return;
      }
      const overview: ProjectScans = {
        settings: makeSettings([sandboxExcluded]),
        schedule: null,
        engine: null,
        opengrep: null,
        nuclei: null,
        roots: [paymentsApi, billingApi, sandboxExcluded],
        scans: [sum],
        baseline: null,
        latest_detail: detail,
      };
      await route.fulfill({ json: overview });
    });

    await openProjectSecurity(page, { id: PROJECT_A_ID, root: paymentsApi }, PROJECT_A_NAME);
    const panel = page.getByTestId('ide-security-page');

    // Canonical deduplication: 3 unique roots (payments/api, billing/api, legacy), 1 unavailable
    await expect(panel).toContainText('Report covers 3 repos · 1 unavailable');
    await expect(panel).toContainText('Repository scope changed');
    await expect(panel).toContainText('Trivy skipped: Offline root unreachable: legacy');

    // Expand repo chips: duplicate basenames are disambiguated and offline root is disabled/unavailable
    await panel.locator('.sec-scope-summary').click();
    await expect(panel.getByRole('button', { name: 'payments/api (1)' })).toBeVisible();
    await expect(panel.getByRole('button', { name: 'billing/api (1)' })).toBeVisible();
    const offlineChip = panel.getByRole('button', { name: 'legacy (unavailable)' });
    await expect(offlineChip).toBeVisible();
    await expect(offlineChip).toBeDisabled();

    // Open Scan options -> scope preview distinguishes duplicate folder names & excluded root
    await panel.getByText('Scan options').click();
    const scopeSelect = panel.getByLabel('Scan scope');
    await expect(scopeSelect).toContainText('Entire project (2 active repos · 1 excluded)');
    await expect(scopeSelect).toContainText('Only payments/api');
    await expect(scopeSelect).toContainText('Only billing/api');
    await expect(scopeSelect).toContainText('Only scratch (excluded)');

    // Custom repos -> empty selection prevents starting anything (Scan now disabled, zero POSTs)
    await scopeSelect.selectOption('__custom__');
    await expect(panel).toContainText('Choose repositories in this project (2 of 3 · 1 excluded)');
    await panel.getByLabel('payments/api').uncheck();
    await panel.getByLabel('billing/api').uncheck();
    await expect(panel).toContainText('Select at least one repository or reset to all.');
    await expect(page.getByRole('button', { name: 'Scan now' })).toBeDisabled();

    await taskEvidence(page, 'sec2-scope-reconcile', true);
    await expectNoHorizontalOverflow(page);
    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  });

  test('SEC3: single-project scope stays bounded to its eligible folders while a sibling project with a failed report remains independently visible', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    const writes: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('request', (req) => {
      if (req.url().includes('/security/') && req.method() !== 'GET') writes.push(`${req.method()} ${req.url()}`);
    });

    const sumA = makeSummary('scan-sec3-a', '2026-12-14T08:00:00Z', [paymentsApi, billingApi], 0);
    const detailA = makeDetail(sumA, []);

    const sumB = makeSummary('scan-sec3-b-failed', '2026-12-14T08:05:00Z', [sharedLib, billingApi], 0, {
      status: 'failed',
      error: 'Saved child report failed: offline dependency cache unavailable',
    });
    const detailB = makeDetail(sumB, []);

    await page.route(`**/api/v1/ide/projects/${encodeURIComponent(PROJECT_A_ID)}/security**`, async (route) => {
      const url = route.request().url();
      if (url.includes('/dast')) {
        await route.fulfill({ json: { candidates: [], confirmed: null, scheduled_active: null } });
        return;
      }
      if (url.includes('/scans/scan-sec3-a')) {
        await route.fulfill({ json: detailA });
        return;
      }
      const overview: ProjectScans = {
        settings: makeSettings([sandboxExcluded]),
        schedule: null,
        engine: null,
        opengrep: null,
        nuclei: null,
        roots: [paymentsApi, billingApi, sandboxExcluded],
        scans: [sumA],
        baseline: null,
        latest_detail: detailA,
      };
      await route.fulfill({ json: overview });
    });

    await page.route(`**/api/v1/ide/projects/${encodeURIComponent(PROJECT_B_ID)}/security**`, async (route) => {
      const url = route.request().url();
      if (url.includes('/dast')) {
        await route.fulfill({ json: { candidates: [], confirmed: null, scheduled_active: null } });
        return;
      }
      if (url.includes('/scans/scan-sec3-b-failed')) {
        await route.fulfill({ json: detailB });
        return;
      }
      const overview: ProjectScans = {
        settings: makeSettings([]),
        schedule: null,
        engine: null,
        opengrep: null,
        nuclei: null,
        roots: [sharedLib, billingApi],
        scans: [sumB],
        baseline: null,
        latest_detail: detailB,
      };
      await route.fulfill({ json: overview });
    });

    // Open Project A first and verify scope reflects only Project A's folders
    await openProjectSecurity(page, { id: PROJECT_A_ID, root: paymentsApi }, PROJECT_A_NAME);
    const panelA = page.getByTestId('ide-security-page');
    await expect(panelA).toContainText('Scanned 2 of 3 repos');
    await panelA.getByText('Scan options').click();
    await expect(panelA.getByLabel('Scan scope')).toContainText('Entire project (2 active repos · 1 excluded)');

    // Return to IDE and switch to sibling Project B (shares billing/api, failed child report)
    await page.getByRole('button', { name: 'Back to IDE' }).click();
    const switcher = page.getByTestId('ide-target-switcher');
    await expect(switcher).toBeVisible({ timeout: 20_000 });
    await switcher.click();
    const optB = page.getByTestId('ide-named-project-option').filter({ hasText: PROJECT_B_NAME }).first();
    await expect(optB).toBeVisible({ timeout: 15_000 });
    await optB.click();
    await expect(switcher).toContainText(PROJECT_B_NAME, { timeout: 20_000 });
    await page.getByRole('button', { name: 'Security', exact: true }).click();

    const panelB = page.getByTestId('ide-security-page');
    await expect(panelB).toContainText('Scan failed');
    await expect(panelB).toContainText('Saved child report failed: offline dependency cache unavailable');

    await taskEvidence(page, 'sec3-multi-project-scope', true);
    await expectNoHorizontalOverflow(page);
    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  });

  test('SEC2: saved-report scope display disambiguates duplicate basenames, reflects exclusions, and marks unavailable prior roots while keeping remaining filters usable', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    const writes: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('request', (req) => {
      if (req.url().includes('/security/') && req.method() !== 'GET') writes.push(`${req.method()} ${req.url()}`);
    });

    const priorFindings: SecurityFinding[] = [
      {
        fingerprint: 'sec2-ta-1',
        engine: 'trivy',
        check: 'vulnerability',
        severity: 'high',
        relevance: 'applicable',
        root: teamAApi,
        path: 'go.mod',
        line: 3,
        rule: 'CVE-2099-4101',
        title: 'Team A API auth bypass',
        description: 'Synthetic finding 1 in team-a/api.',
        fix: 'Upgrade to 2.1.0.',
        package_name: 'team-a-auth',
        installed_version: '1.0.0',
        fixed_version: '2.1.0',
      },
      {
        fingerprint: 'sec2-ta-2',
        engine: 'trivy',
        check: 'vulnerability',
        severity: 'medium',
        relevance: 'applicable',
        root: teamAApi,
        path: 'go.mod',
        line: 3,
        rule: 'CVE-2099-4102',
        title: 'Team A API parser flaw',
        description: 'Synthetic finding 2 in team-a/api.',
        fix: 'Upgrade to 2.2.0.',
        package_name: 'team-a-parser',
        installed_version: '1.1.0',
        fixed_version: '2.2.0',
      },
      {
        fingerprint: 'sec2-tb-1',
        engine: 'trivy',
        check: 'vulnerability',
        severity: 'high',
        relevance: 'applicable',
        root: teamBApi,
        path: 'go.mod',
        line: 3,
        rule: 'CVE-2099-4201',
        title: 'Team B API token leak',
        description: 'Synthetic finding in team-b/api.',
        fix: 'Upgrade to 3.1.0.',
        package_name: 'team-b-token',
        installed_version: '1.5.0',
        fixed_version: '3.1.0',
      },
    ];

    const excludedScopeFindings: SecurityFinding[] = [
      {
        fingerprint: 'sec2-ex-ta-1',
        engine: 'trivy',
        check: 'vulnerability',
        severity: 'medium',
        relevance: 'applicable',
        root: teamAApi,
        path: 'go.mod',
        line: 3,
        rule: 'CVE-2099-4301',
        title: 'Team A API session issue',
        description: 'Synthetic finding in team-a/api after scope cleanup.',
        fix: 'Upgrade to 2.3.0.',
        package_name: 'team-a-session',
        installed_version: '1.2.0',
        fixed_version: '2.3.0',
      },
      {
        fingerprint: 'sec2-ex-tb-1',
        engine: 'trivy',
        check: 'vulnerability',
        severity: 'high',
        relevance: 'applicable',
        root: teamBApi,
        path: 'go.mod',
        line: 3,
        rule: 'CVE-2099-4401',
        title: 'Team B API header injection',
        description: 'Synthetic finding 1 in team-b/api after scope cleanup.',
        fix: 'Upgrade to 3.2.0.',
        package_name: 'team-b-http',
        installed_version: '2.0.0',
        fixed_version: '3.2.0',
      },
      {
        fingerprint: 'sec2-ex-tb-2',
        engine: 'trivy',
        check: 'vulnerability',
        severity: 'low',
        relevance: 'applicable',
        root: teamBApi,
        path: 'go.mod',
        line: 3,
        rule: 'CVE-2099-4402',
        title: 'Team B API deserialization bug',
        description: 'Synthetic finding 2 in team-b/api after scope cleanup.',
        fix: 'Upgrade to 3.3.0.',
        package_name: 'team-b-codec',
        installed_version: '2.1.0',
        fixed_version: '3.3.0',
      },
    ];

    const priorSum = makeSummary(
      'scan-sec2-prior-scope',
      '2026-12-14T09:00:00Z',
      [teamAApi, teamBApi, priorRemoved],
      priorFindings.length,
    );
    const priorDetail = makeDetail(priorSum, priorFindings);

    const excludedScopeSum = makeSummary(
      'scan-sec2-excluded-scope',
      '2026-12-14T08:45:00Z',
      [teamAApi, teamBApi],
      excludedScopeFindings.length,
    );
    const excludedScopeDetail = makeDetail(excludedScopeSum, excludedScopeFindings);

    const passiveEmpty: ProjectPassiveAudit = {
      confirmed: null,
      candidates: [],
      active_schedule: { grant: null, offer: null, blocked: null },
    };

    await page.route(`**/api/v1/ide/projects/${encodeURIComponent(PROJECT_C_ID)}/security**`, async (route) => {
      const req = route.request();
      if (req.method() !== 'GET') {
        writes.push(`${req.method()} ${req.url()}`);
        await route.abort();
        return;
      }
      const url = req.url();
      if (url.includes('/dast')) {
        await route.fulfill({ json: passiveEmpty });
        return;
      }
      if (url.includes('/scans/scan-sec2-prior-scope')) {
        await route.fulfill({ json: priorDetail });
        return;
      }
      if (url.includes('/scans/scan-sec2-excluded-scope')) {
        await route.fulfill({ json: excludedScopeDetail });
        return;
      }
      const overview: ProjectScans = {
        settings: makeSettings([teamCExcluded]),
        schedule: null,
        engine: null,
        opengrep: null,
        nuclei: null,
        roots: [teamAApi, teamBApi, teamCExcluded],
        scans: [priorSum, excludedScopeSum],
        baseline: null,
        latest_detail: priorDetail,
      };
      await route.fulfill({ json: overview });
    });

    await openProjectSecurity(page, { id: PROJECT_C_ID, root: teamAApi }, PROJECT_C_NAME);
    const panel = page.getByTestId('ide-security-page');
    const summaryCard = panel.getByTestId('security-scan-summary');

    // 1. Saved report with duplicate basenames + unavailable prior root + excluded current root
    await expect(summaryCard).toContainText('Report covers 3 repos · 1 unavailable');
    await expect(summaryCard.locator('.sec-scope-summary')).toContainText('team-a/api, team-b/api, retired-svc');
    await expect(panel).toContainText('Repository scope changed');
    const scopeWarning = 'Some repositories from this report are unavailable in the current project. Counts cover only the remaining repositories. See the repository list above for details.';
    await expect(panel).toContainText(scopeWarning);

    // Expand saved-report scope details: verify disambiguated chips, distinct counts, disabled unavailable chip, and excluded root absence
    await summaryCard.locator('.sec-scope-summary').click();
    await expect(panel).toContainText(scopeWarning);
    await expect(summaryCard).toContainText('Reported findings · 3 before filters and review decisions');

    const repoChips = summaryCard.locator('.sec-repo-chips button');
    await expect(repoChips).toHaveCount(3);

    const teamAChip = summaryCard.getByRole('button', { name: 'team-a/api (2)', exact: true });
    const teamBChip = summaryCard.getByRole('button', { name: 'team-b/api (1)', exact: true });
    const retiredChip = summaryCard.getByRole('button', { name: 'retired-svc (unavailable)', exact: true });

    await expect(teamAChip).toBeVisible();
    await expect(teamAChip).toBeEnabled();
    await expect(teamAChip).toHaveAttribute('title', teamAApi);
    await expect(teamAChip).toHaveAttribute('aria-pressed', 'false');

    await expect(teamBChip).toBeVisible();
    await expect(teamBChip).toBeEnabled();
    await expect(teamBChip).toHaveAttribute('title', teamBApi);
    await expect(teamBChip).toHaveAttribute('aria-pressed', 'false');

    await expect(retiredChip).toBeVisible();
    await expect(retiredChip).toBeDisabled();
    await expect(retiredChip).toHaveAttribute('title', priorRemoved);
    await expect(summaryCard.locator('.sec-repo-chips')).not.toContainText('excluded-pkg');

    // Verify exclusions in read-only Scan options scope preview
    await panel.getByText('Scan options').click();
    const scopeSelect = panel.getByLabel('Scan scope');
    await expect(scopeSelect).toContainText('Entire project (2 active repos · 1 excluded)');
    await expect(scopeSelect).toContainText('Only team-a/api');
    await expect(scopeSelect).toContainText('Only team-b/api');
    await expect(scopeSelect).toContainText('Only excluded-pkg (excluded)');

    await taskEvidence(page, 'sec2-saved-report-scope', true);

    // 2. Remaining available repo chips stay usable and filter distinctly by duplicate-basename root
    await expect(panel).toContainText('CVE-2099-4101');
    await expect(panel).toContainText('CVE-2099-4102');
    await expect(panel).toContainText('CVE-2099-4201');

    await teamAChip.click();
    await expect(teamAChip).toHaveAttribute('aria-pressed', 'true');
    await expect(teamBChip).toHaveAttribute('aria-pressed', 'false');
    await expect(panel).toContainText('CVE-2099-4101');
    await expect(panel).toContainText('CVE-2099-4102');
    await expect(panel).not.toContainText('CVE-2099-4201');

    await teamBChip.click();
    await expect(teamBChip).toHaveAttribute('aria-pressed', 'true');
    await expect(teamAChip).toHaveAttribute('aria-pressed', 'false');
    await expect(panel).toContainText('CVE-2099-4201');
    await expect(panel).not.toContainText('CVE-2099-4101');
    await expect(panel).not.toContainText('CVE-2099-4102');

    // Clear repo filter back to all findings
    await teamBChip.click();
    await expect(teamBChip).toHaveAttribute('aria-pressed', 'false');
    await expect(panel).toContainText('CVE-2099-4101');
    await expect(panel).toContainText('CVE-2099-4201');

    // 3. Switch to saved report covering only active non-excluded roots (GET-only)
    await panel.getByLabel('Report', { exact: true }).selectOption('scan-sec2-excluded-scope');
    await expect(summaryCard).toContainText('Scanned 2 of 3 repos');
    await expect(panel).not.toContainText('Repository scope changed');

    await summaryCard.locator('.sec-scope-summary').click();
    await expect(summaryCard.locator('.sec-repo-chips button')).toHaveCount(2);

    const switchedTeamBChip = summaryCard.getByRole('button', { name: 'team-b/api (2)', exact: true });
    const switchedTeamAChip = summaryCard.getByRole('button', { name: 'team-a/api (1)', exact: true });
    await expect(switchedTeamBChip).toBeVisible();
    await expect(switchedTeamBChip).toBeEnabled();
    await expect(switchedTeamAChip).toBeVisible();
    await expect(switchedTeamAChip).toBeEnabled();
    await expect(summaryCard.locator('.sec-repo-chips')).not.toContainText('retired-svc');
    await expect(summaryCard.locator('.sec-repo-chips')).not.toContainText('excluded-pkg');

    await switchedTeamBChip.click();
    await expect(switchedTeamBChip).toHaveAttribute('aria-pressed', 'true');
    await expect(panel).toContainText('CVE-2099-4401');
    await expect(panel).toContainText('CVE-2099-4402');
    await expect(panel).not.toContainText('CVE-2099-4301');

    await expectNoHorizontalOverflow(page);
    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  });
});
