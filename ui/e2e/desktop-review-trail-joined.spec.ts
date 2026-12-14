// I9-205 joined review trail: one finding linked to a Jira issue, a Jenkins
// build and a Git PR, all mocked locally. The trail shows all three with their
// states; when one source is forbidden (403) or unavailable, the other two
// still render and the failed one shows a plain unavailable line with none of
// its data. Read-only: no writes, and no request leaves the loopback host.
import { expect, test, type Page, type Route } from '@playwright/test';
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type {
  CreateIssueResp,
  IssueAccount,
  IssueDetail,
  IssueFollowUp,
  ProjectScans,
  SecurityFinding,
  SecurityScanDetail,
  SecurityScanSummary,
} from '../src/lib/api/types';
import { expectNoHorizontalOverflow } from './helpers';
import { apiCtx } from './seed';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block', viewport: { width: 1280, height: 800 } });

const RUN = `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 6)}`;
const PROJECT_ID = `i9j-${RUN}`;
const PROJECT_NAME = `I9 Joined ${RUN}`;
const ACCOUNT = 'jira-i9j';
const CONTROLLER = 'jk-i9j';
const JOB = 'team/joined-svc/main';
const ISSUE_KEY = 'SEC-12';
const PR_REPO = 'i9j-unreadable-repo';
const PR_NUMBER = 7;
const SCAN = 'scan-i9j';
// Sentinels carried only in forbidden/unavailable responses: none may render.
const LEAKS = ['LEAK-STATUS-Done', 'LEAK-SUMMARY', 'LEAK-ASSIGNEE', '#999', 'LEAK-JOB-NAME'];

type Mode = 'ok' | 'forbidden' | 'unavailable';
interface Modes { jira: Mode; jenkins: Mode }

function finding(root: string): SecurityFinding {
  return {
    fingerprint: 'i9j-linked-fp',
    engine: 'opengrep',
    check: 'sast',
    severity: 'high',
    relevance: 'applicable',
    root,
    path: 'src/sample.ts',
    line: 1,
    end_line: 1,
    rule: 'JOINED-RULE-01',
    title: 'Joined trail record',
    description: 'Local synthetic joined record.',
    fix: '',
  };
}

function summary(root: string): SecurityScanSummary {
  const at = '2026-12-14T09:00:00Z';
  return {
    id: SCAN, status: 'completed', trigger: 'manual', created_at: at, started_at: at, finished_at: at,
    count: 1, truncated: false, engine: null, metrics: null, error: null, skipped: [], scanned_roots: [root],
    engines: [{ name: 'opengrep', mode: 'full', metrics: { wall_ms: 80, peak_cpu_percent: 5, peak_rss_bytes: 32 * 1024 * 1024 },
      version: { version: '1.0.0', updated_at: at, checked_at: at } }],
  };
}

/** Whether the PR link is saved yet: the same fingerprint before and after. */
const prLink = { saved: false };

function detail(root: string): SecurityScanDetail {
  return {
    scan: summary(root),
    findings: [finding(root)],
    truncated: false,
    annotations: {
      suppressions: {}, false_positives: [], outcomes: {}, existing: [], baseline: [],
      in_progress: prLink.saved ? { 'i9j-linked-fp': { repo_id: PR_REPO, number: PR_NUMBER } } : {},
    },
  };
}

const failure = (mode: Mode) => mode === 'forbidden'
  ? { status: 403, json: { code: 'forbidden', message: 'forbidden', status: 'LEAK-STATUS-Done', summary: 'LEAK-SUMMARY', assignee: 'LEAK-ASSIGNEE', builds: [{ number: 999 }], name: 'LEAK-JOB-NAME' } }
  : { status: 503, json: { code: 'unavailable', message: 'service unavailable', status: 'LEAK-STATUS-Done', summary: 'LEAK-SUMMARY', builds: [{ number: 999 }] } };

