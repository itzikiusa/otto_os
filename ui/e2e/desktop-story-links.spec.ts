// E1/E2 story → development links on the isolated daemon with synthetic
// fixtures only: two local throwaway repositories named alike in two
// workspaces, a mocked Jira story and dev status, mocked forge reads. Nothing
// is created, sent or published; Jira and git are never written.
import { expect, test, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { apiCtx, seedWorkspace, tempDir } from './seed';
import { taskEvidence, taskTheme } from './task-evidence';

test.beforeEach(async ({ page }) => taskTheme(page));

function localRepo(prefix: string): string {
  const root = tempDir(prefix);
  const git = (...a: string[]) => execFileSync('git', ['-C', root, ...a], { encoding: 'utf8' });
  git('init', '-q', '-b', 'main');
  git('-c', 'user.name=Test', '-c', 'user.email=test@otto.local', '-c', 'commit.gpgsign=false', 'commit', '--allow-empty', '-qm', 'Fixture');
  return root;
}

// Reloading while the app still prefetches routes cancels those imports, and
// WebKit reports that as a page error on the page being left: settle first.
async function reload(page: Page) {
  await page.waitForLoadState('networkidle');
  await page.reload();
}

async function openLinks(page: Page, story: string, key: string, label: string | RegExp) {
  if (page.url().includes('#/')) await page.evaluate((id) => { location.hash = '#/product/' + id; }, story);
  else await page.goto('/#/product/' + story);
  await expect(page.getByText(key, { exact: true }).first()).toBeVisible({ timeout: 20_000 });
  const open = page.getByTestId('story-dev-open');
  await expect(async () => {
    if (!await open.isVisible()) await page.getByRole('button', { name: /^Development/ }).click({ timeout: 2000 });
    await expect(open).toBeVisible({ timeout: 3000 });
  }).toPass({ timeout: 20_000 });
  await expect(open).toHaveText(label);
  await open.click();
  await expect(page.getByTestId('sl')).toHaveAttribute('data-story', story);
}

test('story links: same-named repositories never exchange links, corrections survive reload, workspace and story switches; no branch = draft only', async ({ page }) => {
  test.setTimeout(150_000);
  const { ctx, base } = await apiCtx();
  const wa = await seedWorkspace(ctx, base, 'Team A');
  const wb = await seedWorkspace(ctx, base, 'Team B');
  const rootA = localRepo('otto-sl-a-'), rootB = localRepo('otto-sl-b-');
  const reg = async (w: string, path: string) => {
    const r = await ctx.post(base + '/api/v1/workspaces/' + w + '/repos', { data: { path, name: 'billing' } });
    expect(r.ok(), await r.text()).toBeTruthy();
    return r.json();
  };
  const A = { ...(await reg(wa, rootA)), remote_url: 'git@example.invalid:team-a/billing.git', forge: 'github' };
  const B = { ...(await reg(wb, rootB)), remote_url: 'https://example.invalid/team-b/billing.git', forge: 'github' };
  const mk = async (title: string) => (await (await ctx.post(base + '/api/v1/workspaces/' + wa + '/product/drafts', { data: { title } })).json());
  const d1 = await mk('Disputed billing'), d2 = await mk('Refund export');
  await ctx.dispose();
  let hideA = false;
  const visible = () => (hideA ? [B] : [A, B]);
  await page.route('**/api/v1/git/repos', (r) => r.fulfill({ json: visible() }));
  await page.route('**/workspaces/*/repos', (r) => {
    const w = new URL(r.request().url()).pathname.split('/').at(-2);
    return r.request().method() === 'GET' ? r.fulfill({ json: visible().filter((x) => x.workspace_id === w) }) : r.continue();
  });
  await page.route('**/repos/*/fetch', (r) => r.fulfill({ json: {} }));
  const jira = (d: { story: Record<string, unknown> }, key: string) => ({ ...d, story: { ...d.story, source_kind: 'jira', account_id: 'fx', source_key: key } });
  await page.route('**/product/stories/' + d1.story.id, (r) => r.fulfill({ json: jira(d1, 'BILL-432') }));
  await page.route('**/product/stories/' + d2.story.id, (r) => r.fulfill({ json: jira(d2, 'BILL-500') }));
  for (const [key, summary] of [['BILL-432', 'Disputed billing'], ['BILL-500', 'Refund export']]) {
    await page.route('**/issue/fx/' + key + '/full', (r) => r.fulfill({ json: { key, id: key, status: 'In review', issue_type: 'Story', summary, url: '', description_md: 'Synthetic.', priority: 'High', labels: [], fields: [], comments: [], history: [], attachments: [], links: [] } }));
    await page.route('**/issue/fx/' + key + '/editmeta', (r) => r.fulfill({ json: [] }));
  }
  await page.route('**/issue/fx/BILL-432/devstatus**', (r) => r.fulfill({ json: {
    branches: [
      { name: 'feature/BILL-432', repo: 'billing', url: 'https://example.invalid/team-b/billing/tree/feature/BILL-432' },
      { name: 'fix/BILL-432-tax', repo: 'billing', url: 'https://elsewhere.invalid/mirror/billing/tree/fix/BILL-432-tax' },
    ],
    commits: [],
    pull_requests: [{ id: '1', name: 'feature/BILL-432 invoice', url: 'https://example.invalid/team-b/billing/pull/42', status: 'OPEN', repo: 'billing', last_update: d1.story.created_at }],
  } }));
  await page.route('**/issue/fx/BILL-500/devstatus**', (r) => r.fulfill({ json: { branches: [], commits: [], pull_requests: [] } }));
  const pr = { number: 42, title: 'Correct invoice count', state: 'open', author: 'Test', source_branch: 'feature/BILL-432', target_branch: 'main', url: '', updated_at: d1.story.created_at, draft: false, head_sha: 'abc', description_md: '', approved_by: [], reviewers: [], mergeable: true, comments: [] };
  await page.route('**/repos/' + B.id + '/prs**', (r) => {
    const p = new URL(r.request().url()).pathname;
    if (p.endsWith('/prs')) return r.fulfill({ json: { items: [pr], has_more: false, page: 1, per_page: 50 } });
    if (p.endsWith('/42')) return r.fulfill({ json: pr });
    if (p.endsWith('/checks')) return r.fulfill({ json: { checks: [], ci: { total: 0, failed: 0, state: 'none' } } });
    if (p.endsWith('/diff')) return r.fulfill({ json: { files: [] } });
    return r.fulfill({ json: [] });
  });
  await page.addInitScript((w) => {
    if (!sessionStorage.getItem('e2e-ws-set')) { localStorage.setItem('otto_workspace', w); sessionStorage.setItem('e2e-ws-set', '1'); }
    localStorage.setItem('otto_git_auto_fetch', JSON.stringify({ enabled: false }));
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_orch_fallback', '0');
  }, wa);
  const writes: string[] = [];
  page.on('request', (q) => {
    if (q.method() !== 'GET' && /\/(?:prs|checkout|merge|branches|worktrees|sessions|product\/stories|issue)\b/.test(q.url())) writes.push(q.method() + ' ' + q.url());
  });
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message + ' @ ' + page.url()));
  const row = (branch: string) => page.locator('[data-testid="sl-row"][data-branch="' + branch + '"]');
  const s1 = d1.story.id, s2 = d2.story.id;

  // 1. Remote match is exact; a name-only match needs a choice.
  await openLinks(page, s1, 'BILL-432', 'Open in Otto…');
  await expect(row('feature/BILL-432')).toHaveAttribute('data-state', 'matched');
  await expect(row('feature/BILL-432').getByTestId('sl-repo')).toContainText('Team B · ' + B.path);
  await expect(row('feature/BILL-432').getByTestId('sl-repo')).not.toContainText(A.path);
  const tax = row('fix/BILL-432-tax');
  await expect(tax).toHaveAttribute('data-state', 'choose');
  await expect(tax.getByTestId('sl-why')).toHaveText('2 repositories are named “billing” — pick the right one.');
  await expect(tax.getByTestId('sl-open-branch')).toHaveCount(0);
  await tax.getByTestId('sl-choose').click();
  await tax.getByTestId('sl-pick').selectOption(A.id);
  await tax.getByTestId('sl-pick-save').click();
  await expect(tax).toHaveAttribute('data-state', 'picked');
  await expect(tax.getByTestId('sl-repo')).toContainText('Team A · ' + A.path);
  await expect(page.getByTestId('sl-notice')).toContainText('Linked fix/BILL-432-tax to billing in Team A');
  await taskEvidence(page, 'story-links', true);

  // 2. Story switch: the dialog closes; the other story has no branch → draft only, its own values.
  await page.evaluate((id) => { location.hash = '#/product/' + id; }, s2);
  await expect(page.getByTestId('sl')).toHaveCount(0);
  await openLinks(page, s2, 'BILL-500', 'Start a draft…');
  await expect(page.getByTestId('sl-row')).toHaveCount(0);
  await expect(page.getByTestId('sl-draft')).toContainText('No branch yet — draft only');
  await expect(page.getByTestId('sl-draft-branch')).toHaveValue('feature/BILL-500-refund-export');
  await expect(page.getByTestId('sl-draft-prompt')).toHaveValue(/^Work on BILL-500 — Refund export\./);
  await page.getByTestId('sl-draft-branch').fill('feature/BILL-500-csv');
  await page.getByTestId('sl-copy-branch').click();
  await expect(page.getByTestId('sl-notice').or(page.getByTestId('sl-error'))).toContainText(/Copied the branch name\. Nothing was created or sent\.|Couldn’t copy the branch name/);
  await taskEvidence(page, 'story-draft', true);
  // Reopening for the first story while this one is open replaces it, with story 1's corrections.
  await page.evaluate((id) => { location.hash = '#/product/' + id; }, s1);
  await expect(page.getByTestId('sl')).toHaveCount(0);
  await openLinks(page, s1, 'BILL-432', 'Open in Otto…');
  await expect(page.getByTestId('sl-draft')).toHaveCount(0);
  await expect(tax).toHaveAttribute('data-state', 'picked');

  // 3. Reload keeps the correction.
  await reload(page);
  await openLinks(page, s1, 'BILL-432', 'Open in Otto…');
  await expect(tax).toHaveAttribute('data-state', 'picked');
  await expect(tax.getByTestId('sl-repo')).toContainText(A.path);

  // 4. Open the PR: Team B is preselected, the review opens, Back returns to the story.
  await row('feature/BILL-432').getByTestId('sl-open-pr').click();
  await expect(page).toHaveURL(/#\/git/);
  await expect(page.getByRole('heading', { name: 'Correct invoice count', exact: true })).toBeVisible({ timeout: 20_000 });
  expect(await page.evaluate(() => localStorage.getItem('otto_workspace'))).toBe(wb);
  await taskEvidence(page, 'story-pr-team-b', true);
  await page.goBack();
  await expect(page).toHaveURL(new RegExp('/product/' + s1 + '$'));
  // 5. In the other workspace the correction is still there and still points at Team A.
  await openLinks(page, s1, 'BILL-432', 'Open in Otto…');
  await expect(tax).toHaveAttribute('data-state', 'picked');
  await expect(tax.getByTestId('sl-repo')).toContainText('Team A · ' + A.path);

  // 6. Lost access: the picked repository is no longer visible → lost, never re-matched to B.
  hideA = true;
  await reload(page);
  await openLinks(page, s1, 'BILL-432', 'Open in Otto…');
  await expect(tax).toHaveAttribute('data-state', 'lost');
  await expect(tax.getByTestId('sl-why')).toContainText('gone, moved or no longer visible');
  await expect(tax.getByTestId('sl-repo')).toHaveCount(0);
  hideA = false;
  // 7. Remove survives reload; Restore brings back the choice.
  await reload(page);
  await openLinks(page, s1, 'BILL-432', 'Open in Otto…');
  await tax.getByTestId('sl-remove').click();
  await expect(tax).toHaveAttribute('data-state', 'removed');
  await reload(page);
  await openLinks(page, s1, 'BILL-432', 'Open in Otto…');
  await expect(tax).toHaveAttribute('data-state', 'removed');
  await tax.getByTestId('sl-restore').click();
  await expect(tax).toHaveAttribute('data-state', 'choose');

  expect(writes).toEqual([]);
  expect(errors).toEqual([]);
  for (const root of [rootA, rootB]) expect(execFileSync('git', ['-C', root, 'branch', '--list'], { encoding: 'utf8' }).trim()).toBe('* main');
});
