import { expect, test, type Locator, type Page, type TestInfo } from '@playwright/test';
import { mockDbRoutes, seedMockDbConnection } from './db-mock';
import { apiCtx, seedWorkspace } from './seed';
import { audit } from './accessibility';
import { expectFullyInViewport } from './helpers';

test.use({ serviceWorkers: 'block', reducedMotion: 'reduce' });
test.setTimeout(65_000);

const privateDetail = 'Example workspace /tmp/demo user@example.invalid';

async function setup(page: Page, scheme: 'light' | 'dark') {
  const { ctx, base } = await apiCtx();
  const wid = await seedWorkspace(ctx, base, 'Example workspace');
  await ctx.dispose();
  await page.addInitScript(({ wid, scheme }) => {
    localStorage.setItem('otto_workspace', wid);
    localStorage.setItem('otto_scheme', scheme);
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem('otto_firstrun_dismissed', '1');
    const writes: string[] = [];
    Object.defineProperty(window, '__copies', { value: writes });
    Object.defineProperty(navigator, 'clipboard', { value: { writeText: async (text: string) => { writes.push(text); } } });
    const old = document.execCommand.bind(document);
    document.execCommand = (command, ...args) => {
      if (command !== 'copy') return old(command, ...args);
      writes.push((document.activeElement as HTMLTextAreaElement).value);
      return true;
    };
  }, { wid, scheme });
  return wid;
}

const copies = (page: Page) => page.evaluate(() => (window as Window & { __copies?: string[] }).__copies);

async function preview(page: Page, info: TestInfo, region: Locator, expected: object) {
  const trigger = region.getByRole('button', { name: 'Review diagnostics' });
  const modal = page.getByRole('dialog', { name: 'Review diagnostics' });
  await trigger.press('Enter');
  await expectFullyInViewport(page, modal);
  await expect(modal).not.toContainText(privateDetail);
  const text = JSON.stringify(expected, null, 2);
  await expect(modal).toContainText(text);
  await audit(page, info, 'diagnostics');
  await page.keyboard.press('Escape');
  await expect(trigger).toBeFocused();
  expect(await copies(page)).toEqual([]);
  await trigger.press('Enter');
  const copy = modal.getByRole('button', { name: 'Copy', exact: true });
  await expectFullyInViewport(page, copy);
  await copy.click();
  await expect.poll(() => copies(page)).toEqual([text]);
  await expect(modal).toBeHidden();
}