/** Every mocked source, a write log and an external-traffic log. */
async function mockTrail(page: Page, root: string, modes: Modes) {
  const writes: string[] = [];
  const external: string[] = [];
  const issueReads: string[] = [];
  // Registered first so it runs last: anything not loopback is refused and logged.
  await page.route('**/*', (route: Route) => {
    const url = new URL(route.request().url());
    if (url.hostname !== '127.0.0.1' && url.hostname !== 'localhost') {
      external.push(route.request().method() + ' ' + url.origin);
      return route.abort();
    }
    return route.fallback();
  });
  page.on('request', (req) => {
    if (req.method() !== 'GET' && /\/api\/v1\/(issue|jenkins|git|ide\/projects\/[^/]+\/security)/.test(req.url())) {
      writes.push(req.method() + ' ' + req.url());
    }
  });
  await page.route(`**/api/v1/ide/projects/${encodeURIComponent(PROJECT_ID)}/security**`, async (route) => {
    if (route.request().method() !== 'GET') return route.abort();
    const url = route.request().url();
    if (url.includes('/dast')) return route.fulfill({ json: { candidates: [], confirmed: null, scheduled_active: null } });
    if (url.includes('/scans/' + SCAN)) return route.fulfill({ json: detail(root) });
    const overview: ProjectScans = {
      settings: { checks: ['sast'], excludes: [], include_tests: true, excluded_roots: [], root_excludes: {}, parallelism: 2, memory_mib: 1024, timeout_secs: 60 },
      schedule: null, engine: null, opengrep: null, nuclei: null, roots: [root], scans: [summary(root)], baseline: null, latest_detail: detail(root),
    };
    return route.fulfill({ json: overview });
  });
  const account: IssueAccount = {
    id: ACCOUNT, user_id: 'u-i9j', provider: 'jira', label: 'Joined Jira', email: 'reviewer@example.invalid',
    base_url: 'https://jira.example.invalid', token_expires_at: null, created_at: '2026-12-14T08:00:00Z',
  };
  await page.route('**/api/v1/issue/accounts', (route) => route.fulfill({ json: [account] }));
  await page.route(`**/api/v1/issue/${ACCOUNT}/**`, (route) => {
    const req = route.request();
    if (req.method() !== 'GET') return route.abort();
    const url = new URL(req.url());
    issueReads.push(url.pathname);
    if (url.pathname.endsWith('/issues')) {
      // The saved local receipt: the link itself, never the issue's content.
      expect(url.searchParams.get('follow_up_id')).toMatch(/^[a-f0-9]{64}$/);
      const linked: IssueFollowUp = { status: 'linked', issue: { key: ISSUE_KEY, url: 'https://jira.example.invalid/browse/' + ISSUE_KEY } as CreateIssueResp };
      return route.fulfill({ json: linked });
    }
    if (url.pathname.endsWith('/' + ISSUE_KEY)) {
      if (modes.jira !== 'ok') return route.fulfill(failure(modes.jira));
      const issue: IssueDetail = { key: ISSUE_KEY, summary: 'Joined issue', status: 'In Review', issue_type: 'Task',
        url: 'https://jira.example.invalid/browse/' + ISSUE_KEY, description: null, assignee: null };
      return route.fulfill({ json: issue });
    }
    return route.fulfill({ status: 404, json: { code: 'not_found', message: 'not found' } });
  });
  await page.route('**/api/v1/jenkins/controllers', (route) => route.fulfill({
    json: [{ id: CONTROLLER, name: 'Joined CI', url: 'https://ci.example.invalid', username: 'ci', has_token: true,
      environment: 'dev', allow_private: false }],
  }));
  await page.route(`**/api/v1/jenkins/controllers/${CONTROLLER}/**`, (route) => {
    if (route.request().method() !== 'GET') return route.abort();
    if (modes.jenkins !== 'ok') return route.fulfill(failure(modes.jenkins));
    return route.fulfill({ json: { builds: [
      { number: 43, building: true, result: null, timestamp: Date.parse('2026-12-14T08:40:00Z'), duration_ms: 0 },
      { number: 42, building: false, result: 'FAILURE', timestamp: Date.parse('2026-12-14T08:30:00Z'), duration_ms: 12_000 },
    ] } });
  });
  return { writes, external, issueReads };
}

