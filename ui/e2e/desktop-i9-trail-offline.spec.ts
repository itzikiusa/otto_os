// I9 read-only offline journey on local synthetic placeholder records only:
// covers unlinked & unavailable Jira / Jenkins / Git states in Follow up…,
// plus returning to the original project (with a second project present) from
// an unavailable linked PR without reselecting a project or exposing local details.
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
const ORIGIN_ID = `i9-origin-${RUN_TAG}`;
const ORIGIN_NAME = `I9 Origin ${RUN_TAG}`;
const OTHER_ID = `i9-other-${RUN_TAG}`;
const OTHER_NAME = `I9 Other ${RUN_TAG}`;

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

function makeSummary(id: string, createdAt: string, roots: string[], count: number): SecurityScanSummary {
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
        metrics: { wall_ms: 80, peak_cpu_percent: 5, peak_rss_bytes: 32 * 1024 * 1024 },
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

async function openProjectIde(page: Page, project: { id: string; root: string }, projectName: string): Promise<void> {
  const { ctx, base } = await apiCtx();
  let workspaceId = '';
  try {
    const created = await ctx.post(`${base}/api/v1/workspaces`, {
      data: { name: `I9 ws ${project.id.slice(-6)}`, root_path: project.root },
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

test.describe('I9 read-only offline journey (placeholder records, unavailable/unlinked destinations, origin project return)', () => {
  test.describe.configure({ mode: 'serial' });

  let baseDir = '';
  let originRoot = '';
  let otherRoot = '';

  test.beforeAll(async () => {
    baseDir = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-i9-')));
    originRoot = join(baseDir, 'origin-svc');
    otherRoot = join(baseDir, 'other-svc');
    for (const dir of [originRoot, otherRoot]) {
      mkdirSync(join(dir, 'src'), { recursive: true });
      writeFileSync(join(dir, 'src', 'sample.ts'), 'export const placeholder = true;\n');
    }

    const { ctx, base } = await apiCtx();
    for (const proj of [
      { id: ORIGIN_ID, name: ORIGIN_NAME, primary_root: originRoot, folders: [originRoot] },
      { id: OTHER_ID, name: OTHER_NAME, primary_root: otherRoot, folders: [otherRoot] },
    ]) {
      const resp = await ctx.post(`${base}/api/v1/ide/projects`, { data: { ...proj, pinned: true } });
      expect(resp.ok(), `POST /api/v1/ide/projects (${proj.id})`).toBe(true);
    }
    await ctx.dispose();
  });

  test.afterAll(async () => {
    try {
      const { ctx, base } = await apiCtx();
      for (const id of [ORIGIN_ID, OTHER_ID]) {
        await ctx.delete(`${base}/api/v1/ide/projects/${encodeURIComponent(id)}`);
      }
      await ctx.dispose();
    } catch { /* best-effort */ }
    if (baseDir) rmSync(baseDir, { recursive: true, force: true });
  });

  test('unlinked and unavailable Jira, Jenkins, and Git placeholder states preserve draft privacy and keep the original project active', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    const writes: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    page.on('request', (req) => {
      if (req.method() !== 'GET' && (req.url().includes('/issue/') || req.url().includes('/jenkins/') || req.url().includes('/security/'))) {
        writes.push(`${req.method()} ${req.url()}`);
      }
    });

    const unlinkedFinding: SecurityFinding = {
      fingerprint: 'i9-unlinked-fp',
      engine: 'opengrep',
      check: 'sast',
      severity: 'medium',
      relevance: 'applicable',
      root: originRoot,
      path: 'src/sample.ts',
      line: 1,
      end_line: 1,
      rule: 'PLACEHOLDER-RULE-01',
      title: 'Placeholder review item',
      description: 'Local synthetic description kept out of shared drafts.',
      fix: 'Review placeholder note.',
    };
    const sum = makeSummary('scan-i9-unlinked', '2026-12-14T09:00:00Z', [originRoot], 1);
    const detail = makeDetail(sum, [unlinkedFinding]);

    await page.route(`**/api/v1/ide/projects/${encodeURIComponent(ORIGIN_ID)}/security**`, async (route) => {
      const url = route.request().url();
      if (url.includes('/dast')) {
        await route.fulfill({ json: { candidates: [], confirmed: null, scheduled_active: null } });
        return;
      }
      if (url.includes('/scans/scan-i9-unlinked')) {
        await route.fulfill({ json: detail });
        return;
      }
      const overview: ProjectScans = {
        settings: makeSettings(),
        schedule: null,
        engine: null,
        opengrep: null,
        nuclei: null,
        roots: [originRoot],
        scans: [sum],
        baseline: null,
        latest_detail: detail,
      };
      await route.fulfill({ json: overview });
    });

    // Offline synthetic Jira states: (1) unlinked/empty -> (2) projects unavailable (503) -> (3) zero visible projects
    let jiraMode: 'unlinked' | 'unavailable' | 'empty_projects' = 'unlinked';
    await page.route('**/api/v1/issue/accounts', async (route) => {
      if (jiraMode === 'unlinked') {
        await route.fulfill({ json: [] });
        return;
      }
      await route.fulfill({
        json: [
          {
            id: 'jira-placeholder-1',
            provider: 'jira',
            label: 'Offline Placeholder Jira',
            base_url: 'https://placeholder.invalid',
            account_email: 'placeholder@example.invalid',
            created_at: '2026-12-14T08:00:00Z',
          },
        ],
      });
    });
    await page.route('**/api/v1/issue/jira-placeholder-1/issues**', route => {
      const req = route.request();
      if (req.method() !== 'GET') return route.abort();
      expect(new URL(req.url()).searchParams.get('follow_up_id')).toMatch(/^[a-f0-9]{64}$/);
      return route.fulfill({ json: { status: 'clear' } });
    });
    await page.route('**/api/v1/issue/projects**', async (route) => {
      if (jiraMode === 'unavailable') {
        await route.fulfill({ status: 503, json: { code: 'unavailable', message: 'Offline placeholder issue service unavailable.' } });
        return;
      }
      await route.fulfill({ json: { items: [], truncated: false } });
    });

    // Offline synthetic Jenkins states: (1) unlinked/empty -> (2) zero builds -> (3) synthetic build summary
    let jenkinsMode: 'unlinked' | 'no_builds' | 'build' = 'unlinked';
    await page.route('**/api/v1/jenkins/controllers', async (route) => {
      if (jenkinsMode === 'unlinked') {
        await route.fulfill({ json: [] });
        return;
      }
      await route.fulfill({
        json: [
          {
            id: 'jk-placeholder-1',
            name: 'Placeholder CI',
            base_url: 'https://ci.placeholder.invalid',
            workspace_id: null,
          },
        ],
      });
    });
    await page.route('**/api/v1/jenkins/controllers/jk-placeholder-1/job**', async (route) => {
      if (jenkinsMode === 'no_builds') {
        await route.fulfill({ json: { builds: [] } });
        return;
      }
      await route.fulfill({
        json: {
          builds: [
            {
              number: 42,
              building: false,
              result: 'SUCCESS',
              timestamp: Date.parse('2026-12-14T08:30:00Z'),
              duration_ms: 12_000,
            },
          ],
        },
      });
    });

    await openProjectIde(page, { id: ORIGIN_ID, root: originRoot }, ORIGIN_NAME);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    await expect(panel).toBeVisible({ timeout: 20_000 });

    const group = panel.getByTestId('security-finding-group');
    await expect(group).toHaveCount(1);
    await group.getByRole('button', { name: 'Follow up…' }).click();

    const modal = page.getByRole('dialog', { name: 'Follow up on finding' });
    await expect(modal).toBeVisible({ timeout: 15_000 });
    await expect(modal).toContainText('Source, local paths and scanner messages are omitted.');
    const desc = modal.getByLabel('Description');
    const initialDesc = await desc.inputValue();
    expect(initialDesc).not.toContain(originRoot);
    expect(initialDesc).not.toContain('Local synthetic description');

    // 1. Unlinked Jira -> unavailable Jira projects (Retry) -> zero visible projects
    const jiraBtn = modal.getByRole('button', { name: 'Jira issue' });
    await jiraBtn.click();
    await expect(modal).toContainText('Connect a Jira account in Settings to create issues.');

    jiraMode = 'unavailable';
    await jiraBtn.click();
    await jiraBtn.click();
    await expect(modal).toContainText('Offline placeholder issue service unavailable.');
    await expect(modal.getByRole('button', { name: 'Retry' })).toBeVisible();

    jiraMode = 'empty_projects';
    await modal.getByRole('button', { name: 'Retry' }).click();
    await expect(modal).toContainText('This account has no visible projects.');

    // 2. Unlinked Jenkins -> no recent builds -> offline synthetic build summary added to draft
    const jkBtn = modal.getByRole('button', { name: 'Add Jenkins build' });
    await jkBtn.click();
    await expect(modal).toContainText('Connect Jenkins in CI to add a build reference.');

    jenkinsMode = 'no_builds';
    await jkBtn.click();
    await jkBtn.click();
    await modal.getByLabel('Job path').fill('team/placeholder-svc/main');
    await modal.getByRole('button', { name: 'Look up builds' }).click();
    await expect(modal).toContainText('No recent builds for this job.');

    jenkinsMode = 'build';
    await modal.getByRole('button', { name: 'Look up builds' }).click();
    await expect(modal).toContainText('No logs or artifacts are included.');
    await modal.getByRole('button', { name: /Add #42 · SUCCESS/ }).click();
    await expect(desc).toHaveValue(/Jenkins · Placeholder CI · team\/placeholder-svc\/main #42 · SUCCESS/);

    // 3. Unlinked Git repository for this local folder
    await modal.getByRole('button', { name: 'Prepare pull request' }).click();
    await expect(modal).toContainText('Connect this exact folder to GitHub, GitLab or Bitbucket Cloud in this workspace’s Git view.');
    await taskEvidence(page, 'i9-unlinked-followup-states', true);

    // Close modal -> confirm discard -> still on ORIGIN_NAME (no reselection) and zero writes
    await page.keyboard.press('Escape');
    const discard = page.getByRole('dialog', { name: /Discard/ });
    if (await discard.isVisible({ timeout: 3000 }).catch(() => false)) {
      await discard.getByRole('button', { name: 'Discard' }).click();
    }
    await expect(modal).toBeHidden({ timeout: 10_000 });
    await expect(page.getByRole('banner')).toContainText(ORIGIN_NAME);
    await expect(page.getByRole('banner')).not.toContainText(OTHER_NAME);

    await expectNoHorizontalOverflow(page);
    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  });

  test('returning from an unavailable linked PR restores the original project and older report occurrence without switching to another project', async ({ page }) => {
    await taskTheme(page);
    const errors: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));

    const olderFinding: SecurityFinding = {
      fingerprint: 'i9-linked-older-fp',
      engine: 'opengrep',
      check: 'sast',
      severity: 'high',
      relevance: 'applicable',
      root: originRoot,
      path: 'src/sample.ts',
      line: 1,
      end_line: 1,
      rule: 'PLACEHOLDER-LINKED-02',
      title: 'Placeholder linked trail record',
      description: 'Synthetic linked record on older report.',
      fix: '',
    };
    const newerFinding: SecurityFinding = {
      ...olderFinding,
      fingerprint: 'i9-newer-fp',
      rule: 'PLACEHOLDER-NEWER-03',
      title: 'Placeholder newer open record',
    };

    const sumOlder = makeSummary('scan-i9-older', '2026-12-13T09:00:00Z', [originRoot], 1);
    const sumNewer = makeSummary('scan-i9-newer', '2026-12-14T09:00:00Z', [originRoot], 1);
    const detailOlder = makeDetail(sumOlder, [olderFinding], {
      in_progress: { 'i9-linked-older-fp': { repo_id: 'unavailable-placeholder-repo', number: 77 } },
    });
    const detailNewer = makeDetail(sumNewer, [newerFinding]);

    await page.route(`**/api/v1/ide/projects/${encodeURIComponent(ORIGIN_ID)}/security**`, async (route) => {
      const url = route.request().url();
      if (url.includes('/dast')) {
        await route.fulfill({ json: { candidates: [], confirmed: null, scheduled_active: null } });
        return;
      }
      if (url.includes('/scans/scan-i9-older')) {
        await route.fulfill({ json: detailOlder });
        return;
      }
      if (url.includes('/scans/scan-i9-newer')) {
        await route.fulfill({ json: detailNewer });
        return;
      }
      const overview: ProjectScans = {
        settings: makeSettings(),
        schedule: null,
        engine: null,
        opengrep: null,
        nuclei: null,
        roots: [originRoot],
        scans: [sumNewer, sumOlder],
        baseline: null,
        latest_detail: detailNewer,
      };
      await route.fulfill({ json: overview });
    });

    await openProjectIde(page, { id: ORIGIN_ID, root: originRoot }, ORIGIN_NAME);
    await page.getByRole('button', { name: 'Security', exact: true }).click();
    const panel = page.getByTestId('ide-security-page');
    await expect(panel).toBeVisible({ timeout: 20_000 });

    const picker = panel.getByLabel('Report', { exact: true });
    await picker.selectOption('scan-i9-older');
    await expect(panel).toContainText('1 in progress');
    await panel.getByRole('button', { name: 'Include reviewed findings' }).click();

    const linkedGroup = panel.getByTestId('security-finding-group').filter({ hasText: 'Placeholder linked trail record' });
    await expect(linkedGroup).toHaveCount(1);
    await linkedGroup.getByRole('button', { name: 'In progress · PR #77' }).click();

    // Unavailable PR destination: shows Repository not found + Back to report without leaking finding details
    await expect(page).toHaveURL(/#\/git\/unavailable-placeholder-repo\/pr\/77/);
    await expect(page.getByText('Repository not found')).toBeVisible({ timeout: 15_000 });
    const backBtn = page.getByRole('button', { name: 'Back to report' });
    await expect(backBtn).toBeVisible();
    const destText = (await page.locator('#app-content').textContent()) ?? '';
    for (const leak of ['Placeholder linked trail record', 'PLACEHOLDER-LINKED-02', originRoot]) {
      expect(destText).not.toContain(leak);
    }
    await taskEvidence(page, 'i9-unavailable-pr-backlink', true);

    // Click "Back to report" -> returns to ORIGIN_NAME (not OTHER_NAME) and older report + occurrence focused
    await backBtn.click();
    await expect(panel).toBeVisible({ timeout: 20_000 });
    await expect(page).toHaveURL(/#\/ide\/security$/);
    await expect(page.getByRole('banner')).toContainText(ORIGIN_NAME);
    await expect(page.getByRole('banner')).not.toContainText(OTHER_NAME);
    await expect(picker).toHaveValue('scan-i9-older');
    const restored = panel.getByTestId('security-finding-group').filter({ hasText: 'Placeholder linked trail record' });
    await expect(restored).toHaveCount(1);
    await expect(restored).toBeInViewport();
    await expect(restored.locator(':focus')).toHaveCount(1, { timeout: 10_000 });

    // Confirm IDE project switcher itself is still pinned to ORIGIN_NAME (no reselection)
    await page.getByRole('button', { name: 'Back to IDE' }).click();
    await expect(page.getByTestId('ide-target-switcher')).toContainText(ORIGIN_NAME, { timeout: 15_000 });

    await expectNoHorizontalOverflow(page);
    expect(errors, errors.join('\n')).toEqual([]);
  });
});
