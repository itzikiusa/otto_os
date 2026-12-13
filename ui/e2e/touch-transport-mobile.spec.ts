import { expect, test } from '@playwright/test';
import { holdResponse } from './controlled-transport';
import { showThreadList } from './helpers';
import { recordTask } from './interaction-evidence';
import { pointerDestinations } from './layout-sound';
import { apiCtx, seedWorkspace } from './seed';

test.use({ serviceWorkers: 'block' });

test.beforeEach(async ({ page }, info) => {
  test.skip(!['iphone-portrait', 'android-phone'].includes(info.project.name), 'iOS and Android phone');
  await page.addInitScript(() => localStorage.setItem('otto_firstrun_dismissed', '1'));
});

test('a transparent overlay stealing a menu tap is identified even with zero overflow', async ({ page }) => {
  await page.setContent(`<meta name="viewport" content="width=device-width">
    <button role="menuitem" id="refresh" style="width:160px;height:44px">Refresh</button>
    <div id="interceptor" style="position:absolute;top:8px;left:8px;width:50px;height:44px;opacity:0"></div>`);
  expect(await page.evaluate(() => document.body.scrollWidth <= innerWidth)).toBe(true);
  const item = page.getByRole('menuitem');
  const hits = await pointerDestinations(item);
  expect(hits).toHaveLength(5);
  expect(hits.filter(h => !h.ok).map(h => [h.point, h.target, h.received])).toEqual([
    ['top left', 'button refresh', 'div interceptor'], ['bottom left', 'button refresh', 'div interceptor'],
  ]);
  await page.locator('#interceptor').evaluate(el => el.remove());
  await recordTask(page, 'Menu after removing transparent sibling', { completed: true }, item);
});

test('a stale pending approval and an older history query never overwrite newer results', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const workspace_id = await seedWorkspace(ctx, base, 'Hold inbox reads');
  await ctx.dispose();
  await page.addInitScript(id => localStorage.setItem('otto_workspace', id), workspace_id);
  const row = (id: string, title: string) => ({
    id, workspace_id, title, cwd: '/tmp', provider: 'codex', created_by: 'fixture',
    access_mode: 'approval-required', status: 'idle', created_at: '2026-11-12T06:00:00Z',
    last_active_at: '2026-11-12T06:00:00Z', last_sequence: 1, meta: {},
  });
  let waiting = true;
  const rows = Array.from({ length: 499 }, (_, i) => row('historic-' + i, 'Thread ' + i));
  const list = () => [{
    ...row('review', 'Waiting on review'), status: waiting ? 'awaiting_permission' : 'working',
    last_active_at: '2026-11-13T06:00:00Z', last_sequence: waiting ? 2 : 4,
  }, ...rows];
  await page.route('**/api/v1/runtime-sessions', r => r.fulfill({ json: list() }));
  await page.route(/\/runtime-sessions\/(?:review|historic-\d+)$/, r => r.fulfill({
    json: list().find(row => r.request().url().endsWith('/' + row.id)),
  }));
  await page.route(/\/runtime-sessions\/(?:review|historic-\d+)\/events\?/, r => r.fulfill({
    json: { kind: 'events', events: [], last_sequence: waiting ? 2 : 4 },
  }));
  const approval = await holdResponse(page, {
    path: /\/runtime-sessions\/review\/events\?.*tail_turns=1&compact=1/,
    scope: workspace_id + '/review/2',
  });
  await page.goto('/#/threads');
  await showThreadList(page);
  await approval.pending;
  const review = page.getByTestId('thread-row-review').first();
  await expect(review).toHaveAttribute('data-state', 'needs-you');
  waiting = false;
  await page.getByRole('button', { name: 'More actions', exact: true }).tap();
  await page.getByRole('menuitem', { name: /Refresh threads and git/ }).tap();
  await expect(review).toContainText('Working');
  await approval.release({ kind: 'snapshot', snapshot_sequence: 2, snapshot: {
    runtime_requests: [{ id: 'old-approval', kind: 'permission', status: 'pending' }],
  } });
  await page.route(/\/runtime-sessions\?browse=true/, r => r.fulfill({ json: {
    rows: new URL(r.request().url()).searchParams.get('q') === 'latest'
      ? [row('latest', 'Latest result')] : [row('initial', 'Original page')], more: false,
  } }));
  const history = await holdResponse(page, { path: /\/runtime-sessions\?browse=true&q=older/, scope: workspace_id + '/older' });
  await page.getByTestId('threads-browse-all').tap();
  const search = page.getByRole('searchbox', { name: /Search all thread titles/ });
  await search.fill('older');
  await history.pending;
  await search.fill('latest');
  const dialog = page.getByRole('dialog', { name: 'Search all threads' });
  await expect(dialog.locator('.result:enabled')).toContainText('Latest result');
  await history.release({ rows: [row('obsolete', 'Obsolete result')], more: false });
  await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
  await expect(dialog.locator('.result:enabled')).toContainText('Latest result');
  await expect(search).toHaveValue('latest');
  await recordTask(page, 'Latest history query', { completed: true }, dialog.locator('.result:enabled'));
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  await expect(review).toContainText('Working');
  await expect(review).not.toContainText('Approval');
});

test('dependency failures keep recovery separate from task completion', async ({ page }) => {
  const status = /\/api\/v1\/phone\/status$/;
  const pairing = await holdResponse(page, { path: status, scope: 'Settings / Phone access' });
  await page.goto('/#/settings/phone-access');
  await pairing.pending;
  await pairing.release({ installed: false, devices: [] });
  await expect(page.getByText('Tailscale isn’t installed')).toBeVisible();
  const retry = page.getByRole('button', { name: 'Check again' });
  await retry.scrollIntoViewIfNeeded();
  await recordTask(page, 'Pair phone without Tailscale', {
    completed: false, dependency: 'Mac Tailscale service', nextStep: 'Install Tailscale on the Mac', offline: 'unavailable',
  }, retry);
  const expired = await holdResponse(page, { path: status, scope: 'Settings / Phone access recheck' });
  await retry.tap();
  await expired.pending;
  await expired.fail(401, 'Expired session');
  await expect(page.getByText(/Your session expired/)).toBeVisible();
  await recordTask(page, 'Refresh device status after session expires', {
    completed: false, dependency: 'Expired session', nextStep: 'Sign in again', offline: 'unavailable',
  });
  const provider = await holdResponse(page, { path: '**/api/v1/providers/models', scope: 'Settings / Providers' });
  await page.evaluate(() => { location.hash = '#/settings/providers'; });
  await provider.pending;
  await provider.fail(503, 'Provider CLI missing. Install it on this Mac.');
  await expect(page.getByText(/Provider CLI missing/).first()).toBeVisible();
  const builtIn = page.getByLabel('PR & commit draft model');
  await expect(builtIn).toBeEnabled();
  await expect(builtIn.locator('option').first()).toHaveText('Fastest (haiku)');
  expect(await builtIn.locator('option').count()).toBeGreaterThan(1);
  await recordTask(page, 'Read unavailable provider catalog', {
    completed: false, dependency: 'Missing provider CLI', nextStep: 'Install provider on Mac', offline: 'worked',
    offlineRoute: 'The built-in draft model list remained readable without the catalog.',
  });
});
