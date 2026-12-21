import { expect, test, type Page } from './productTest';
import { execFileSync } from 'node:child_process';
import { readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { apiCtx, seedWorkspace, tempDir } from './seed';
import { mockDbRoutes, seedMockDbConnection } from './db-mock';
import { showTasks, taskEvidence, taskTheme } from './task-evidence';
import { expectFullyInViewport } from './helpers';

test.beforeEach(async ({ page }) => taskTheme(page));

async function reloadHome(page: Page) {
  // Wait for Home itself. The outgoing page's heading remains while
  // the lazy route mounts, and WebKit can interrupt a simultaneous reload.
  const dashboard = page.getByRole('region', { name: 'Home dashboard' });
  await page.goto('/#/home');
  await expect(dashboard).toBeVisible({ timeout: 30_000 });
  await page.reload();
  await expect(dashboard).toBeVisible({ timeout: 30_000 });
}

test('workspace tasks reopen the chosen session after reload and unlink without closing it', async ({ page }) => {
  test.setTimeout(120_000);
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base);
  const cwd = tempDir('otto-tasks-');
  const response = await ctx.post(`${base}/api/v1/workspaces/${workspace}/sessions`, {
    data: { kind: 'agent', provider: 'shell', title: 'Task shell', cwd, meta: { origin: 'e2e' } },
  });
  expect(response.ok(), await response.text()).toBeTruthy();
  const { id } = await response.json();
  await ctx.dispose();
  await page.addInitScript(w => {
    localStorage.setItem('otto_workspace', w);
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_orch_fallback', '0');
  }, workspace);
  await page.goto('/#/agents/' + id);
  await expect(page.getByText('Task shell', { exact: true }).filter({ visible: true }).first()).toBeVisible({ timeout: 30_000 });
  let picker = await showTasks(page);
  await picker.getByRole('button', { name: 'New task…' }).click();
  const input = page.getByPlaceholder('Task name', { exact: true });
  await input.fill('Build review');
  await input.press('Enter');
  await picker.getByRole('button', { name: 'Add to task' }).click();
  await expect(picker.getByRole('listitem')).toHaveCount(1);
  await picker.getByRole('button', { name: 'Done' }).click();
  await reloadHome(page);
  picker = await showTasks(page);
  await expect(picker.locator('option:checked')).toHaveText('Build review');
  await taskEvidence(page, 'session');
  await page.setViewportSize({ width: 390, height: 844 });
  await expectFullyInViewport(page, picker);
  expect(await picker.evaluate(el => el.scrollWidth <= el.clientWidth)).toBe(true);
  await taskEvidence(page, 'session-phone');
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.route('**/sessions/' + id, route => route.fulfill({ status: 404, json: { message: 'Missing' } }), { times: 1 });
  await picker.getByRole('button', { name: 'Agent · Task shell' }).click();
  await expect(picker.getByText(/Couldn’t verify the saved item/)).toBeVisible();
  await taskEvidence(page, 'session-retry');
  await expect(page).toHaveURL(/#\/home$/);
  await picker.getByRole('button', { name: 'Reload' }).click();
  await picker.getByRole('button', { name: 'Agent · Task shell' }).click();
  await expect(page).toHaveURL(new RegExp('#/agents/' + id + '$'));
  await expect(picker).toBeHidden();
  await expect(page.getByText('Task shell', { exact: true }).filter({ visible: true }).first()).toBeVisible();
  picker = await showTasks(page);
  await picker.getByRole('button', { name: 'Unlink Task shell' }).click();
  await expect(picker.getByText('This task has no links yet.')).toBeVisible();
  await picker.getByRole('button', { name: 'Done' }).click();
  await expect(page.getByText('Task shell', { exact: true }).filter({ visible: true }).first()).toBeVisible();
});

test('the floating command bar saves three local files, restores the active file and leaves file bodies out of the task', async ({ page }) => {
  test.setTimeout(120_000);
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base);
  await ctx.dispose();
  const root = tempDir('otto-task & folder-');
  const files = ['one.txt', 'second # 2.txt', 'third Ω.txt'];
  for (const file of files) writeFileSync(join(root, file), 'Content excluded from tasks ' + file);
  const editor = page.locator('.ide-editor-area .cm-content:visible').first();
  await page.addInitScript(w => {
    localStorage.setItem('otto_workspace', w);
    localStorage.setItem('otto_bar_pref', 'auto');
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_orch_fallback', '0');
    localStorage.setItem('otto.ide.agentOpen', '0');
    localStorage.setItem('otto.ide.preferences.v1', JSON.stringify({ autoSave: false }));
  }, workspace);
  const tabs = page.getByTestId('ide-tabs-strip');
  for (const file of files) {
    await page.goto('/#/ide?' + new URLSearchParams({ root, file: join(root, file) }));
    await expect(tabs.locator('.ide-tab.active')).toContainText(file, { timeout: 25_000 });
    await expect(editor).toContainText(file);
    await expect(page).toHaveURL(/#\/ide$/);
  }
  let picker = await showTasks(page, true);
  await picker.getByRole('button', { name: 'New task…' }).click();
  const input = page.getByPlaceholder('Task name', { exact: true });
  await input.fill('Folder review');
  await input.press('Enter');
  await picker.getByRole('checkbox', { name: /Include other open files/ }).check();
  await picker.getByRole('button', { name: 'Add to task' }).click();
  await expect(picker.getByRole('listitem')).toHaveCount(3);
  const data = await page.evaluate(() => Object.keys(localStorage).filter(k => k.startsWith('otto.tasks.v1.')).map(k => localStorage.getItem(k)));
  expect(data).toHaveLength(1);
  expect(data[0]).not.toContain('Content excluded');
  await taskEvidence(page, 'files', true);
  await picker.getByRole('button', { name: 'Done' }).click();
  await expect(editor).toContainText(files[2]);
  // Prevent normal tab persistence from masking a broken task restore.
  await page.getByTestId('ide-tabs-overflow-btn').click();
  await page.locator('.ctx-menu').getByRole('menuitem', { name: /Close all tabs/i }).click();
  await expect(tabs.locator('.ide-tab')).toHaveCount(0);
  await reloadHome(page);
  picker = await showTasks(page, true);
  await picker.getByRole('button', { name: /File · second # 2.txt/ }).click();
  await expect(tabs.locator('.ide-tab.active')).toContainText(files[1], { timeout: 20_000 });
  for (const file of files) await expect(tabs.locator('.ide-tab').filter({ hasText: file })).toHaveCount(1);
  await expect(page).toHaveURL(/#\/ide\/task\/[0-9a-f-]+$/);
  await expect(editor).toContainText(files[1]);
  const first = page.url();
  picker = await showTasks(page, true);
  await picker.getByRole('button', { name: /File · one.txt/ }).click();
  await expect(tabs.locator('.ide-tab.active')).toContainText(files[0]);
  await page.goBack();
  await expect(page).toHaveURL(first);
  await expect(tabs.locator('.ide-tab.active')).toContainText(files[1]);
  await page.goForward();
  await expect(tabs.locator('.ide-tab.active')).toContainText(files[0]);
  await expect(editor).toContainText(files[0]);
  await page.reload();
  await expect(tabs.locator('.ide-tab.active')).toContainText(files[0], { timeout: 20_000 });
  await expect(editor).toContainText(files[0]);
  await taskEvidence(page, 'editor-restored', true);
  // Moving between saved links must reuse the dirty buffer, not replace
  // it with the version on disk or silently save an unfinished edit.
  await editor.click();
  await page.keyboard.press('ControlOrMeta+End');
  await page.keyboard.type(' Local draft');
  await expect(tabs.locator('.ide-tab.active .ide-dirty-dot')).toBeVisible();
  picker = await showTasks(page, true);
  await picker.getByRole('button', { name: /File · third Ω.txt/ }).click();
  await expect(tabs.locator('.ide-tab.active')).toContainText(files[2]);
  await page.goBack();
  await expect(tabs.locator('.ide-tab.active')).toContainText(files[0]);
  await expect(editor).toContainText('Local draft');
  await expect(tabs.locator('.ide-tab.active .ide-dirty-dot')).toBeVisible();
  expect(readFileSync(join(root, files[0]), 'utf8')).not.toContain('Local draft');
  await taskEvidence(page, 'editor-draft', true);
});

test('a saved story opens its linked PR after Git consumes the deep link and Back returns to the story', async ({ page }) => {
  test.setTimeout(90_000);
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base);
  const root = tempDir('otto-task-pr-');
  const git = (...args: string[]) => execFileSync('git', ['-C', root, ...args], { encoding: 'utf8' }).trim();
  git('init', '-q', '-b', 'main');
  // The repository and story are local throwaways. All forge reads are fixtures.
  git('-c', 'user.name=Test', '-c', 'user.email=test@otto.local', '-c', 'commit.gpgsign=false', 'commit', '--allow-empty', '-qm', 'Fixture');
  const workspaceUrl = base + '/api/v1/workspaces/' + workspace;
  const draft = await ctx.post(workspaceUrl + '/product/drafts', { data: { title: 'Disputed billing' } });
  expect(draft.ok(), await draft.text()).toBeTruthy();
  const detail = await draft.json();
  const story = detail.story.id;
  const registered = await ctx.post(workspaceUrl + '/repos', { data: { path: root, name: 'Billing' } });
  expect(registered.ok(), await registered.text()).toBeTruthy();
  const local = await registered.json();
  const repo = local.id;
  const forge = { ...local, remote_url: 'https://example.invalid/fixture/billing.git', forge: 'github' };
  await page.route('**/git/repos', route => route.fulfill({ json: [forge] }));
  await page.route('**/workspaces/' + workspace + '/repos', route => route.fulfill({ json: [forge] }));
  await page.route('**/repos/' + repo + '/fetch', route => route.fulfill({ json: {} }));
  await ctx.dispose();
  await page.addInitScript(w => {
    localStorage.setItem('otto_workspace', w);
    localStorage.setItem('otto_git_auto_fetch', JSON.stringify({ enabled: false }));
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_orch_fallback', '0');
  }, workspace);
  await page.route('**/product/stories/' + story, route => route.fulfill({
    json: { ...detail, story: { ...detail.story, source_kind: 'jira', account_id: 'billing', source_key: 'BILL-432' } },
  }));
  await page.route('**/issue/billing/BILL-432/full', route => route.fulfill({ json: {
    key: 'BILL-432', id: '432', status: 'In review', issue_type: 'Story', summary: 'Disputed billing', url: '',
    description_md: 'Review the invoice total.', priority: 'High', labels: [], fields: [], comments: [], history: [], attachments: [], links: [],
  } }));
  await page.route('**/issue/billing/BILL-432/editmeta', route => route.fulfill({ json: [] }));
  await page.route('**/issue/billing/BILL-432/devstatus**', route => route.fulfill({ json: { branches: [], commits: [], pull_requests: [] } }));
  const pr = { number: 42, title: 'Correct invoice count', state: 'open', author: 'Test',
    source_branch: 'invoice', target_branch: 'main', url: '', updated_at: detail.story.created_at,
    draft: false, head_sha: 'abc', description_md: '', approved_by: [], reviewers: [], mergeable: true, comments: [] };
  await page.route('**/repos/' + repo + '/prs**', route => {
    const p = new URL(route.request().url()).pathname;
    if (p.endsWith('/prs')) return route.fulfill({ json: { items: [pr], has_more: false, page: 1, per_page: 50 } });
    if (p.endsWith('/42')) return route.fulfill({ json: pr });
    if (p.endsWith('/checks')) return route.fulfill({ json: { checks: [], ci: { total: 0, failed: 0, state: 'none' } } });
    if (p.endsWith('/diff')) return route.fulfill({ json: { files: [] } });
    return route.fulfill({ json: [] });
  });
  const title = page.getByRole('heading', { name: 'Correct invoice count', exact: true });
  const errors: string[] = [];
  page.on('pageerror', error => errors.push(error.message));
  const mutating: string[] = [];
  page.on('request', req => {
    if (req.method() !== 'GET' && /\/(?:prs|checkout|merge|branches|worktrees|product\/stories)\b/.test(req.url())) mutating.push(req.url());
  });
  await page.goto('/#/product/' + story);
  await expect(page.getByText('BILL-432', { exact: true }).first()).toBeVisible({ timeout: 20_000 });
  await expect(page.getByText('In review', { exact: true })).toBeVisible();
  await taskEvidence(page, 'story', true);
  let picker = await showTasks(page);
  await picker.getByRole('button', { name: 'New task…' }).click();
  const input = page.getByPlaceholder('Task name', { exact: true });
  await input.fill('Invoice');
  await input.press('Enter');
  await picker.getByRole('button', { name: 'Add to task' }).click();
  await picker.getByRole('button', { name: 'Done' }).click();
  await page.goto('/#/git/' + repo + '/pr/42');
  await expect(page).toHaveURL(/#\/git$/);
  await expect(title).toBeVisible();
  picker = await showTasks(page);
  await expect(picker).toContainText('PR #42');
  await picker.getByRole('button', { name: 'Add to task' }).click();
  await taskEvidence(page, 'story-pr', true);
  await picker.getByRole('button', { name: /Story · BILL-432/ }).click();
  await expect(page).toHaveURL(new RegExp('/product/' + story + '$'));
  await expect(page.getByText('BILL-432', { exact: true }).first()).toBeVisible();
  picker = await showTasks(page);
  await picker.getByRole('button', { name: /Git · .*PR #42/ }).click();
  await expect(page).toHaveURL(/#\/git$/);
  await expect(title).toBeVisible();
  await page.goBack();
  await expect(page).toHaveURL(new RegExp('/product/' + story + '$'));
  await expect(page.getByText('BILL-432', { exact: true }).first()).toBeVisible();
  await page.keyboard.press('Meta+k');
  const search = page.getByRole('combobox', { name: 'Search commands', exact: true });
  await search.fill('BILL-432');
  const linkedPr = page.locator('#pal-listbox [data-cmd^="task."]').filter({ hasText: 'PR #42' });
  await expect(linkedPr).toHaveCount(1);
  await expect(page.locator('#pal-status')).not.toContainText('Searching');
  await taskEvidence(page, 'story-search');
  await linkedPr.click();
  await expect(page).toHaveURL(/#\/git$/);
  await expect(title).toBeVisible();
  await taskEvidence(page, 'pr-restored', true);
  await page.goto('/#/home');
  const recentPr = page.locator('[data-card="recent"] [data-state="recent"]').filter({ hasText: 'PR #42' });
  await expect(recentPr).toHaveCount(1);
  await taskEvidence(page, 'recent-pr', true);
  await recentPr.getByRole('button').press('Enter');
  await expect(page).toHaveURL(/#\/git$/);
  await expect(title).toBeVisible();
  expect(errors).toEqual([]);
  expect(mutating).toEqual([]);
  expect(git('branch', '--show-current')).toBe('main');
});

test('a task reopens the saved query buffer with unsaved edits and never executes it', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base);
  const name = 'Task database ' + workspace;
  const connection = await seedMockDbConnection(ctx, base, workspace, name);
  for (const label of ['Orders', 'Customers']) {
    const response = await ctx.post(base + '/api/v1/workspaces/' + workspace + '/db/saved-queries', {
      data: { connection_id: connection, name: label, statement: 'SELECT 1 AS ' + label },
    });
    expect(response.ok(), await response.text()).toBeTruthy();
  }
  await ctx.dispose();
  const seen: string[] = [];
  await mockDbRoutes(page, connection, { seen });
  await page.addInitScript(w => {
    localStorage.setItem('otto_workspace', w);
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_orch_fallback', '0');
  }, workspace);
  await page.goto('/#/database/' + connection);
  const saved = page.getByRole('tablist', { name: 'Sidebar view' }).getByRole('tab', { name: 'Saved', exact: true });
  await saved.click();
  const editor = page.locator('.qe-edit .cm-content');
  const row = (title: string) => page.locator('.saved-row', { hasText: title }).locator('.saved-open');
  await row('Orders').click();
  await expect(editor).toContainText('SELECT 1 AS Orders');
  await editor.click();
  await page.keyboard.press('ControlOrMeta+a');
  await page.keyboard.insertText('SELECT 2 AS unsaved_order');
  await expect(editor).toContainText('unsaved_order');
  let picker = await showTasks(page);
  await picker.getByRole('button', { name: 'New task…' }).click();
  const input = page.getByPlaceholder('Task name', { exact: true });
  await input.fill('Query review');
  await input.press('Enter');
  await picker.getByRole('button', { name: 'Add to task' }).click();
  await picker.getByRole('button', { name: 'Done' }).click();
  const data = await page.evaluate(() => Object.keys(localStorage).filter(k => k.startsWith('otto.tasks.v1.')).map(k => localStorage.getItem(k)));
  expect(data).toHaveLength(1);
  expect(data[0]).not.toContain('SELECT');
  await row('Customers').click();
  await expect(editor).toContainText('SELECT 1 AS Customers');
  await page.goto('/#/home');
  await expect(page.getByRole('region', { name: 'Home dashboard' })).toBeVisible();
  picker = await showTasks(page);
  await taskEvidence(page, 'query', true);
  await picker.getByRole('button', { name: /Query · Orders · Task database .* · dev/ }).click();
  await expect(editor).toContainText('SELECT 2 AS unsaved_order');
  await taskEvidence(page, 'query-restored', true);
  expect(seen).toEqual([]);
});

test('a task reopens a saved API request without sending it or retaining its body', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base);
  const url = 'https://example.invalid/billing';
  const request = await ctx.post(base + '/api/v1/workspaces/' + workspace + '/api-client/requests', {
    data: { name: 'Invoice total', method: 'POST', url, body_mode: 'raw', body: 'Request payload outside task' },
  });
  expect(request.ok(), await request.text()).toBeTruthy();
  const { id } = await request.json();
  await ctx.dispose();
  await page.addInitScript(w => {
    localStorage.setItem('otto_workspace', w);
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_orch_fallback', '0');
  }, workspace);
  const sends: string[] = [];
  await page.route('**/api-client/**', route => {
    if (route.request().method() === 'GET') return route.continue();
    sends.push(route.request().url());
    return route.fulfill({ status: 405, json: { message: 'Read only' } });
  });
  await page.goto('/#/api/' + id);
  const editor = page.getByLabel('Request URL');
  await expect(editor).toHaveValue(url);
  let picker = await showTasks(page);
  await picker.getByRole('button', { name: 'New task…' }).click();
  const name = page.getByPlaceholder('Task name', { exact: true });
  await name.fill('API review');
  await name.press('Enter');
  await picker.getByRole('button', { name: 'Add to task' }).click();
  await taskEvidence(page, 'api', true);
  await picker.getByRole('button', { name: 'Done' }).click();
  const data = await page.evaluate(() => Object.keys(localStorage).filter(k => k.startsWith('otto.tasks.v1.')).map(k => localStorage.getItem(k)));
  expect(data).toHaveLength(1);
  expect(data[0]).not.toContain(url);
  expect(data[0]).not.toContain('Request payload');
  await page.goto('/#/home');
  await expect(page.getByRole('region', { name: 'Home dashboard' })).toBeVisible();
  picker = await showTasks(page);
  await picker.getByRole('button', { name: 'Request · Invoice total' }).click();
  await expect(page).toHaveURL(new RegExp('/api/' + id + '$'));
  await expect(editor).toHaveValue(url);
  await taskEvidence(page, 'api-restored', true);
  expect(sends).toEqual([]);
});
