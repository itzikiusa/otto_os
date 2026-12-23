import { expect, test, type Page } from './productTest';
import { apiCtx, seedWorkspace } from './seed';
import { expectNoHorizontalOverflow } from './helpers';
import { taskEvidence, taskTheme } from './task-evidence';

async function prepare(page: Page, workspace: string) {
  await taskTheme(page);
  await page.addInitScript((wsId) => {
    localStorage.setItem('otto_workspace', wsId);
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_rail_expanded', '1');
  }, workspace);
}

test('X1/X2: lazy timeline deduplicates notices, isolates workspaces, and filters by task, repo, person and agent', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const wsA = await seedWorkspace(ctx, base, 'Timeline Alpha');
  const wsB = await seedWorkspace(ctx, base, 'Timeline Beta');
  const user = (await (await ctx.get(base + '/api/v1/auth/me')).json()).user.id as string;
  await ctx.dispose();
  await prepare(page, wsA);

  const now = Date.now();
  const iso = (minsAgo: number) => new Date(now - minsAgo * 60_000).toISOString();
  const timelineFetches: string[] = [];
  page.on('request', (r) => {
    if (r.url().includes('/api/v1/repos/') && r.url().includes('/log?')) timelineFetches.push(r.url());
  });

  await page.addInitScript(({ userId, wsId }) => {
    localStorage.setItem('otto.tasks.v1.' + JSON.stringify([userId, wsId]), JSON.stringify([
      {
        id: 't1',
        name: 'Checkout rounding',
        links: [
          { kind: 'git', repo: 'repo-a', path: '/tmp/checkout', tab: 'pr', ref: '17', label: 'PR #17', uid: 'u-pr17' },
          { kind: 'agents', id: 'sess-missing', label: 'Removed agent', uid: 'u-gone' },
        ],
      },
    ]));
  }, { userId: user, wsId: wsA });

  await page.route(`**/api/v1/workspaces/${wsA}/sessions*`, (r) => r.fulfill({
    json: [{ id: 'sess-a', workspace_id: wsA, created_by: user, title: 'Fix rounding agent', provider: 'claude', kind: 'agent', cwd: '/tmp/checkout', status: 'exited', created_at: iso(90), last_active_at: iso(30), meta: {} }],
  }));
  await page.route(`**/api/v1/workspaces/${wsA}/workflows`, (r) => r.fulfill({ json: [] }));
  await page.route(`**/api/v1/workspaces/${wsA}/repos`, (r) => r.fulfill({
    json: [{ id: 'repo-a', workspace_id: wsA, name: 'checkout', provider: 'github', git_account_id: 'acc1' }],
  }));
  await page.route('**/api/v1/git/accounts', (r) => r.fulfill({ json: [{ id: 'acc1', provider: 'github', label: 'gh' }] }));
  await page.route('**/api/v1/repos/repo-a/log*', (r) => r.fulfill({
    json: [{ sha: 'abc1234', short_sha: 'abc1234', author: 'Maya', date: iso(20), subject: 'Round cents half-even', parents: [], refs: [] }],
  }));
  await page.route('**/api/v1/repos/repo-a/prs*', (r) => r.fulfill({
    json: { items: [{ number: 17, title: 'Fix checkout rounding', state: 'merged', draft: false, author: 'Maya', updated_at: iso(10), source_branch: 'fix/rounding' }] },
  }));
  await page.route('**/api/v1/repos/repo-a/local-reviews', (r) => r.fulfill({ json: [] }));
  await page.route(/\/api\/v1\/notifications(\?.*)?$/, (r) => r.fulfill({
    json: [
      { id: 'n-pr-1', created_at: iso(11), read: false, kind: 'system', severity: 'info', title: 'Fix checkout rounding', body: 'Merged', source_key: 'review:pr:17', action: { type: 'open_route', route: 'git/repo-a/pr/17', workspace_id: wsA } },
      { id: 'n-pr-2', created_at: iso(10), read: false, kind: 'system', severity: 'info', title: 'Fix checkout rounding', body: 'Merged repeat', source_key: 'review:pr:17', action: { type: 'open_route', route: 'git/repo-a/pr/17', workspace_id: wsA } },
      { id: 'n-beta', created_at: iso(5), read: false, kind: 'system', severity: 'warn', title: 'Beta private event', body: 'Do not leak', source_key: 'automation:wf_hold:rb', action: { type: 'open_route', route: 'workflows/wb/runs/rb', workspace_id: wsB } },
    ],
  }));

  await page.goto('/#/home');
  await expect(page.getByTestId('work-timeline')).toHaveCount(0);
  expect(timelineFetches).toEqual([]);

  await page.getByTestId('home-timeline-toggle').click();
  const tl = page.getByTestId('work-timeline');
  await expect(tl).toBeVisible();
  // Repeated PR notices fold into one durable event
  await expect(tl.locator('[data-timeline-event="pr:repo-a:17"]')).toHaveCount(1);
  await expect(tl.locator('[data-timeline-event="commit:repo-a:abc1234"]')).toBeVisible();
  await expect(tl.locator('[data-timeline-event="session:sess-a"]')).toBeVisible();
  // Missing task target stays readable as Unavailable
  await expect(tl.locator('[data-timeline-event="task-link:[\\"agents\\",\\"sess-missing\\"]"]')).toContainText('Source unavailable');
  // Zero cross-workspace leakage
  await expect(tl).not.toContainText('Beta private event');
  await taskEvidence(page, 'timeline-all', true);

  // Filter by task, person, agent, repo
  await tl.getByLabel('Filter by task').selectOption('Checkout rounding');
  await expect(tl.locator('[data-timeline-event="pr:repo-a:17"]')).toBeVisible();
  await expect(tl.locator('[data-timeline-event="commit:repo-a:abc1234"]')).toHaveCount(0);

  await tl.getByRole('button', { name: 'Reset filters' }).click();
  await tl.getByLabel('Filter by agent').selectOption('claude');
  await expect(tl.locator('[data-timeline-event="session:sess-a"]')).toBeVisible();
  await expect(tl.locator('[data-timeline-event="pr:repo-a:17"]')).toHaveCount(0);

  await tl.getByRole('button', { name: 'Reset filters' }).click();
  await tl.getByLabel('Filter by person').selectOption('Maya');
  await expect(tl.locator('[data-timeline-event="pr:repo-a:17"]')).toBeVisible();
  await expect(tl.locator('[data-timeline-event="commit:repo-a:abc1234"]')).toBeVisible();
  await expect(tl.locator('[data-timeline-event="session:sess-a"]')).toHaveCount(0);
});