for (const scheme of ['light', 'dark'] as const) {
  test('connection loads distinguish denial, unsupported, invalid, stale and offline in ' + scheme, async ({ page }, info) => {
    const wid = await setup(page, scheme);
    let status = 403;
    await page.route('**/workspaces/' + wid + '/connection-sections', route => route.fulfill({ json: [] }));
    await page.route('**/brokers/clusters', route => route.fulfill({ json: [] }));
    await page.route('**/workspaces/' + wid + '/connections', route => {
      if (status === 0) return route.abort('failed');
      if (status === 200) return route.fulfill({ json: [] });
      return route.fulfill({ status, json: { code: 'unavailable', message: privateDetail } });
    });
    await page.goto('/#/connections');
    const error = page.getByTestId('load-error').filter({ hasText: 'Couldn’t load connections' });
    await expect(error).toContainText('Ask an administrator');
    await expect(page.locator('body')).not.toContainText(privateDetail);
    await page.setViewportSize({ width: 390, height: 812 });
    const review = error.getByRole('button', { name: 'Review diagnostics' });
    await expectFullyInViewport(page, review);
    expect(await review.evaluate(e => e.getBoundingClientRect().height)).toBeGreaterThanOrEqual(44);
    await preview(page, info, error, { source: 'connections', operation: 'load', cause: 'denied', http_status: 403 });
    for (const [code, advice] of [[501, 'Check its version'], [422, 'filters'], [412, 'latest version'], [0, 'can’t reach the daemon']] as const) {
      status = code;
      await error.getByRole('button', { name: 'Retry' }).press('Enter');
      await expect(error).toContainText(advice);
      await expect(error).toHaveCount(1);
      await expect(page.locator('.toast').filter({ hasText: /load connections|Example workspace/ })).toHaveCount(0);
      await expect(error).not.toContainText(privateDetail);
    }
    await audit(page, info, 'offline');
    status = 200;
    await error.getByRole('button', { name: 'Retry' }).click();
    await expect(error).toHaveCount(0);
    await expect(page.getByText('No connections yet')).toBeVisible();
    expect(await page.pageErrors()).toEqual([]);
  });

  test('API stale diagnostics omit draft and request names and keep the selection in ' + scheme, async ({ page }, info) => {
    await setup(page, scheme);
    let fail = false;
    const writes: string[] = [];
    const one = { id: 'one', name: 'Private demo', url: 'https://example.invalid/ping', method: 'GET', collection_id: null };
    await page.route('**/api-client/**', route => {
      if (route.request().method() !== 'GET') {
        writes.push(route.request().method());
        return route.abort();
      }
      const path = new URL(route.request().url()).pathname;
      if (path.endsWith('/requests/summaries')) {
        if (fail) return route.fulfill({ status: 503, json: { code: 'internal', message: privateDetail } });
        return route.fulfill({ json: [one] });
      }
      if (path.endsWith('/requests/one')) return route.fulfill({ json: { ...one, headers: [], query: [], body_mode: 'none', body: '', auth: { type: 'none' } } });
      return route.fulfill({ json: [] });
    });
    await page.goto('/#/api');
    const tree = page.getByRole('tree', { name: 'Collections' });
    await expect(tree).toContainText('Private demo');
    const editor = page.getByLabel('Request URL', { exact: true });
    const draft = 'https://example.invalid/local-edit';
    await editor.fill(draft);
    fail = true;
    await page.getByRole('button', { name: 'Collections actions' }).click();
    await page.getByRole('menuitem', { name: 'Refresh collections' }).click();
    const stale = page.getByTestId('load-stale');
    await expect(stale).toContainText('showing the last good load');
    await expect(stale).not.toContainText(privateDetail);
    await expect(page.locator('[title*="user@example.invalid"]')).toHaveCount(0);
    await preview(page, info, stale, { source: 'api_lists', operation: 'refresh', cause: 'unavailable', http_status: 503 });
    await audit(page, info, 'preserved');
    fail = false;
    await stale.getByRole('button', { name: 'Retry' }).click();
    await expect(stale).toHaveCount(0);
    await expect(tree).toContainText('Private demo');
    await expect(editor).toHaveValue(draft);
    expect(writes).toEqual([]);
    expect(await page.pageErrors()).toEqual([]);
  });
}

test('saved query timeout retains an editable draft and shares no SQL or connection details', async ({ page }, info) => {
  const wid = await setup(page, 'dark');
  const { ctx, base } = await apiCtx();
  const conn = await seedMockDbConnection(ctx, base, wid, 'Private reports');
  await ctx.dispose();
  await mockDbRoutes(page, conn);
  let fail = true;
  await page.route('**/workspaces/' + wid + '/db/saved-queries', r => fail
    ? r.fulfill({ status: 504, json: { code: 'timeout', message: privateDetail } })
    : r.fulfill({ json: [] }));
  await page.goto('/#/database/' + conn);
  const editor = page.locator('.qe-edit .cm-content').first();
  await editor.click();
  await page.keyboard.press('ControlOrMeta+a');
  await page.keyboard.insertText('SELECT 1 AS unsent');
  await page.getByRole('tablist', { name: 'Sidebar view' }).getByRole('tab', { name: 'Saved', exact: true }).click();
  const error = page.getByTestId('load-error').filter({ hasText: 'Couldn’t load saved queries' });
  await expect(error).toContainText('timed out');
  await preview(page, info, error, { source: 'saved_queries', operation: 'load', cause: 'timeout', http_status: 504 });
  fail = false;
  await error.getByRole('button', { name: 'Retry' }).press('Enter');
  await expect(error).toHaveCount(0);
  await expect(page.getByText('No saved queries', { exact: true })).toBeVisible();
  await expect(editor).toContainText('SELECT 1 AS unsent');
  expect(await page.pageErrors()).toEqual([]);
});

