// E8: a Jira comment whose response is lost leaves a recoverable local
// receipt; retrying in this tab, another tab or after a reload sends nothing
// more until the person records what they verified. Synthetic only: the
// isolated daemon, a mocked Jira story, and the comment POST intercepted in
// the page (counted, then its response dropped) — nothing reaches Jira.
import { expect, test, type BrowserContext, type Page } from './productTest';
import { apiCtx, seedWorkspace } from './seed';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block' });

const DRAFT = 'Synthetic question: should the limit also cover bonus funds?';

async function mockStory(context: BrowserContext, story: { story: Record<string, unknown> }) {
  await context.route('**/product/stories/' + story.story.id, (r) => r.fulfill({ json: { ...story, story: { ...story.story, source_kind: 'jira', account_id: 'fx', source_key: 'BILL-432' } } }));
  await context.route('**/issue/fx/BILL-432/full', (r) => r.fulfill({ json: { key: 'BILL-432', id: '432', status: 'In review', issue_type: 'Story', summary: 'Disputed billing', url: '', description_md: 'Synthetic.', priority: 'High', labels: [], fields: [], comments: [], history: [], attachments: [], links: [] } }));
  await context.route('**/issue/fx/BILL-432/editmeta', (r) => r.fulfill({ json: [] }));
  await context.route('**/issue/fx/BILL-432/devstatus**', (r) => r.fulfill({ json: { branches: [], commits: [], pull_requests: [] } }));
}

async function post(page: Page, text?: string) {
  const box = page.getByRole('textbox', { name: 'Comment', exact: true });
  if (text !== undefined) await box.fill(text);
  await page.getByRole('button', { name: 'Post comment to BILL-432…' }).click();
  await page.getByRole('dialog').getByRole('button', { name: 'Post comment', exact: true }).click();
  return box;
}

async function receiptsCard(page: Page) {
  await page.goto('/#/home');
  const summary = page.locator('.receipts summary');
  await expect(summary).toBeVisible({ timeout: 20_000 });
  await summary.press('Enter');
  return page.locator('.receipts');
}

test('Jira comment: lost response → retries in this tab, another tab and after reload send nothing; "not sent" allows exactly one more', async ({ page, context }) => {
  test.setTimeout(120_000);
  await taskTheme(page);
  const { ctx, base } = await apiCtx();
  const w = await seedWorkspace(ctx, base, 'Receipts');
  const story = await (await ctx.post(base + '/api/v1/workspaces/' + w + '/product/drafts', { data: { title: 'Disputed billing' } })).json();
  await ctx.dispose();
  await context.addInitScript((ws) => {
    localStorage.setItem('otto_workspace', ws);
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem('otto_firstrun_dismissed', '1');
  }, w);
  await mockStory(context, story);
  const sent: string[] = [];
  let lose = true;
  await context.route('**/issue/fx/BILL-432/comment', (r) => {
    if (r.request().method() !== 'POST') return r.continue();
    sent.push(String(r.request().postDataJSON()?.body ?? ''));
    return lose ? r.abort('failed') : r.fulfill({ json: { id: 'c1' } });
  });
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  const open = async (tab: Page) => {
    await tab.goto('/#/product/' + story.story.id);
    await expect(tab.getByRole('button', { name: 'Post comment to BILL-432…' })).toBeVisible({ timeout: 20_000 });
  };

  // 1. The response is lost: unknown outcome, the draft stays editable.
  await open(page);
  const box = await post(page, DRAFT);
  await expect(page.locator('.toast').filter({ hasText: 'Delivery unconfirmed' })).toBeVisible();
  await expect(box).toBeEditable();
  await expect(box).toHaveValue(DRAFT);
  expect(sent).toEqual([DRAFT]);
  await taskEvidence(page, 'jira-lost', true);

  // 2. Retry here, in a second tab and after a reload: blocked, nothing sent.
  await post(page);
  await expect(page.locator('.toast').filter({ hasText: 'Delivery unconfirmed' }).first()).toBeVisible();
  const second = await context.newPage();
  await open(second);
  await expect(second.getByRole('textbox', { name: 'Comment', exact: true })).toHaveValue('');
  await post(second, DRAFT + ' (edited)');
  await expect(second.locator('.toast').filter({ hasText: 'Delivery unconfirmed' }).first()).toBeVisible();
  await second.close();
  await page.waitForLoadState('networkidle');
  await page.reload();
  await expect(page.getByRole('button', { name: 'Post comment to BILL-432…' })).toBeVisible({ timeout: 20_000 });
  await expect(box).toHaveValue(DRAFT);
  await taskEvidence(page, 'jira-reloaded', true);
  await post(page);
  await expect(page.locator('.toast').filter({ hasText: 'Delivery unconfirmed' }).first()).toBeVisible();
  expect(sent).toHaveLength(1);

  // 3. The receipt is recoverable and keeps no comment text.
  const card = await receiptsCard(page);
  await expect(card).toContainText('BILL-432');
  await expect(card).toContainText('Outcome unknown');
  await expect(card).not.toContainText('bonus funds');
  const stored = await page.evaluate(() => new Promise<string>((resolve) => {
    const req = indexedDB.open('otto-action-receipts', 1);
    req.onsuccess = () => {
      const tx = req.result.transaction('receipts', 'readonly');
      const all = tx.objectStore('receipts').getAll();
      all.onsuccess = () => { resolve(JSON.stringify(all.result)); req.result.close(); };
    };
    req.onerror = () => resolve('unavailable');
  }));
  expect(stored).toContain('BILL-432');
  expect(stored).not.toContain('bonus funds');
  await taskEvidence(page, 'jira-receipt-unknown', true);

  // 4. The person checks Jira and records it was not sent; one send is allowed.
  await card.getByRole('button', { name: 'Record result…' }).click();
  await page.getByRole('button', { name: 'It wasn’t sent', exact: true }).click();
  await expect(card).toContainText('You verified it was not sent');
  await expect(page.locator('.toast').filter({ hasText: 'Delivery unconfirmed' })).toHaveCount(0, { timeout: 2000 });
  lose = false;
  await open(page);
  await expect(box).toHaveValue(DRAFT);
  await post(page);
  await expect(page.locator('.toast').filter({ hasText: 'Comment posted' })).toBeVisible();
  await expect(page.getByRole('textbox', { name: 'Comment', exact: true })).toHaveValue('');
  expect(sent).toEqual([DRAFT, DRAFT]);
  // A further post is a new, separate action (the last one was confirmed).
  const after = await receiptsCard(page);
  await expect(after).toContainText('Accepted');
  await expect(after).toContainText('You verified it was not sent');
  await taskEvidence(page, 'jira-receipt-accepted', true);
  await open(page);
  await expect(box).toHaveValue('');
  await box.fill('Never sent');
  await box.clear();
  await page.reload();
  await expect(box).toHaveValue('');
  expect(sent).toHaveLength(2);
  expect(errors).toEqual([]);
});

