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
const PROJECT_ID = `r4-moves-${RUN_TAG}`;
const PROJECT_NAME = `R4 Moves Conservative ${RUN_TAG}`;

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
    engines: [
      {
        name: 'opengrep',
        mode: 'full',
        metrics: { wall_ms: 130, peak_cpu_percent: 11, peak_rss_bytes: 64 * 1024 * 1024 },
        version: { version: '1.0.0', updated_at: createdAt, checked_at: createdAt },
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

test.describe('R4 conservative handling of file renames, formatting edits, and conflicts', () => {
  test.describe.configure({ mode: 'serial' });

  let baseDir = '';
  let alphaRoot = '';

  test.beforeAll(async () => {
    baseDir = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-r4-')));
    alphaRoot = join(baseDir, 'alpha-service');
    mkdirSync(join(alphaRoot, 'src'), { recursive: true });
    writeFileSync(join(alphaRoot, 'src', 'renamed_auth.go'), 'package auth\nfunc Auth() {}\n');
    writeFileSync(join(alphaRoot, 'src', 'fmt.go'), 'package fmt\nfunc Build() {}\n');
    writeFileSync(join(alphaRoot, 'src', 'context.go'), 'package ctx\nfunc Run() {}\n');
    writeFileSync(join(alphaRoot, 'src', 'copy_a.go'), 'package dup\nfunc CopyA() {}\n');
    writeFileSync(join(alphaRoot, 'src', 'copy_b.go'), 'package dup\nfunc CopyB() {}\n');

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

  test('R4: file rename and formatting edit require explicit confirmation with old/new refs, prior owner, and undo while surrounding change and ambiguous moves stay open', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    const commands: Array<Record<string, unknown>> = [];
    page.on('pageerror', (e) => errors.push(e.message));

    const priorFindings: SecurityFinding[] = [
      {
        fingerprint: 'r4-rename-old',
        engine: 'opengrep',
        check: 'sast',
        severity: 'high',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'src/old_auth.go',
        line: 2,
        end_line: 2,
        rule: 'R4-RENAME',
        title: 'Renamed auth check',
        description: 'Synthetic auth rule match.',
        fix: '',
      },
      {
        fingerprint: 'r4-fmt-old',
        engine: 'opengrep',
        check: 'sast',
        severity: 'medium',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'src/fmt.go',
        line: 2,
        end_line: 2,
        rule: 'R4-FMT',
        title: 'Formatted query builder',
        description: 'Synthetic formatting-only match.',
        fix: '',
      },
      {
        fingerprint: 'r4-ctx-old',
        engine: 'opengrep',
        check: 'sast',
        severity: 'high',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'src/context.go',
        line: 2,
        end_line: 2,
        rule: 'R4-CTX',
        title: 'Surrounding guard removed',
        description: 'Input guarded by allowlist helper.',
        fix: '',
      },
      {
        fingerprint: 'r4-amb-old',
        engine: 'opengrep',
        check: 'sast',
        severity: 'medium',
        relevance: 'applicable',
        root: alphaRoot,
        path: 'src/original.go',
        line: 2,
        end_line: 2,
        rule: 'R4-AMB',
        title: 'Duplicated renamed file',
        description: 'Synthetic copy candidate.',
        fix: '',
      },
    ];

    const currentFindings: SecurityFinding[] = [
      { ...priorFindings[0], fingerprint: 'r4-rename-new', path: 'src/renamed_auth.go' },
      { ...priorFindings[1], fingerprint: 'r4-fmt-new' },
      {
        ...priorFindings[2],
        fingerprint: 'r4-ctx-new',
        description: 'Direct user input reaches sink without allowlist helper.',
      },
      { ...priorFindings[3], fingerprint: 'r4-amb-new-1', path: 'src/copy_a.go' },
      { ...priorFindings[3], fingerprint: 'r4-amb-new-2', path: 'src/copy_b.go' },
    ];

    const sumPrior = makeSummary('scan-r4-prior', '2026-12-13T09:00:00Z', [alphaRoot], priorFindings.length);
    const sumCurrent = makeSummary('scan-r4-current', '2026-12-14T09:00:00Z', [alphaRoot], currentFindings.length);
    const detailPrior = makeDetail(sumPrior, priorFindings, {
      suppressions: {
        'r4-rename-old': 'Reviewed by security architect',
        'r4-fmt-old': 'Formatting-only wrapper',
        'r4-ctx-old': 'Allowlist checked above call',
        'r4-amb-old': 'Reviewed single original',
      },
    });
    const currentSuppressions: Record<string, string> = {};

    const renameHistory: ReviewHistory = {
      outcome: null,
      latest_event: 21,
      current: { state: 'not_relevant', reason: 'Reviewed by security architect', false_positive: false },
      events: [
        {
          id: 21,
          created_at: '2026-12-13T09:10:00Z',
          actor_id: 'reviewer-alice',
          scan_id: 'scan-r4-prior',
          scope: 'occurrence',
          previous: null,
          decision: { state: 'not_relevant', reason: 'Reviewed by security architect', false_positive: false },
          expires_at: null,
          expired: false,
          outcome: null,
          previous_outcome: null,
        },
      ],
      next_before: null,
    };

    await page.route(`**/api/v1/ide/projects/${encodeURIComponent(PROJECT_ID)}/security**`, async (route) => {
      const req = route.request();
      const url = req.url();
      if (url.includes('/dast')) {
        await route.fulfill({ json: { candidates: [], confirmed: null, scheduled_active: null } });
        return;
      }
      if (url.includes('/review-history')) {
        if (url.includes('r4-rename-old')) {
          await route.fulfill({ json: renameHistory });
        } else {
          await route.fulfill({ json: { outcome: null, latest_event: 0, current: null, events: [], next_before: null } satisfies ReviewHistory });
        }
        return;
      }
      if (url.includes('/manage') && req.method() === 'POST') {
        const body = req.postDataJSON() as Record<string, unknown>;
        commands.push(body);
        const fp = String(body.fingerprint ?? '');
        const dec = body.decision as { state?: string; reason?: string } | undefined;
        if (dec?.state === 'not_relevant') {
          currentSuppressions[fp] = dec.reason ?? '';
        } else if (dec?.state === 'reopen') {
          delete currentSuppressions[fp];
        }
        await route.fulfill({ json: { ok: true } });
        return;
      }
      if (url.includes('/scans/scan-r4-prior')) {
        await route.fulfill({ json: detailPrior });
        return;
      }
      const detailCurrent = makeDetail(sumCurrent, currentFindings, {
        suppressions: { ...currentSuppressions },
      });
      if (url.includes('/scans/scan-r4-current')) {
        await route.fulfill({ json: detailCurrent });
        return;
      }
      const overview: ProjectScans = {
        settings: emptySettings(),
        schedule: null,
        engine: null,
        opengrep: null,
        nuclei: null,
        roots: [alphaRoot],
        scans: [sumCurrent, sumPrior],
        baseline: null,
        latest_detail: detailCurrent,
      };
      await route.fulfill({ json: overview });
    });

    await openProjectSecurity(page, alphaRoot);
    const panel = page.getByTestId('ide-security-page');

    // Zero silent carryovers: all 5 findings remain open in the saved report
    await expect(panel.getByTestId('security-finding-group')).toHaveCount(4);

    await page.getByRole('button', { name: 'More actions', exact: true }).first().click();
    await page.getByText('Review continuity…', { exact: true }).click();
    const contDialog = page.getByRole('dialog', { name: 'Review continuity' });
    await expect(contDialog).toBeVisible();

    // 2 uncertain carryovers (rename + formatting), 1 reopened (surrounding change), 2 ambiguous (dual rename)
    await expect(contDialog.getByTestId('continuity-uncertain_carryover')).toHaveCount(2);
    await expect(contDialog.getByTestId('continuity-reopened')).toHaveCount(1);
    await expect(contDialog.getByTestId('continuity-ambiguous')).toHaveCount(2);

    const renameCard = contDialog.getByTestId('continuity-uncertain_carryover').filter({ hasText: 'Renamed auth check' });
    await expect(renameCard).toContainText('Previous location: alpha-service · src/old_auth.go:2');
    await expect(renameCard).toContainText('alpha-service · src/renamed_auth.go:2');
    await expect(renameCard).toContainText('Reviewed by security architect');
    await expect(renameCard).toContainText('Reviewer reviewer-alice');

    const reopenedCard = contDialog.getByTestId('continuity-reopened');
    await expect(reopenedCard).toContainText('Surrounding context affecting interpretation changed');
    await expect(reopenedCard.getByRole('button', { name: 'Confirm carryover' })).toHaveCount(0);

    const ambCards = contDialog.getByTestId('continuity-ambiguous');
    await expect(ambCards.first()).toContainText('Multiple candidate files match this move');
    await expect(ambCards.getByRole('button', { name: 'Confirm carryover' })).toHaveCount(0);

    await taskEvidence(page, 'r4-uncertain-carryovers', true);
    // Strict read-only behavior until explicit reviewer confirmation
    expect(commands).toHaveLength(0);

    // Explicitly confirm the renamed file carryover -> preserves reason and prior owner, exposes Undo
    await renameCard.getByRole('button', { name: 'Confirm carryover' }).click();
    const confirmedCard = contDialog.getByTestId('continuity-confirmed');
    await expect(confirmedCard).toHaveCount(1);
    await expect(confirmedCard).toContainText('Reviewed by security architect');
    await expect(confirmedCard).toContainText('Reviewer reviewer-alice');
    await expect(confirmedCard).toContainText('Previous location: alpha-service · src/old_auth.go:2');
    await expect(contDialog.getByTestId('continuity-uncertain_carryover')).toHaveCount(1);

    // Notices must never expose finding titles, paths, or reasons
    const toastRegion = page.locator('.toasts, [aria-live]').filter({ hasText: 'Carryover confirmed' });
    await expect(toastRegion.first()).toBeVisible();
    await expect(toastRegion.first()).not.toContainText('src/renamed_auth.go');
    await expect(toastRegion.first()).not.toContainText('Renamed auth check');
    await expect(toastRegion.first()).not.toContainText('Reviewed by security architect');

    await taskEvidence(page, 'r4-confirmed-with-undo', true);

    // Undo restores the confirmed move cleanly back to open review
    await confirmedCard.getByRole('button', { name: 'Undo carryover' }).click();
    await expect(contDialog.getByTestId('continuity-confirmed')).toHaveCount(0);
    await expect(contDialog.getByTestId('continuity-uncertain_carryover')).toHaveCount(2);

    expect(commands).toHaveLength(2);
    expect(commands[0]).toMatchObject({
      action: 'review_finding',
      scan_id: 'scan-r4-current',
      fingerprint: 'r4-rename-new',
      previous: null,
      decision: { state: 'not_relevant', reason: 'Reviewed by security architect', false_positive: false },
    });
    expect(commands[1]).toMatchObject({
      action: 'review_finding',
      scan_id: 'scan-r4-current',
      fingerprint: 'r4-rename-new',
      previous: { state: 'not_relevant', reason: 'Reviewed by security architect', false_positive: false },
      decision: { state: 'reopen' },
    });

    await contDialog.getByRole('button', { name: 'Close' }).click();
    await expectNoHorizontalOverflow(page);
    expect(errors, errors.join('\n')).toEqual([]);
  });

  test('R4: conflict during carryover confirmation sends previous:null, surfaces the error, refreshes server state, and never overwrites a competing review', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    const posted: Array<Record<string, unknown>> = [];
    let conflicted = false;
    page.on('pageerror', (e) => errors.push(e.message));

    const priorFinding: SecurityFinding = {
      fingerprint: 'r4-conflict-old',
      engine: 'opengrep',
      check: 'sast',
      severity: 'high',
      relevance: 'applicable',
      root: alphaRoot,
      path: 'src/old_auth.go',
      line: 2,
      end_line: 2,
      rule: 'R4-CONFLICT',
      title: 'Competing review item',
      description: 'Synthetic conflict test item.',
      fix: '',
    };
    const currentFinding: SecurityFinding = {
      ...priorFinding,
      fingerprint: 'r4-conflict-new',
      path: 'src/renamed_auth.go',
    };

    const sumPrior = makeSummary('scan-r4c-prior', '2026-12-13T09:00:00Z', [alphaRoot], 1);
    const sumCurrent = makeSummary('scan-r4c-current', '2026-12-14T09:00:00Z', [alphaRoot], 1);
    const detailPrior = makeDetail(sumPrior, [priorFinding], {
      suppressions: { 'r4-conflict-old': 'Earlier suppression' },
    });

    await page.route(`**/api/v1/ide/projects/${encodeURIComponent(PROJECT_ID)}/security**`, async (route) => {
      const req = route.request();
      const url = req.url();
      if (url.includes('/dast')) {
        await route.fulfill({ json: { candidates: [], confirmed: null, scheduled_active: null } });
        return;
      }
      if (url.includes('/review-history')) {
        await route.fulfill({ json: { outcome: null, latest_event: 0, current: null, events: [], next_before: null } satisfies ReviewHistory });
        return;
      }
      if (url.includes('/manage') && req.method() === 'POST') {
        posted.push(req.postDataJSON() as Record<string, unknown>);
        conflicted = true;
        await route.fulfill({
          status: 409,
          json: { code: 'conflict', message: 'A pull request is already linked. Refresh this report before updating it.' },
        });
        return;
      }
      if (url.includes('/scans/scan-r4c-prior')) {
        await route.fulfill({ json: detailPrior });
        return;
      }
      const detailCurrent = makeDetail(sumCurrent, [currentFinding], conflicted
        ? { in_progress: { 'r4-conflict-new': { repo_id: 'alpha-service', number: 99 } } }
        : {});
      if (url.includes('/scans/scan-r4c-current')) {
        await route.fulfill({ json: detailCurrent });
        return;
      }
      const overview: ProjectScans = {
        settings: emptySettings(),
        schedule: null,
        engine: null,
        opengrep: null,
        nuclei: null,
        roots: [alphaRoot],
        scans: [sumCurrent, sumPrior],
        baseline: null,
        latest_detail: detailCurrent,
      };
      await route.fulfill({ json: overview });
    });

    await openProjectSecurity(page, alphaRoot);
    await page.getByRole('button', { name: 'More actions', exact: true }).first().click();
    await page.getByText('Review continuity…', { exact: true }).click();
    const contDialog = page.getByRole('dialog', { name: 'Review continuity' });
    await expect(contDialog.getByTestId('continuity-uncertain_carryover')).toHaveCount(1);

    await contDialog.getByRole('button', { name: 'Confirm carryover' }).click();
    await expect(contDialog).toContainText('A pull request is already linked. Refresh this report before updating it.');
    // Refreshed state shows the competing PR #99 rather than overwriting it
    await expect(contDialog).toContainText('In progress · PR #99');
    await expect(contDialog.getByTestId('continuity-confirmed')).toHaveCount(0);
    expect(posted).toHaveLength(1);
    expect(posted[0]).toMatchObject({
      action: 'review_finding',
      scan_id: 'scan-r4c-current',
      fingerprint: 'r4-conflict-new',
      previous: null,
    });

    await taskEvidence(page, 'r4-conflict-preserved', true);
    await contDialog.getByRole('button', { name: 'Close' }).click();
    await expectNoHorizontalOverflow(page);
    expect(errors, errors.join('\n')).toEqual([]);
  });
});