async function findGroup(page: Page) {
  const panel = page.getByTestId('ide-security-page');
  await expect(panel).toBeVisible({ timeout: 20_000 });
  const toggle = panel.getByRole('button', { name: 'Include reviewed findings' });
  if (await toggle.isVisible({ timeout: 3_000 }).catch(() => false)) await toggle.click();
  const group = panel.getByTestId('security-finding-group').filter({ hasText: 'Joined trail record' });
  await expect(group).toHaveCount(1, { timeout: 15_000 });
  const show = group.getByRole('button', { name: 'Show details' });
  if (await show.count()) await show.first().click();
  return { panel, group };
}

async function openSecurity(page: Page, root: string) {
  const { ctx, base } = await apiCtx();
  let workspaceId = '';
  try {
    const created = await ctx.post(`${base}/api/v1/workspaces`, { data: { name: `I9J ws ${RUN}`, root_path: root } });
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
  // A cold or shared Vite dev server can answer "504 Outdated Optimize Dep"
  // while it re-bundles, leaving a blank page: reload until the shell renders.
  const switcher = page.getByTestId('ide-target-switcher');
  for (let attempt = 0; attempt < 3; attempt++) {
    if (attempt === 0) await page.goto('/#/ide');
    else await page.reload();
    if (await switcher.isVisible({ timeout: 25_000 }).catch(() => false)) break;
    await switcher.waitFor({ state: 'visible', timeout: 25_000 }).catch(() => undefined);
    if (await switcher.isVisible()) break;
  }
  await expect(switcher).toBeVisible({ timeout: 25_000 });
  const adopted = await expect(switcher).toContainText(PROJECT_NAME, { timeout: 10_000 }).then(() => true, () => false);
  if (!adopted) {
    await switcher.click();
    await page.getByTestId('ide-named-project-option').filter({ hasText: PROJECT_NAME }).first().click({ timeout: 15_000 });
  }
  await expect(switcher).toContainText(PROJECT_NAME, { timeout: 20_000 });
  await page.getByRole('button', { name: 'Security', exact: true }).click();
  return findGroup(page);
}

/**
 * One finding, three legs. Jira and Jenkins are read through "Follow up…" while
 * the finding is open; then the PR link is saved on the same fingerprint and
 * the report re-read. (Today a PR-linked finding hides "Follow up…", because
 * reviewState() turns the link into a suppression reason: see verification.md.)
 */
async function readTrail(page: Page, modes: Modes, info: { annotations: { type: string; description?: string }[] }) {
  prLink.saved = false;
  const first = await openSecurity(page, root);
  await first.group.getByRole('button', { name: 'Follow up…' }).first().click();
  const modal = page.getByRole('dialog', { name: 'Follow up on finding' });
  await expect(modal).toBeVisible({ timeout: 15_000 });

  // Jira leg: the saved receipt, then an explicit read of the issue's status.
  await modal.getByRole('button', { name: 'Jira issue' }).click();
  await expect(modal.getByText(`Linked ${ISSUE_KEY}`, { exact: true })).toBeVisible({ timeout: 15_000 });
  await modal.getByRole('button', { name: 'Check issue status' }).click();
  if (modes.jira === 'ok') {
    await expect(modal).toContainText('Jira status · In Review', { timeout: 15_000 });
  } else if (modes.jira === 'forbidden') {
    await expect(modal).toContainText('Jira issue unavailable. It may have moved, been deleted or require different permissions. The saved link is unchanged.', { timeout: 15_000 });
    await expect(modal).not.toContainText('Jira status ·');
  } else {
    await expect(modal).toContainText('Couldn’t check the issue. Try again when Jira is available. The saved link is unchanged.', { timeout: 15_000 });
    await expect(modal).not.toContainText('Jira status ·');
  }
  const jiraText = (await modal.textContent()) ?? '';
  if (modes.jira !== 'ok') await taskEvidence(page, `i9-205-joined-jira-${modes.jira}`, true);

  // Jenkins leg: same modal; the Jira receipt pane is replaced by the build pane.
  await modal.getByRole('button', { name: 'Add Jenkins build' }).click();
  await modal.getByLabel('Job path').fill(JOB);
  await modal.getByRole('button', { name: 'Look up builds' }).click();
  if (modes.jenkins === 'ok') {
    await expect(modal.getByRole('button', { name: /^Add #42 · FAILURE/ })).toBeVisible({ timeout: 15_000 });
    await expect(modal.getByRole('button', { name: /^Add #43 · Running/ })).toBeVisible();
    await expect(modal).toContainText('No logs or artifacts are included.');
  } else if (modes.jenkins === 'forbidden') {
    await expect(modal).toContainText('You don’t have access to this.', { timeout: 15_000 });
    await expect(modal.getByRole('button', { name: /^Add #/ })).toHaveCount(0);
  } else {
    await expect(modal).toContainText('service unavailable', { timeout: 15_000 });
    await expect(modal.getByRole('button', { name: /^Add #/ })).toHaveCount(0);
  }
  const jenkinsText = (await modal.textContent()) ?? '';
  if (modes.jenkins !== 'ok') await taskEvidence(page, `i9-205-joined-jenkins-${modes.jenkins}`, true);

  // Nothing was added to the draft, so it closes without a discard prompt.
  await page.keyboard.press('Escape');
  const discard = page.getByRole('dialog', { name: /Discard/ });
  if (await discard.isVisible({ timeout: 2_000 }).catch(() => false)) await discard.getByRole('button', { name: 'Discard' }).click();
  await expect(modal).toBeHidden({ timeout: 10_000 });

  // PR leg: the same fingerprint now carries the saved PR link.
  // Leaving and re-entering Security remounts the page, which re-reads the report.
  prLink.saved = true;
  await page.getByRole('button', { name: 'Back to IDE' }).click();
  await expect(page.getByTestId('ide-security-page')).toBeHidden({ timeout: 15_000 });
  await page.getByRole('button', { name: 'Security', exact: true }).click({ timeout: 20_000 });
  const { group } = await findGroup(page);
  await expect(group.getByTestId('occurrence-status').first()).toContainText('In progress');
  await expect(group.getByRole('button', { name: `In progress · PR #${PR_NUMBER}` })).toBeVisible();
  const followUps = await group.getByRole('button', { name: 'Follow up…' }).count();
  info.annotations.push({ type: 'gap', description: `PR-linked finding offers Follow up…: ${followUps > 0}` });
  return { group, jiraText, jenkinsText };
}

let base = '';
let root = '';

test.describe('I9-205 joined build, issue and PR trail (mocked, read-only, offline)', () => {
  test.describe.configure({ mode: 'serial' });

  test.beforeAll(async () => {
    base = realpathSync(mkdtempSync(join(tmpdir(), 'otto-e2e-i9j-')));
    root = join(base, 'joined-svc');
    mkdirSync(join(root, 'src'), { recursive: true });
    writeFileSync(join(root, 'src', 'sample.ts'), 'export const joined = true;\n');
    const { ctx, base: api } = await apiCtx();
    try {
      const resp = await ctx.post(`${api}/api/v1/ide/projects`, {
        data: { id: PROJECT_ID, name: PROJECT_NAME, primary_root: root, folders: [root], pinned: true },
      });
      expect(resp.ok(), 'POST /api/v1/ide/projects').toBe(true);
    } finally {
      await ctx.dispose();
    }
  });

  test.afterAll(async () => {
    try {
      const { ctx, base: api } = await apiCtx();
      await ctx.delete(`${api}/api/v1/ide/projects/${encodeURIComponent(PROJECT_ID)}`);
      await ctx.dispose();
    } catch { /* best-effort */ }
    if (base) rmSync(base, { recursive: true, force: true });
  });

  test('all three linked sources render with their states, with no writes and no external traffic', async ({ page }, info) => {
    test.setTimeout(120_000);
    await taskTheme(page);
    const errors: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    const log = await mockTrail(page, root, { jira: 'ok', jenkins: 'ok' });
    const { group, jiraText, jenkinsText } = await readTrail(page, { jira: 'ok', jenkins: 'ok' }, info);
    expect(jiraText).toContain('Linked ' + ISSUE_KEY);
    expect(jiraText).toContain('Jira status · In Review');
    expect(jenkinsText).toMatch(/Add #42 · FAILURE/);
    await group.scrollIntoViewIfNeeded();
    await taskEvidence(page, 'i9-205-joined-all-available', true);
    // The read touched only the receipt and the issue itself.
    expect(log.issueReads.sort()).toEqual([`/api/v1/issue/${ACCOUNT}/${ISSUE_KEY}`, `/api/v1/issue/${ACCOUNT}/issues`]);
    await expectNoHorizontalOverflow(page);
    expect(log.writes, log.writes.join('\n')).toEqual([]);
    expect(log.external, log.external.join('\n')).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
    writeFileSync(info.outputPath('trail.json'), JSON.stringify({ modes: 'all-ok', ...log }, null, 2));
  });

  for (const [name, modes] of [
    ['Jira forbidden (403)', { jira: 'forbidden', jenkins: 'ok' }],
    ['Jira unavailable (503)', { jira: 'unavailable', jenkins: 'ok' }],
    ['Jenkins forbidden (403)', { jira: 'ok', jenkins: 'forbidden' }],
    ['Jenkins unavailable (503)', { jira: 'ok', jenkins: 'unavailable' }],
  ] as const) {
    test(`${name}: the other sources still render and the failed one shows no data`, async ({ page }, info) => {
      test.setTimeout(120_000);
      await taskTheme(page);
      const errors: string[] = [];
      page.on('pageerror', (e) => errors.push(e.message));
      const log = await mockTrail(page, root, modes);
      const { group, jiraText, jenkinsText } = await readTrail(page, modes, info);
      // The PR leg is untouched by either failure.
      await expect(group.getByRole('button', { name: `In progress · PR #${PR_NUMBER}` })).toBeVisible();
      for (const text of [jiraText, jenkinsText, (await page.locator('body').textContent()) ?? '']) {
        for (const leak of LEAKS) expect(text).not.toContain(leak);
      }
      expect(log.writes, log.writes.join('\n')).toEqual([]);
      expect(log.external, log.external.join('\n')).toEqual([]);
      expect(errors, errors.join('\n')).toEqual([]);
      writeFileSync(info.outputPath('trail.json'), JSON.stringify({ modes, ...log }, null, 2));
    });
  }

  test('unreadable PR destination shows no PR data while the Jira and Jenkins legs still render', async ({ page }, info) => {
    test.setTimeout(120_000);
    await taskTheme(page);
    const errors: string[] = [];
    page.on('pageerror', (e) => errors.push(e.message));
    const log = await mockTrail(page, root, { jira: 'ok', jenkins: 'ok' });
    const { group } = await readTrail(page, { jira: 'ok', jenkins: 'ok' }, info);

    await group.getByRole('button', { name: `In progress · PR #${PR_NUMBER}` }).click();
    await expect(page).toHaveURL(new RegExp(`#/git/${PR_REPO}/pr/${PR_NUMBER}`));
    await expect(page.getByText('Repository not found')).toBeVisible({ timeout: 15_000 });
    const destination = (await page.locator('#app-content').textContent()) ?? '';
    for (const leak of ['Joined trail record', 'JOINED-RULE-01', root, 'In Review', ISSUE_KEY]) expect(destination).not.toContain(leak);
    await taskEvidence(page, 'i9-205-joined-pr-unavailable', true);
    await page.getByRole('button', { name: 'Back to report' }).click();
    await expect(page.getByTestId('ide-security-page')).toBeVisible({ timeout: 20_000 });
    expect(log.writes, log.writes.join('\n')).toEqual([]);
    expect(log.external, log.external.join('\n')).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  });
});
