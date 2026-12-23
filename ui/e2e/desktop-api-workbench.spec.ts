import { test, expect, type Locator, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { expectFullyInViewport, expectNoHorizontalOverflow, openApiRequestName, openPage, renameOpenApiRequest } from './helpers';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block' });

// Composite the placeholder over the actual field and pane backgrounds.
// Canvas handles computed RGB, color-mix and alpha without a CSS parser.
async function expectReadablePlaceholder(field: Locator) {
  const { name, ratio } = await field.evaluate(input => {
    const canvas = document.createElement('canvas');
    canvas.width = canvas.height = 1;
    const ctx = canvas.getContext('2d')!;
    const luminance = () => {
      const [r, g, b] = Array.from(ctx.getImageData(0, 0, 1, 1).data, c => c / 255)
        .map(v => v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4);
      return r * 0.2126 + g * 0.7152 + b * 0.0722;
    };
    const ancestors: Element[] = [];
    for (let node: Element | null = input; node; node = node.parentElement) ancestors.unshift(node);
    for (const node of ancestors) {
      ctx.fillStyle = getComputedStyle(node).backgroundColor;
      ctx.fillRect(0, 0, 1, 1);
    }
    const background = luminance();
    const placeholder = getComputedStyle(input, '::placeholder');
    ctx.fillStyle = placeholder.color;
    ctx.globalAlpha = Number(placeholder.opacity);
    ctx.fillRect(0, 0, 1, 1);
    const text = luminance();
    return { name: input.getAttribute('aria-label'), ratio: (Math.max(text, background) + .05) / (Math.min(text, background) + .05) };
  });
  console.log('API placeholder contrast', name, ratio.toFixed(2));
  expect(ratio, name ?? 'placeholder').toBeGreaterThanOrEqual(4.5);
}

async function fixture(page: Page, empty = false) {
  const { ctx, base } = await apiCtx();
  const workspace_id = await seedWorkspace(ctx, base).finally(() => ctx.dispose());
  await taskTheme(page);
  await page.addInitScript(id => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_right_open', '0');
    localStorage.setItem('otto_rail_expanded', '0');
  }, workspace_id);
  const created_at = '2026-09-01T10:00:00Z';
  const collections = ['Orders', 'Customers', 'Billing'].map((name, position) =>
    ({ workspace_id, id: 'group-' + position, name, position, parent_id: null, created_at }));
  const requests = [
    ['List orders', 'GET', 'orders'], ['Get order', 'GET', 'orders/4218'],
    ['Create order', 'POST', 'orders'], ['Cancel order', 'DELETE', 'orders/4218'],
    ['List customers', 'GET', 'customers'], ['Update customer', 'PATCH', 'customers/518'],
    ['Add a customer', 'POST', 'customers'], ['Get addresses', 'GET', 'customers/518/addresses'],
    ['List invoices', 'GET', 'invoices'], ['Create invoice', 'POST', 'invoices'],
    ['Payment methods', 'GET', 'payment-methods'], ['Create refund', 'POST', 'refunds'],
  ].map(([name, method, path], i) => ({
    id: 'req-' + i, workspace_id, name, method, url: '{{host}}/v1/' + path,
    collection_id: collections[Math.floor(i / 4)].id, position: i, created_at, updated_at: created_at,
    query: i ? [] : [
      { key: 'status', value: 'shipped', enabled: true },
      { key: 'limit', value: '25', enabled: true },
      { key: 'currency', value: 'EUR', enabled: false },
    ],
    headers: [{ key: 'Accept', value: 'application/json' }], auth: { type: 'none' },
    body_mode: 'none', body: '', auth_type: 'none', has_ssh: false, agent_authored: false,
  }));
  const environments = ['Staging', 'Sandbox', 'Production', ...Array.from({length: 16}, (_, i) => 'Preview ' + (i + 1))]
    .map((name, i) => ({
      id: 'env-' + i, workspace_id, created_at, name, is_active: !i, secret_keys: [],
      variables: { host: 'https://store.example.invalid', region: 'eu-west', ...(i === 2 ? { live_account: 'shop' } : {}) },
    }));
  const history = [200, 502, 204, null].map((status, i) => ({
    id: 'history-' + i, workspace_id, method: requests[i].method, url: requests[i].url,
    status, duration_ms: i * 12 + 21, executed_at: created_at, request_id: requests[i].id,
    source: { kind: 'user', session_id: null, via: null },
  }));
  const body = JSON.stringify({ orders: [
    { id: 4218, status: 'shipped', items: 3, total: { amount: 147.55, currency: 'EUR' } },
    { id: 4217, status: 'shipped', items: 1, total: { amount: 82.50, currency: 'USD' } },
  ], page: 1, has_more: false });
  const calls: string[] = [];
  let fail = false;
  await page.route('**/api-client/**', route => {
    const req = route.request();
    const path = new URL(req.url()).pathname.split('/api-client/')[1];
    if (path === 'execute') {
      calls.push(req.postData() ?? '');
      if (fail) return route.fulfill({ status: 502, json: { message: 'Server unavailable' } });
      return route.fulfill({ json: {
        status: 200, status_text: 'OK', duration_ms: 84, body, size_bytes: body.length, body_base64: '',
        content_type: 'application/json; charset=utf-8', too_large: false, truncated: false, trace: [],
        headers: [{ key: 'Content-Type', value: 'application/json' }, { key: 'Cache-Control', value: 'no-cache' }],
      } });
    }
    if (path === 'environments/env-1/activate') return route.fulfill({ json: {} });
    if (path === 'collections') return route.fulfill({ json: empty ? [] : collections });
    if (path === 'environments') return route.fulfill({ json: empty ? [] : environments });
    if (path === 'requests/summaries') return route.fulfill({ json: empty ? [] : requests });
    if (path.startsWith('requests/req-')) return route.fulfill({ json: requests.find(r => path.endsWith('/' + r.id)) });
    if (path.startsWith('requests/')) return route.fulfill({ status: 404, json: { message: 'Request not found' } });
    if (path === 'history/summaries') return route.fulfill({ json: empty ? [] : history });
    if (path === 'history/history-1') return route.fulfill({ json: {
      ...history[1], request: { ...requests[1], environment_id: 'env-1' }, response: { status: 502, body: 'Archived failure' },
    } });
    return req.method() === 'GET' ? route.continue() : route.abort();
  });
  await openPage(page, 'api');
  return { calls, fail: (value: boolean) => { fail = value; } };
}