for (const [scheme, direction] of [['light', 'ltr'], ['dark', 'rtl']] as const) {
  test('database tab controls stay aligned and separate in ' + scheme + ' ' + direction, async ({ page }, info) => {
    const wid = await setup(page, scheme);
    const { ctx, base } = await apiCtx();
    const ids = await Promise.all(['Reports', 'Archive'].map(name => seedMockDbConnection(ctx, base, wid, name)));
    await ctx.dispose();
    await page.addInitScript(dir => localStorage.setItem('otto_direction', dir), direction);
    for (const id of ids) await mockDbRoutes(page, id);
    await page.goto('/#/database/' + ids[0]);
    const connections = page.getByRole('tablist', { name: 'Open connections' });
    await expect(connections.getByRole('tab', { selected: true })).toHaveText('Reports');
    await page.evaluate(id => location.hash = '#/database/' + id, ids[1]);
    const second = connections.getByRole('tab', { name: 'Archive' });
    await expect(second).toHaveAttribute('aria-selected', 'true');
    await second.press('Home');
    await expect(connections.getByRole('tab', { name: 'Reports' })).toBeFocused();
    await expect(page.locator('html')).toHaveAttribute('dir', direction);
    const queries = page.getByRole('tablist', { name: 'Query tabs' });
    const tabs = queries.getByRole('tab');
    const add = page.getByRole('button', { name: 'New query tab' });
    await add.click();
    await add.click();
    await expect(tabs).toHaveCount(3);
    for (const bar of [connections, queries]) await expect(bar.getByRole('button')).toHaveCount(0);
    await tabs.first().press(direction === 'ltr' ? 'ArrowRight' : 'ArrowLeft');
    await expect(tabs.nth(1)).toBeFocused();
    await expect(tabs.nth(1)).toHaveAttribute('aria-selected', 'true');
    await tabs.nth(1).dblclick();
    const input = page.getByRole('textbox', { name: 'Rename query tab' });
    await expect(input).toBeFocused();
    await input.fill('Review');
    await input.press('Enter');
    await expect(tabs.nth(1)).toHaveText('Review');
    await tabs.first().click({ button: 'right' });
    await page.getByRole('menuitem', { name: 'Pin tab', exact: true }).click();
    const close = page.getByRole('button', { name: 'Close Review', exact: true });
    await expect(page.locator('.qe-tab-actions').first().getByRole('button')).toHaveCount(0);
    await second.hover();
    await expect(page.getByRole('group', { name: 'Actions for Archive' })).toHaveCSS('opacity', '1');
    for (const [control, chip] of [
      [close, page.locator('.qe-tab').nth(1)],
      [page.getByRole('button', { name: 'Close connection tab Archive' }), page.locator('.conn-tab').nth(1)],
    ]) {
      const box = (await control.boundingBox())!;
      const cell = (await chip.boundingBox())!;
      expect(box.x).toBeGreaterThanOrEqual(cell.x);
      expect(box.x + box.width).toBeLessThanOrEqual(cell.x + cell.width);
      await expectFullyInViewport(page, control);
    }
    await audit(page, info, 'tabs');
    await close.click();
    await expect(tabs).toHaveCount(2);
    await expect(queries.getByText('Review')).toHaveCount(0);
    await tabs.last().press('Delete');
    await expect(tabs).toHaveCount(1);
    await expect(tabs.first()).toBeFocused();
    await page.getByRole('button', { name: 'Close connection tab Archive' }).click();
    await expect(connections.getByRole('tab', { selected: true })).toHaveText('Reports');
    expect(await page.pageErrors()).toEqual([]);
  });
}
