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
const PROJECT_ID = `r5-import-${RUN_TAG}`;
const PROJECT_NAME = `R5 Reimport Legacy ${RUN_TAG}`;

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

function makeImportedSummary(
  id: string,
  createdAt: string,
  roots: string[],
  count: number,
): SecurityScanSummary {
  return {
    id,
    status: 'completed',
    trigger: 'manual',
    created_at: createdAt,
    started_at: createdAt,
    finished_at: createdAt,
    count,
    truncated: false,
    engine: null,
    metrics: null,
    error: null,
    skipped: [],
    scanned_roots: roots,
    engines: [],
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

async function openProjectSecurity(page: Page, root: string): Promise<void> {
  const { ctx, base } = await apiCtx();
  let workspaceId = '';
  try {
    const created = await ctx.post(`${base}/api/v1/workspaces`, {
      data: { name: `Fixture ws ${PROJECT_ID.slice(-6)}`, root_path: root },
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
  }, [PROJECT_ID, workspaceId]);
  await page.goto('/#/ide');
  const switcher = page.getByTestId('ide-target-switcher');
  await expect(switcher).toBeVisible({ timeout: 25_000 });
  const adopted = await expect(switcher).toContainText(PROJECT_NAME, { timeout: 10_000 }).then(() => true, () => false);
  if (!adopted) {
    await switcher.click();
    const opt = page.getByTestId('ide-named-project-option').filter({ hasText: PROJECT_NAME }).first();
    await expect(opt).toBeVisible({ timeout: 15_000 });
    await opt.click();
  }
  await expect(switcher).toContainText(PROJECT_NAME, { timeout: 20_000 });
  const secBtn = page.getByRole('button', { name: 'Security', exact: true });
  await expect(secBtn).toBeVisible({ timeout: 20_000 });
  await secBtn.click();
  await expect(page.getByTestId('ide-security-page')).toBeVisible({ timeout: 20_000 });
}

test.describe('R5 offline imported and legacy report history protection', () => {
  test.describe.configure({ mode: 'serial' });

  let baseDir = '';
  let alphaRoot = '';
  let betaRoot = '';

  test.beforeAll(async () => {
    baseDir = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-r5-')));
    alphaRoot = join(baseDir, 'alpha-service');
    betaRoot = join(baseDir, 'beta-service');
    for (const dir of [alphaRoot, betaRoot]) {
      mkdirSync(join(dir, 'src'), { recursive: true });
      writeFileSync(join(dir, 'src', 'auth.go'), 'package auth\n// identical filename across two roots\nfunc Auth() {}\n');
      writeFileSync(join(dir, 'src', 'legacy.go'), 'package legacy\nfunc Legacy() {}\n');
    }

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

  test('R5: reimported SARIF stays open, proposes reviewer-confirmed carryover only for exact same-root provenance, and isolates identical filenames in two roots', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    const managePayloads: Array<Record<string, unknown>> = [];
    page.on('pageerror', (e) => errors.push(e.message));

    const priorFindings: SecurityFinding[] = [
      {
        fingerprint: 'imp-prev-alpha',
        engine: 'sarif',
        check: 'sast',
        severity: 'high',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'src/auth.go',
        line: 3,
        end_line: 3,
        rule: 'EXT-101',
        title: 'External auth rule match',
        description: 'Synthetic imported SARIF match in alpha-service.',
        fix: '',
        sarif_source: { name: 'ExternalTool', version: '2.0' },
      },
      {
        fingerprint: 'imp-prev-noline',
        engine: 'sarif',
        check: 'sast',
        severity: 'medium',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'src/legacy.go',
        line: null,
        end_line: null,
        rule: 'EXT-102',
        title: 'Unplaced legacy match',
        description: 'Synthetic imported SARIF match without line provenance.',
        fix: '',
        sarif_source: { name: 'ExternalTool', version: '2.0' },
      },
    ];

    const reimportFindings: SecurityFinding[] = [
      {
        ...priorFindings[0],
        fingerprint: 'imp-cur-alpha',
      },
      // Identical relative path src/auth.go in beta-service — MUST NOT inherit alpha-service suppression!
      {
        ...priorFindings[0],
        fingerprint: 'imp-cur-beta',
        root: betaRoot,
        description: 'Synthetic imported SARIF match in beta-service with identical filename.',
      },
      // Missing line provenance — MUST require fresh review!
      {
        ...priorFindings[1],
        fingerprint: 'imp-cur-noline',
      },
    ];

    const sumPrior = makeImportedSummary('scan-r5-prior', '2026-12-13T11:00:00Z', [alphaRoot, betaRoot], priorFindings.length);
    const sumReimport = makeImportedSummary('scan-r5-reimport', '2026-12-14T11:00:00Z', [alphaRoot, betaRoot], reimportFindings.length);

    const detailPrior = makeDetail(sumPrior, priorFindings, {
      suppressions: {
        'imp-prev-alpha': 'Reviewed in alpha-service',
        'imp-prev-noline': 'Legacy dismissal without line',
      },
    });
    const reimportSuppressions: Record<string, string> = {};

    await page.route(`**/api/v1/ide/projects/${encodeURIComponent(PROJECT_ID)}/security**`, async (route) => {
      const req = route.request();
      const url = req.url();
      if (url.includes('/dast')) {
        await route.fulfill({ json: { candidates: [], confirmed: null, scheduled_active: null } });
        return;
      }
      if (url.includes('/manage') && req.method() === 'POST') {
        const body = req.postDataJSON() as Record<string, unknown>;
        managePayloads.push(body);
        if (body.action === 'review_finding' && body.fingerprint === 'imp-cur-alpha') {
          const dec = body.decision as { reason?: string };
          reimportSuppressions['imp-cur-alpha'] = dec.reason ?? 'Reviewed in alpha-service';
        }
        await route.fulfill({ json: { ok: true } });
        return;
      }
      if (url.includes('/scans/scan-r5-prior')) {
        await route.fulfill({ json: detailPrior });
        return;
      }
      const detailReimport = makeDetail(sumReimport, reimportFindings, {
        suppressions: { ...reimportSuppressions },
      });
      if (url.includes('/scans/scan-r5-reimport')) {
        await route.fulfill({ json: detailReimport });
        return;
      }
      const overview: ProjectScans = {
        settings: emptySettings(),
        schedule: null,
        engine: null,
        opengrep: null,
        nuclei: null,
        roots: [alphaRoot, betaRoot],
        scans: [sumReimport, sumPrior],
        baseline: null,
        latest_detail: detailReimport,
      };
      await route.fulfill({ json: overview });
    });

    await openProjectSecurity(page, alphaRoot);
    const panel = page.getByTestId('ide-security-page');

    // Reimport never silently hides results — all 3 items start open, and imported-report notice is visible
    await expect(panel.getByTestId('imported-report-identity-note')).toBeVisible();
    await expect(panel.locator('.sec-scope-summary')).toContainText('Imported report · 2 of 2 repos');
    await expect(panel.getByTestId('imported-report-identity-note')).toContainText('Imported report · No stable occurrence keys');
    await expect(panel.getByTestId('security-finding-group')).toHaveCount(2); // EXT-101 (2 roots) + EXT-102 (1)

    // Open Review continuity directly from the imported-report banner
    await panel.getByTestId('imported-report-identity-note').getByRole('button', { name: 'Review continuity…' }).click();
    const contDialog = page.getByRole('dialog', { name: 'Review continuity' });
    await expect(contDialog).toBeVisible();

    await expect(contDialog).toContainText('1 proposal');
    await expect(contDialog).toContainText('2 unmatched imports');
    await expect(contDialog.getByTestId('continuity-reimport_proposal')).toHaveCount(1);
    await expect(contDialog.getByTestId('continuity-unmatched_import')).toHaveCount(2);

    // Identical filename in beta-service is explicitly explained and has NO Confirm carryover button
    await expect(contDialog).toContainText('Different repository root (beta-service vs alpha-service) — identical file names in two roots never share a suppression.');
    await expect(contDialog).toContainText('Imported report lacks sufficient location or producer provenance — requires fresh review.');
    await expect(contDialog.getByRole('button', { name: 'Confirm carryover' })).toHaveCount(1);

    // Occurrence identity & scope documentation is accessible inside the modal
    await contDialog.getByText('Occurrence identity & scope reference').click();
    await expect(contDialog).toContainText('Imported SARIF report');
    await expect(contDialog).toContainText('Legacy report created before occurrence keys');

    await taskEvidence(page, 'r5-reimport-proposals', true);

    // Confirm the single unambiguous proposal -> calls review_finding ONLY for imp-cur-alpha
    await contDialog.getByRole('button', { name: 'Confirm carryover' }).click();
    await expect(contDialog).toContainText('1 carried');
    await expect(contDialog).toContainText('0 proposals');
    await expect(contDialog).toContainText('2 unmatched imports');
    expect(managePayloads).toHaveLength(1);
    expect(managePayloads[0]).toMatchObject({
      action: 'review_finding',
      scan_id: 'scan-r5-reimport',
      fingerprint: 'imp-cur-alpha',
      previous: null,
      decision: { state: 'not_relevant', reason: 'Reviewed in alpha-service', false_positive: false },
    });

    await contDialog.getByRole('button', { name: 'Close' }).click();
    // beta-service/src/auth.go and alpha-service/src/legacy.go remain open in the main queue
    await expect(panel).toContainText('1 not relevant');
    await expect(panel.getByTestId('security-finding-group')).toHaveCount(2);

    await expectNoHorizontalOverflow(page);
    expect(errors, errors.join('\n')).toEqual([]);
  });

  test('R5: older project suppressions stay visible with their original Project suppression scope in Review history', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    const writes: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('request', (req) => {
      if (req.url().includes('/security/') && req.method() !== 'GET') writes.push(`${req.method()} ${req.url()}`);
    });

    const legacyFindings: SecurityFinding[] = [
      {
        fingerprint: 'r5-legacy-prehistory',
        engine: 'opengrep',
        check: 'sast',
        severity: 'medium',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'src/legacy.go',
        line: 2,
        rule: 'LEGACY-PRE',
        title: 'Pre-history project suppression item',
        description: 'Older suppression recorded before event history.',
        fix: '',
      },
      {
        fingerprint: 'r5-legacy-scoped-event',
        engine: 'opengrep',
        check: 'sast',
        severity: 'low',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'src/auth.go',
        line: 2,
        rule: 'LEGACY-EVENT',
        title: 'Legacy project-scoped event item',
        description: 'Suppression carrying explicit project scope event.',
        fix: '',
      },
    ];

    const sumLegacy = makeImportedSummary('scan-r5-legacy', '2026-12-10T08:00:00Z', [alphaRoot], legacyFindings.length);
    const detailLegacy = makeDetail(sumLegacy, legacyFindings, {
      suppressions: {
        'r5-legacy-prehistory': 'Pre-history project waiver',
        'r5-legacy-scoped-event': 'Original project-level waiver',
      },
    });

    const preHistory: ReviewHistory = {
      outcome: null,
      latest_event: 0,
      current: { state: 'not_relevant', reason: 'Pre-history project waiver', false_positive: false },
      events: [],
      next_before: null,
    };

    const projectEventHistory: ReviewHistory = {
      outcome: null,
      latest_event: 4,
      current: { state: 'not_relevant', reason: 'Original project-level waiver', false_positive: false },
      events: [
        {
          id: 4,
          created_at: '2026-12-10T08:30:00Z',
          actor_id: null,
          scan_id: null,
          scope: 'project',
          previous: null,
          decision: { state: 'not_relevant', reason: 'Original project-level waiver', false_positive: false },
          expires_at: null,
          expired: false,
          outcome: null,
          previous_outcome: null,
        },
      ],
      next_before: null,
    };

    await page.route(`**/api/v1/ide/projects/${encodeURIComponent(PROJECT_ID)}/security**`, async (route) => {
      const url = route.request().url();
      if (url.includes('/dast')) {
        await route.fulfill({ json: { candidates: [], confirmed: null, scheduled_active: null } });
        return;
      }
      if (url.includes('/review-history')) {
        if (url.includes('r5-legacy-prehistory')) {
          await route.fulfill({ json: preHistory });
        } else {
          await route.fulfill({ json: projectEventHistory });
        }
        return;
      }
      if (url.includes('/scans/scan-r5-legacy')) {
        await route.fulfill({ json: detailLegacy });
        return;
      }
      const overview: ProjectScans = {
        settings: emptySettings(),
        schedule: null,
        engine: null,
        opengrep: null,
        nuclei: null,
        roots: [alphaRoot],
        scans: [sumLegacy],
        baseline: null,
        latest_detail: detailLegacy,
      };
      await route.fulfill({ json: overview });
    });

    await openProjectSecurity(page, alphaRoot);
    const panel = page.getByTestId('ide-security-page');
    await expect(panel).toContainText('2 not relevant');
    await panel.getByRole('button', { name: 'Include reviewed findings' }).click();

    // 1. Pre-history legacy project suppression retains explicit original scope text
    const preGroup = panel.getByTestId('security-finding-group').filter({ hasText: 'Pre-history project suppression item' });
    await preGroup.locator('.sec-row-toggle').click();
    await expect(preGroup).toContainText('Pre-history project waiver');
    await preGroup.getByRole('button', { name: 'Review history', exact: true }).click();
    const dialog1 = page.getByRole('dialog', { name: 'Review history' });
    await expect(dialog1).toContainText('Scope · Project suppression (recorded before occurrence history; keeps its original project scope until restored).');
    await expect(dialog1.getByRole('button', { name: 'Restore finding' })).toBeVisible();
    await taskEvidence(page, 'r5-legacy-project-scope', true);
    await dialog1.getByRole('button', { name: 'Close' }).click();

    // 2. Event-backed project suppression displays Project suppression scope
    const evGroup = panel.getByTestId('security-finding-group').filter({ hasText: 'Legacy project-scoped event item' });
    await evGroup.locator('.sec-row-toggle').click();
    await evGroup.getByRole('button', { name: 'Review history', exact: true }).click();
    const dialog2 = page.getByRole('dialog', { name: 'Review history' });
    await expect(dialog2).toContainText('Project suppression');
    await expect(dialog2).toContainText('Original project-level waiver');
    await dialog2.getByRole('button', { name: 'Close' }).click();

    await expectNoHorizontalOverflow(page);
    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  });
});
