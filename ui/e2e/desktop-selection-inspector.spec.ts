import { test, expect, type Page, type TestInfo, type Locator } from '@playwright/test';
import { realpathSync } from 'node:fs';
import { mockDbRoutes, seedMockDbConnection } from './db-mock';
import { expectNoHorizontalOverflow } from './helpers';
import { bootWriteIde, openTreeFile } from './ide-write-fixtures';
import { apiCtx, seedWorkspace, tempDir } from './seed';

test.use({ serviceWorkers: 'block', viewport: { width: 1560, height: 900 }, actionTimeout: 10_000 });

const panel = (page: Page) => page.getByTestId('selection-inspector');
async function open(page: Page) {
  if (!(await page.locator('#side-panel-content').isVisible())) await page.keyboard.press('Meta+j');
  await expect(page.getByTestId('rpanel-tabs')).toBeVisible();
  await expect(panel(page)).toHaveCount(0);
  await page.getByTestId('rpanel-add-tab').click();
  await page.getByRole('menuitemcheckbox', { name: 'Selection', exact: true }).click();
  await expect(panel(page)).toBeVisible();
  return panel(page);
}

async function capture(page: Page, info: TestInfo, name: string) {
  await expectNoHorizontalOverflow(page);
  await expect(panel(page).getByRole('button', { name: /^Copy / })).toBeVisible();
  expect(await panel(page).evaluate(e => e.scrollWidth <= e.clientWidth + 1)).toBeTruthy();
  await page.screenshot({ path: info.outputPath(name + '.png'), animations: 'disabled' });
}

async function escape(page: Page, target: Locator) {
  await panel(page).getByRole('button', { name: /^Copy / }).focus();
  await page.keyboard.press('Escape');
  await expect(panel(page)).toBeHidden();
  await expect(target).toBeFocused();
}

async function setup(page: Page, workspace: string, scheme = 'light') {
  await page.addInitScript(({ workspace, scheme }) => {
    localStorage.setItem('otto_workspace', workspace);
    localStorage.setItem('otto_scheme', scheme);
    localStorage.setItem('otto_rail_expanded', '0');
  }, { workspace, scheme });
}

test('file selection follows the current tab and returns focus to it', async ({ page }, info) => {
  await bootWriteIde(page, 'dark');
  await openTreeFile(page, 'Makefile');
  await openTreeFile(page, 'README.md');
  const card = await open(page);
  await expect(card.getByRole('heading', { name: 'README.md' })).toBeVisible();
  const makefile = page.locator('.ide-tab-btn', { hasText: 'Makefile' });
  await makefile.click();
  await expect(card.getByRole('heading', { name: 'Makefile' })).toBeVisible();
  await expect(card).not.toContainText('README.md');
  await capture(page, info, 'file');
  await page.setViewportSize({ width: 1024, height: 780 });
  await capture(page, info, 'file-narrow');
  await escape(page, makefile);
});

test('local threads use the shared inspector only through Workspace tools', async ({ page }, info) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base);
  const dir = realpathSync(tempDir('otto-inspector-'));
  const response = await ctx.post(base + '/api/v1/workspaces/' + workspace + '/runtime-sessions', {
    data: { provider: 'codex', cwd: dir, title: 'Refactor handlers' },
  });
  expect(response.ok()).toBeTruthy();
  const { id } = await response.json();
  await ctx.dispose();
  await setup(page, workspace, 'dark');
  await page.goto('/#/threads/' + id);
  const row = page.locator('[data-thread-row-id="' + id + '"] .tr-main');
  await expect(row).toBeVisible();
  await page.getByTestId('threads-thread-menu').click();
  await page.locator('.ctx-menu').getByRole('menuitem', { name: 'View', exact: true }).click();
  await page.locator('.ctx-submenu').getByRole('menuitem', { name: 'Workspace tools', exact: true }).click();
  await expect(page.locator('#side-panel-content')).toBeVisible();
  const card = await open(page);
  await expect(card).toContainText('Refactor handlers');
  await expect(page.locator('#thread-inspector-content')).toBeHidden();
  await capture(page, info, 'thread');
  await escape(page, row);
});

test('pull request selection replaces the previous request and its actions', async ({ page }, info) => {
  await page.addInitScript(() => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_scheme', 'light');
  });
  await page.goto('/#/git/rep_otto/pr/51');
  await expect(page.locator('.prd-title')).toContainText('VIP program');
  const card = await open(page);
  await expect(card).toContainText('#51');
  const row = page.locator('.pr-row[data-pr="50"] .tr-main');
  await row.click();
  await expect(card).toContainText('#50');
  await expect(card).not.toContainText('VIP program');
  await capture(page, info, 'pr');
  await page.getByRole('button', { name: 'Close Selection', exact: true }).click();
  await expect(card).toBeHidden();
  await expect(row).toBeFocused();
});