async function draftStory(page: Page, name: string) {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, name);
  const story = await (await ctx.post(base + '/api/v1/workspaces/' + workspace + '/product/drafts', {
    data: { title: 'Disputed billing' },
  })).json();
  await ctx.dispose();
  await mockStory(page.context(), story);
  return { workspace, route: '/#/product/' + story.story.id };
}

async function draftFixture(page: Page, name = 'Draft owner') {
  const { workspace, route } = await draftStory(page, name);
  await taskTheme(page);
  await page.addInitScript(ws => {
    if (!localStorage.getItem('otto_workspace')) localStorage.setItem('otto_workspace', ws);
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem('otto_firstrun_dismissed', '1');
  }, workspace);
  const errors: string[] = [];
  page.on('pageerror', e => errors.push(e.message));
  const box = page.getByRole('textbox', { name: 'Comment', exact: true });
  const open = async () => {
    await page.goto(route);
    await expect(box).toBeVisible();
  };
  return { workspace, box, open, errors };
}

async function holdReply(page: Page) {
  const sent: string[] = [];
  let deliver!: () => void;
  const pending = new Promise<void>(resolve => { deliver = resolve; });
  await page.route('**/issue/fx/BILL-432/comment', async route => {
    sent.push(route.request().postDataJSON().body);
    await pending;
    await route.fulfill({ json: { id: 'c1' } });
  });
  return { sent, deliver };
}