test('find a saved request, edit parameters, send once, inspect JSON, then recover from failure', async ({ page }) => {
  await page.setViewportSize({ width: 1360, height: 900 });
  const f = await fixture(page);
  const search = page.getByLabel('Search collections and requests');
  const method = page.locator('.method-filter');
  await search.fill('billing refund');
  await method.click();
  await page.getByRole('menuitemcheckbox', { name: 'POST', exact: true }).click();
  await expect(method).toHaveAccessibleName('Filter by method: POST');
  await expect(page.locator('.req-open')).toHaveCount(1);
  await search.press('Enter');
  await expect(openApiRequestName(page)).toHaveText('Create refund');
  await search.press('Escape');
  await expect(method).toHaveAccessibleName('Filter by method');
  await page.locator('.req-open', { hasText: 'List orders' }).click();
  const url = page.getByLabel('Request URL', { exact: true });
  await expect(url).toHaveValue('{{host}}/v1/orders?status=shipped&limit=25');
  const limit = page.locator('.kv-val').nth(1);
  await limit.fill('2');
  await expect(url).toHaveValue('{{host}}/v1/orders?status=shipped&limit=2');
  expect(f.calls).toEqual([]);
  await limit.press('ControlOrMeta+Enter');
  const response = page.getByRole('region', { name: 'Response', exact: true });
  await expect(response).toContainText('4218');
  await expect(response).toContainText('200');
  await expectFullyInViewport(page, response.getByRole('button', { name: 'Copy', exact: true }));
  expect(f.calls).toHaveLength(1);
  await limit.blur();
  await response.getByRole('button', { name: 'Search the response', exact: true }).click();
  await expectReadablePlaceholder(response.getByLabel('Search response text or JSONPath'));
  await taskEvidence(page, 'api-workbench');
  await page.setViewportSize({ width: 390, height: 844 });
  await expectNoHorizontalOverflow(page);
  await expectFullyInViewport(page, page.getByRole('button', { name: 'Send', exact: true }));
  await taskEvidence(page, 'api-narrow');
  await page.getByRole('navigation', { name: 'Request and response' }).getByRole('button', { name: 'Response' }).click();
  await expect(response).toBeInViewport();
  await expectNoHorizontalOverflow(page);
  await page.setViewportSize({ width: 1360, height: 900 });
  const filter = page.getByLabel('Search response text or JSONPath');
  await filter.fill('$.orders[0].id');
  await expect(response).not.toContainText('4217');
  await expect(response).toContainText('4218');
  await filter.fill('');
  f.fail(true);
  await page.getByRole('button', { name: 'Send', exact: true }).click();
  await expect(response.locator('.failure')).toBeVisible();
  await taskEvidence(page, 'api-failure');
  await expect(limit).toHaveValue('2');
  expect(f.calls).toHaveLength(2);
  f.fail(false);
  await url.press('ControlOrMeta+Enter');
  await expect(response).toContainText('4218');
  expect(f.calls).toHaveLength(3);
});