test('issue metadata comes from the selected Jira story', async ({ page }, info) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base);
  const title = 'Selection ' + workspace;
  const draft = await ctx.post(base + '/api/v1/workspaces/' + workspace + '/product/drafts', { data: { title } });
  expect(draft.ok()).toBeTruthy();
  const detail = await draft.json();
  await ctx.dispose();
  const key = 'FIX-52';
  const summary = 'Improve inventory navigation';
  const url = 'https://jira.invalid/' + key;
  await setup(page, workspace);
  await page.route('**/api/v1/product/stories/' + detail.story.id, route => route.fulfill({ json: {
    ...detail, story: { ...detail.story, source_kind: 'jira', account_id: 'fixture', source_key: key, title: summary, url },
  } }));
  await page.route('**/api/v1/issue/**', route => route.fulfill({ json: route.request().url().endsWith('/full') ? {
    id: '52', key, summary, status: 'In progress', issue_type: 'Story', url, labels: [], fields: [], comments: [],
    history: [{ created: '2026-11-11T10:42:00Z', author: 'Taylor', items: [] }], attachments: [], links: [],
  } : [] }));
  await page.goto('/#/product');
  const row = page.locator('.story-row', { hasText: title });
  await row.click();
  await expect(page.locator('.jira-section .status-badge')).toHaveText('In progress');
  const card = await open(page);
  await expect(card).toContainText(key + ' · ' + summary);
  await expect(card).toContainText('Latest change');
  await capture(page, info, 'issue');
  await page.setViewportSize({ width: 990, height: 780 });
  await capture(page, info, 'issue-narrow');
  await escape(page, page.locator('.story-row[aria-current="true"]'));
});

test('pod inspection stays on the selected resource and handles zero restarts', async ({ page }, info) => {
  const cluster = { id: 'local-test', name: 'Sandbox', context_name: 'lab', source: 'kubeconfig',
    environment: 'staging', default_namespace: 'default', capabilities: { server_version: 'v1.30.3' } };
  const items = ['billing', 'inventory'].map((name, restarts) => ({
    name, namespace: 'default', kind: 'Pod', status: 'Running', health: 'ok', ready: '1/1', restarts,
    age_seconds: 300, created_at: 1794393720, labels: {}, extra: {}, images: ['local:v1'],
  }));
  await page.addInitScript(() => {
    localStorage.setItem('otto_k8s_autorefresh', '0');
    localStorage.setItem('otto_scheme', 'dark');
  });
  await page.route('**/api/v1/access/**/capabilities*', r => r.fulfill({ json: { mode: 'legacy', operations: {} } }));
  await page.route('**/api/v1/k8s/**', r => {
    const routes: Record<string, unknown> = {
      status: { kubectl: { installed: true }, k9s: { installed: false } },
      clusters: [cluster], capabilities: cluster.capabilities, namespaces: { namespaces: [{ name: 'default' }] },
      resources: { kind: 'pods', items, has_metrics: false }, resource: { manifest: {}, describe: '', events: [] },
      'pod-actions': { actions: [] }, metrics: { available: false, pods: [] },
    };
    return r.fulfill({ json: routes[new URL(r.request().url()).pathname.split('/').at(-1)!] ?? {} });
  });
  await page.goto('/#/kubernetes/local-test/pods/default');
  const rows = page.getByTestId('k8s-row');
  await expect(rows).toHaveCount(2);
  const card = await open(page);
  await rows.filter({ hasText: 'inventory' }).click();
  await expect(page.getByTestId('k8s-drawer')).toHaveCount(0);
  await expect(card).toContainText('inventory');
  const row = rows.filter({ hasText: 'billing' });
  await row.click();
  await expect(card).toContainText('billing');
  await expect(card).not.toContainText('inventory');
  await expect(card.locator('dd').filter({ hasText: /^0$/ })).toBeVisible();
  await capture(page, info, 'pod');
  await escape(page, row);
  await row.press('Enter');
  await expect(page.getByTestId('k8s-drawer')).toBeVisible();
});

test('table inspection clears stale metadata while a second object loads', async ({ page }, info) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base);
  const name = 'Tables ' + workspace;
  const id = await seedMockDbConnection(ctx, base, workspace, name);
  await ctx.dispose();
  await mockDbRoutes(page, id);
  await setup(page, workspace);
  await page.goto('/#/database');
  await page.locator('.conn-list .tr-title', { hasText: name }).dblclick();
  const tree = page.getByRole('tree', { name: 'Schema' });
  await tree.getByRole('button', { name: 'Expand shop' }).click();
  await tree.getByRole('button', { name: 'Expand Tables' }).first().click();
  const inspect = async (table: string) => {
    await tree.locator('.node-label', { hasText: new RegExp('^' + table) }).first().click({ button: 'right' });
    await page.getByRole('menuitem', { name: 'Open structure', exact: true }).click();
  };
  await tree.locator('.node-label', { hasText: /^orders/ }).first().click();
  const card = await open(page);
  await expect(card).toContainText('Open preview');
  await capture(page, info, 'preview');
  await inspect('orders');
  await expect(card.getByRole('heading', { name: 'orders' })).toBeVisible();
  let release!: () => void;
  const wait = new Promise<void>(resolve => { release = resolve; });
  await page.route('**/db/object', async route => { await wait; await route.fallback(); });
  try {
    await inspect('customers');
    await expect(card).not.toContainText('orders');
  } finally { release(); }
  await expect(card.getByRole('heading', { name: 'customers' })).toBeVisible();
  await capture(page, info, 'table');
  await escape(page, tree.locator('[data-node-id][aria-selected="true"]'));
});