for (const change of ['edited', 'cleared', 'retyped', 'unchanged'] as const) {
  test('Jira late success after return with draft ' + change + ' on phone', async ({ page }) => {
    const { box, open, errors } = await draftFixture(page);
    const { sent, deliver } = await holdReply(page);
    try {
      await open();
      await post(page, DRAFT);
      await expect.poll(() => sent).toEqual([DRAFT]);
      await expect(box).toBeDisabled();
      await page.goto('/#/home');
      await expect(page.getByRole('region', { name: 'Home dashboard' })).toBeVisible();
      await page.setViewportSize({ width: 390, height: 844 });
      await open();
      await expect(box).toHaveValue(DRAFT);
      const posting = page.getByRole('button', { name: 'Posting…' });
      await expect(posting).toBeDisabled();
      await expect(box).toBeEditable();
      const next = change === 'edited' ? 'Different question on return' : change === 'retyped' ? DRAFT : '';
      if (change === 'retyped') await box.clear();
      if (change !== 'unchanged') await box.fill(next);
      await expect(posting).toBeDisabled();
      await taskEvidence(page, 'jira-return-' + change);
      deliver();
      await expect(page.getByRole('button', { name: 'Post comment to BILL-432…' })).toBeVisible();
      await expect(box).toHaveValue(next);
      await expect(box).toBeEditable();
      await page.reload();
      await expect(box).toHaveValue(next);
      await page.setViewportSize({ width: 1440, height: 900 });
      await expect(box).toHaveValue(next);
      const card = await receiptsCard(page);
      await expect(card).toContainText('Accepted');
      expect(sent).toEqual([DRAFT]);
      expect(errors).toEqual([]);
    } finally {
      deliver();
    }
  });
}

test('Jira drafts stay separate across effective users, owners and workspaces', async ({ page }) => {
  const { workspace, box, open, errors } = await draftFixture(page);
  const { ctx, base } = await apiCtx();
  const other = await seedWorkspace(ctx, base, 'Second draft workspace');
  await ctx.dispose();
  const identity = (id: string) => ({ id, username: id, display_name: id, is_root: true });
  let owner = 'fixture-owner';
  let effective = 'fixture-editor';
  let writes = 0;
  await page.route('**/api/v1/auth/me', route =>
    route.fulfill({ json: { user: identity(effective), real_user: identity(owner) } }));
  await page.route('**/issue/fx/BILL-432/comment', route => {
    writes++;
    return route.abort();
  });
  // The same simulated Jira account, story and issue are deliberately exposed
  // on every reload so only the active workspace or viewer changes.
  const reopen = async (id: string, expected: string) => {
    await page.evaluate(value => localStorage.setItem('otto_workspace', value), id);
    await page.reload();
    await expect(box).toHaveValue(expected);
    expect(await page.evaluate(() => localStorage.getItem('otto_workspace'))).toBe(id);
  };
  await open();
  await box.fill(DRAFT);
  await reopen(workspace, DRAFT);
  effective = 'fixture-reader';
  await reopen(workspace, '');
  await box.fill('Other editor');
  effective = 'fixture-editor';
  owner = 'fixture-owner-two';
  await reopen(workspace, '');
  await box.fill('Other owner');
  owner = 'fixture-owner';
  await page.setViewportSize({ width: 390, height: 844 });
  await reopen(other, '');
  await box.fill('Other workspace');
  await reopen(workspace, DRAFT);
  await box.clear();
  await reopen(workspace, '');
  await reopen(other, 'Other workspace');
  await page.setViewportSize({ width: 1440, height: 900 });
  owner = 'fixture-owner-two';
  await reopen(workspace, 'Other owner');
  effective = 'fixture-reader';
  owner = 'fixture-owner';
  await reopen(workspace, 'Other editor');
  expect(writes).toBe(0);
  expect(errors).toEqual([]);
});

test('Jira reply during a workspace switch keeps the next workspace draft intact', async ({ page }) => {
  const first = 'Draft A ' + process.pid;
  const second = 'Draft B ' + process.pid;
  const { box, open, errors } = await draftFixture(page, first);
  const other = await draftStory(page, second);
  const { sent, deliver } = await holdReply(page);
  const changeWorkspace = async (name: string) => {
    await page.goto('/#/home');
    const picker = page.getByTestId('nav-ws-switcher').filter({ visible: true });
    await picker.click();
    await page.locator('.ctx-item').first().waitFor();
    const filter = page.getByPlaceholder('Switch workspace…');
    if (await filter.isVisible()) await filter.fill(name);
    await page.locator('.ctx-item', { hasText: name }).click();
    await expect(picker).toContainText(name);
  };
  try {
    await open();
    await post(page, DRAFT);
    await expect.poll(() => sent).toEqual([DRAFT]);
    await changeWorkspace(second);
    await page.goto(other.route);
    await expect(box).toHaveValue('');
    await box.fill('A different comment in workspace B');
    deliver();
    await changeWorkspace(first);
    await expect(await receiptsCard(page)).toContainText('Accepted');
    await open();
    await expect(box).toHaveValue('');
    await changeWorkspace(second);
    await page.goto(other.route);
    await expect(box).toHaveValue('A different comment in workspace B');
    expect(sent).toEqual([DRAFT]);
    expect(errors).toEqual([]);
  } finally {
    deliver();
  }
});