test('open tabs, environments and prior failures can be searched without sending', async ({ page }) => {
  const f = await fixture(page);
  for (const name of ['Get order', 'Create order', 'Update customer']) {
    await page.locator('.req-open', { hasText: name }).click();
    await expect(openApiRequestName(page)).toHaveText(name);
    // Clean saved tabs are reusable. Keep each of these open as an edited draft.
    await renameOpenApiRequest(page, name + ' draft');
  }
  await page.getByRole('button', { name: 'Find an open request' }).click();
  await page.getByPlaceholder('Find an open request').fill('Get order');
  await page.getByRole('menuitem', { name: /Get order/ }).click();
  await expect(openApiRequestName(page)).toHaveText('Get order draft');
  await page.getByRole('tab', { name: 'History' }).click();
  await page.getByLabel('Filter history by result').selectOption('failed');
  await expect(page.locator('.hist-row')).toHaveCount(2);
  const search = page.getByLabel('Search request history');
  await search.fill('502');
  await expect(page.locator('.hist-row')).toHaveCount(1);
  await search.press('Enter');
  await expect(page.locator('.history-banner')).toContainText('From history');
  await expect(page.locator('.env-mismatch')).toContainText('Sandbox');
  await taskEvidence(page, 'api-history');
  await page.getByRole('button', { name: 'Dismiss environment notice' }).click();
  await expect(page.locator('.env-mismatch')).toHaveCount(0);
  await page.getByRole('button', { name: 'Environment: Staging' }).click();
  await page.getByPlaceholder('Find an environment').fill('Preview 14');
  await expect(page.getByRole('menuitem', { name: 'Preview 14' })).toBeVisible();
  await page.getByRole('menuitem', { name: /Manage environments/ }).click();
  const find = page.getByLabel('Find an environment or variable name');
  await find.fill('live_account');
  await expect(page.getByTestId('api-env-row')).toHaveCount(1);
  await find.press('Enter');
  await expect(page.getByLabel('Value of live_account')).toHaveValue('shop');
  const close = page.getByRole('button', { name: 'Close environments' });
  await expect(close).toBeInViewport({ ratio: 1 });
  await expectFullyInViewport(page, close);
  await taskEvidence(page, 'api-environments');
  await expect(page.getByRole('button', { name: 'Environment: Staging' })).toBeVisible();
  expect(f.calls).toEqual([]);
});

test('an onboarding URL fills a draft and an empty header row stays inert until edited', async ({ page }) => {
  const f = await fixture(page, true);
  const address = 'https://store.example.invalid/v1/orders?limit=2';
  const input = page.getByLabel('URL or curl command');
  await input.fill(address);
  await input.press('Enter');
  await expect(page.getByLabel('Request URL')).toHaveValue(address);
  await expect(page.getByLabel('Parameter name')).toHaveValue('limit');
  await page.locator('.builder').getByRole('tab', { name: /Headers/ }).click();
  const key = page.getByLabel('Header name');
  await expect(key).toHaveValue('');
  await expectReadablePlaceholder(key);
  await expectReadablePlaceholder(page.getByLabel('Value', { exact: true }));
  await expect(page.locator('.kv-row [data-remove-row]')).toHaveCount(0);
  await key.fill('Accept');
  await page.getByLabel('Value', { exact: true }).fill('application/json');
  await page.getByRole('button', { name: 'Remove header Accept' }).click();
  await expect(key).toBeFocused();
  await expect(key).toHaveValue('');
  expect(f.calls).toEqual([]);
});

test('changing the send environment keeps the unsaved editor on its original target', async ({ page }) => {
  const f = await fixture(page);
  const menu = page.getByRole('button', { name: 'Environment: Staging' });
  await menu.click();
  await page.getByRole('menuitem', { name: /Manage environments/ }).click();
  const original = page.getByRole('region', { name: 'Variables in Staging' });
  const region = original.getByLabel('Value of region');
  await region.fill('draft-only');
  await menu.click();
  await page.getByRole('menuitem', { name: 'Sandbox', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Environment: Sandbox' })).toBeVisible();
  await expect(region).toHaveValue('draft-only');
  await page.getByRole('button', { name: 'Close environments' }).click();
  const dialog = page.getByRole('dialog');
  await expect(dialog).toContainText('Staging');
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  await expect(region).toHaveValue('draft-only');
  expect(f.calls).toEqual([]);
});