test('X2: progressive week view, timezone switch, resume to source and return preserve position without losing state', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const wsId = await seedWorkspace(ctx, base, 'Timeline Week');
  await ctx.dispose();
  await prepare(page, wsId);

  const now = Date.now();
  // 14 commits spanning 6 days (forces progressive loading with page size 10)
  const commits = Array.from({ length: 14 }, (_, i) => ({
    sha: `sha${String(i).padStart(2, '0')}`,
    short_sha: `sha${String(i).padStart(2, '0')}`,
    author: i % 2 === 0 ? 'Maya' : 'Liam',
    date: new Date(now - (i + 1) * 8 * 3600_000).toISOString(),
    subject: `Milestone commit ${i + 1}`,
    parents: [],
    refs: [],
  }));

  await page.route(`**/api/v1/workspaces/${wsId}/workflows`, (r) => r.fulfill({ json: [] }));
  await page.route(`**/api/v1/workspaces/${wsId}/repos`, (r) => r.fulfill({
    json: [{ id: 'repo-w', workspace_id: wsId, name: 'platform', provider: 'github', git_account_id: 'acc1' }],
  }));
  await page.route('**/api/v1/git/accounts', (r) => r.fulfill({ json: [{ id: 'acc1', provider: 'github', label: 'gh' }] }));
  await page.route('**/api/v1/repos/repo-w/log*', (r) => r.fulfill({ json: commits }));
  await page.route('**/api/v1/repos/repo-w/prs*', (r) => r.fulfill({ json: { items: [] } }));
  await page.route('**/api/v1/repos/repo-w/local-reviews', (r) => r.fulfill({ json: [] }));
  await page.route(/\/api\/v1\/notifications(\?.*)?$/, (r) => r.fulfill({ json: [] }));

  await page.goto('/#/home');
  await page.getByTestId('home-timeline-toggle').click();
  const tl = page.getByTestId('work-timeline');
  await expect(tl.locator('[data-timeline-event]')).toHaveCount(10);
  await tl.getByRole('button', { name: /Load more \(4 remaining\)/ }).click();
  await expect(tl.locator('[data-timeline-event]')).toHaveCount(14);

  // Switch the time zone (one setting for Catch up and Timeline, in the ⋯ menu)
  await page.getByTestId('page-header').getByRole('button', { name: 'More actions' }).click();
  await page.getByRole('menuitem', { name: /Time zone and quiet hours/ }).click();
  const times = page.getByRole('dialog', { name: 'Time zone and quiet hours' });
  await times.getByLabel('Timezone (IANA)').fill('America/New_York');
  await times.getByRole('button', { name: 'Save preferences' }).click();
  await expect(times).toBeHidden();
  await expect(tl).toContainText('America/New_York');

  // Filter by person and resume an entry on page 2 -> return to Home preserves open timeline, filter & focused entry
  await tl.getByLabel('Filter by person').selectOption('Maya');
  await expect(tl.locator('[data-timeline-event="commit:repo-w:sha12"]')).toBeVisible();
  await taskEvidence(page, 'timeline-week', true);
  await tl.locator('[data-timeline-resume="commit:repo-w:sha12"]').click();
  await expect(page).toHaveURL(/#\/git\/repo-w\/graph/);

  // Return to Home -> timeline stays open with Maya filter & focused item preserved
  await page.goBack();
  const returned = page.getByTestId('work-timeline');
  await expect(returned).toBeVisible();
  await expect(returned.getByLabel('Filter by person')).toHaveValue('Maya');
  await expect(returned.locator('[data-timeline-event="commit:repo-w:sha12"]')).toHaveClass(/focused/);
  await expectNoHorizontalOverflow(page);

  const restored = returned.locator('[data-timeline-resume="commit:repo-w:sha12"]');
  await expect(restored).toBeFocused();
  await expect(restored).toBeInViewport({ ratio: 0.99 });
  await taskEvidence(page, 'timeline-return');
  const viewport = page.viewportSize()!;
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(restored).toBeFocused();
  await expect(restored).toBeInViewport({ ratio: 0.99 });
  await taskEvidence(page, 'timeline-return-phone');
  await page.setViewportSize(viewport);

  // A source can drop off the server's head page while inspecting it.
  // Keep the filter, focus the search box and do not highlight a different row.
  await restored.press('Enter');
  await expect(page).toHaveURL(/#\/git\/repo-w\/graph/);
  commits.splice(12, 1);
  await page.goBack();
  await expect(returned.getByLabel('Search work timeline')).toBeFocused();
  await expect(returned.getByLabel('Filter by person')).toHaveValue('Maya');
  await expect(returned.locator('[data-timeline-event].focused')).toHaveCount(0);
  await expect(returned).toContainText('previous entry is no longer in these results');
  await taskEvidence(page, 'timeline-missing', true);

  // Now is the way out, and the focus stays on the tabs
  await page.getByTestId('home-now-tab').click();
  await expect(returned).toHaveCount(0);
  await expect(page.getByTestId('home-now-tab')).toBeFocused();
});

test('X1: a saved issue follows one session, exact head, opening, review and merge on refresh', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Issue trail');
  const user: string = (await (await ctx.get(base + '/api/v1/auth/me')).json()).user.id;
  const draft = await ctx.post(base + '/api/v1/workspaces/' + workspace + '/product/drafts', { data: { title: 'Invoice totals' } });
  await expect(draft).toBeOK();
  const detail = await draft.json();
  const story: string = detail.story.id;
  await ctx.dispose();
  await prepare(page, workspace);
  const start = Date.now() - 90 * 60_000;
  const iso = (offset: number) => new Date(start + offset * 60_000).toISOString();
  await page.addInitScript(({ user, workspace, story, start }) => {
    localStorage.setItem('otto_git_auto_fetch', JSON.stringify({ enabled: false }));
    localStorage.setItem('otto.tasks.v1.' + JSON.stringify([user, workspace]), JSON.stringify([{
      id: 'ticket', name: 'BILL-42', links: [
        { kind: 'product', id: story, label: 'BILL-42 Invoice totals', uid: 'ticket-visit' },
        { kind: 'agents', id: 'agent', label: 'Check invoice', uid: 'agent-link' },
        { kind: 'git', tab: 'review', repo: 'invoices', path: '/tmp/invoices', ref: 'local', label: 'Review', uid: 'review-link' },
        { kind: 'git', tab: 'pr', repo: 'invoices', path: '/tmp/invoices', ref: '17', label: 'PR #17', uid: 'pr-link' },
      ],
    }]));
    localStorage.setItem('otto.recent.v1.' + JSON.stringify(user) + '.' + JSON.stringify(workspace), JSON.stringify({
      entries: [{ id: 'first', visit: { kind: 'task', uid: 'ticket-visit' }, at: start }],
    }));
  }, { user, workspace, story, start });

  const sha = 'ca'.repeat(20);
  const repo = { id: 'invoices', name: 'Invoices', workspace_id: workspace, provider: 'github', git_account_id: 'account', path: '/tmp/invoices' };
  const commit = { sha, short_sha: sha.slice(0, 7), author: 'Maya', date: iso(15), subject: 'Correct invoice sum', parents: [], refs: [] };
  const pull = { number: 17, author: 'Sam', title: 'Invoice rounding', source_branch: 'rounding', target_branch: 'main', url: '', head_sha: sha, created_at: iso(20) };
  let merged = false;
  await page.route('**/api/v1/workspaces/' + workspace + '/sessions*', r => r.fulfill({ json: [{
    id: 'agent', workspace_id: workspace, created_by: user, title: 'Investigate totals', provider: 'claude', kind: 'agent',
    cwd: '/tmp/invoices', status: 'exited', created_at: iso(1), last_active_at: iso(10), meta: {},
  }] }));
  await page.route('**/api/v1/workspaces/' + workspace + '/repos', r => r.fulfill({ json: [repo] }));
  await page.route('**/api/v1/git/accounts', r => r.fulfill({ json: [{ id: 'account', provider: 'github', label: 'Sample' }] }));
  await page.route('**/repos/invoices/log*', r => r.fulfill({ json: [commit, { ...commit, sha: 'cb'.repeat(20), subject: 'Unrelated commit' }] }));
  await page.route('**/repos/invoices/prs*', r => r.fulfill({ json: {
    items: [{ ...pull, state: merged ? 'merged' : 'open', updated_at: merged ? iso(40) : iso(20) }],
  } }));
  await page.route('**/repos/invoices/local-reviews', r => r.fulfill({ json: [
    { repo_id: 'invoices', id: 'local', status: merged ? 'done' : 'running', created_at: iso(30), summary_md: 'Invoice review' },
    { repo_id: 'other', id: 'foreign', status: 'done', created_at: iso(50), summary_md: 'Unrelated review' },
  ] }));
  await page.route(/\/api\/v1\/notifications(\?.*)?$/, r => r.fulfill({ json: [51, 52].map(n => ({
    id: 'repeat-' + n, created_at: iso(n), read: false, kind: 'system', severity: 'info', title: 'Delayed PR notice', body: '',
    source_key: 'review:pr:17', action: { type: 'open_route', route: 'git/invoices/pr/17', workspace_id: workspace },
  })) }));
  await page.route('**/product/stories/' + story, r => r.fulfill({ json: detail }));
  await page.route('**/git/repos', r => r.fulfill({ json: [repo] }));
  await page.route('**/repos/invoices/fetch', r => r.fulfill({ json: {} }));
  const writes: string[] = [];
  page.on('request', r => {
    if (r.method() !== 'GET' && /\/(?:prs|checkout|merge|branches|worktrees)\b/.test(r.url())) writes.push(r.url());
  });
  await page.route('**/repos/invoices/prs/17**', r => {
    const path = new URL(r.request().url()).pathname;
    if (path.endsWith('/17')) return r.fulfill({ json: {
      ...pull, state: 'merged', updated_at: iso(40), draft: false, description_md: 'Invoice fixture',
      approved_by: [], reviewers: [], mergeable: false, comments: [],
    } });
    if (path.endsWith('/checks')) return r.fulfill({ json: { checks: [], ci: { total: 0, failed: 0, state: 'none' } } });
    if (path.endsWith('/diff')) return r.fulfill({ json: { files: [] } });
    return r.fulfill({ json: [] });
  });
  await page.goto('/#/home');
  await page.getByTestId('home-timeline-toggle').click();
  const tl = page.getByTestId('work-timeline');
  const rows = tl.locator('[data-timeline-event]');
  const actions = tl.locator('.tl-action');
  const filter = tl.getByLabel('Filter by task');
  await expect(tl).toContainText('Reviewing');
  await expect(tl).not.toContainText('Unrelated review');
  await filter.selectOption('BILL-42');
  await expect(actions).toHaveText(['Reviewing', 'Opened PR', 'Committed', 'Stopped', 'Visited saved link']);
  await expect(tl).not.toContainText('Unrelated commit');

  merged = true;
  await tl.getByRole('button', { name: 'Refresh', exact: true }).press('Enter');
  await expect(actions).toHaveText(['Merged PR', 'Reviewed', 'Opened PR', 'Committed', 'Stopped', 'Visited saved link']);
  await expect(rows.first()).toContainText('PR author: Sam');
  await expect(rows.first().locator('time')).toHaveAttribute('datetime', iso(40));
  await expect(rows.nth(1).locator('time')).toHaveAttribute('datetime', iso(30));
  await expect(rows.nth(2).locator('time')).toHaveAttribute('datetime', iso(20));
  await expect(rows.nth(3)).toContainText('Maya');
  await expect(rows.last()).toContainText('BILL-42 Invoice totals');
  await expect(tl.getByRole('button', { name: /^Resume / })).toHaveCount(6);
  await expect(tl).not.toContainText('Delayed PR notice');
  await rows.first().scrollIntoViewIfNeeded();
  await taskEvidence(page, 'issue-to-merge', true);
  const resume = tl.getByRole('button', { name: 'Resume BILL-42 Invoice totals' });
  await resume.press('Enter');
  await expect(page).toHaveURL(new RegExp('#/product/' + story + '$'));
  await expect(page.getByTestId('work-timeline')).toBeHidden();
  await page.goBack();
  await expect(filter).toHaveValue('BILL-42');
  await expect(resume).toBeFocused();
  await expect(rows).toHaveCount(6);
  await taskEvidence(page, 'issue-return');
  const mergedPr = tl.getByRole('button', { name: 'Resume Invoice rounding · Merged PR' });
  await mergedPr.press('Enter');
  await expect(page).toHaveURL(/#\/git\/invoices\/pr\/17$/);
  await expect(page.getByRole('heading', { name: 'Invoice rounding', exact: true })).toBeVisible();
  await taskEvidence(page, 'merged-detail');
  await page.goBack();
  await expect(mergedPr).toBeFocused();
  await expect(filter).toHaveValue('BILL-42');
  expect(writes).toEqual([]);
});
