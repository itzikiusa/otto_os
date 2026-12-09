import { test, expect } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { pickMenuItem } from './helpers';

// Import from another tool: a row that reads as production arrives as
// Production (badge, red rail, typed-name confirm), not as an unguarded Dev.
test.use({ serviceWorkers: 'block' });

let workspaceId = '';
test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  workspaceId = await seedWorkspace(ctx, base);
  await ctx.dispose();
});
test.beforeEach(async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  await page.addInitScript((w) => localStorage.setItem('otto_workspace', w as string), workspaceId);
});

const NCX = '<?xml version="1.0"?><Connections Ver="1.5"><Connection ConnectionName="orders" ConnType="1" Host="db1" Password="B75D320B6211468D63EB3B67C9E85933"/></Connections>';
const ncxRows = [
  { source: 'navicat', name: 'orders', kind: 'mysql', params: { host: 'db1.internal', user: 'app', tls: { mode: 'required', verify: false } }, supported: true, needs_password: false, saved_password: 'B75D320B6211468D63EB3B67C9E85933', note: 'TLS on, certificate not verified' },
  { source: 'navicat', name: 'billing', kind: 'postgres', params: { host: 'db2.internal', user: 'pg' }, supported: true, needs_password: true },
  { source: 'navicat', name: 'legacy-ora', kind: null, params: {}, supported: false, needs_password: false, note: 'Oracle is not supported by Otto' },
];
const saved = (id: string, name: string, kind: string, params: Record<string, unknown>) => ({ id, workspace_id: null, name, kind, params, secret_ref: null, first_command: null, section_id: null, environment: 'dev', read_only: false, created_by: 'u', created_at: '2026-12-08T00:00:00Z' });

async function openNavicatPreview(page: import('@playwright/test').Page) {
  await page.route('**/connections/import/sources', (r) => r.fulfill({ json: [{ source: 'dbeaver', label: 'DBeaver', present: false }] }));
  let scanBody: { content?: string } | null = null;
  await page.route('**/connections/import/scan', async (r) => {
    scanBody = r.request().postDataJSON();
    await r.fulfill({ json: { source: 'navicat', path: null, connections: ncxRows, warnings: [] } });
  });
  await page.goto('/#/connections');
  await pickMenuItem(page, () => page.getByTestId('page-header').getByRole('button', { name: /More/ }).click(), 'Import connections…');
  const dialog = page.getByRole('dialog', { name: 'Import connections' });
  const chooser = page.waitForEvent('filechooser');
  await dialog.getByRole('button', { name: /From a file/ }).click();
  await (await chooser).setFiles({ name: 'connections.ncx', mimeType: 'application/xml', buffer: Buffer.from(NCX) });
  await expect.poll(() => scanBody?.content).toContain('<Connections');
  return dialog;
}

test('a picked Navicat file previews which passwords go to the Keychain, then asks for the missing ones (C-457, C-458, C-469)', async ({ page }) => {
  const dialog = await openNavicatPreview(page);
  await expect(dialog.getByText('connections.ncx', { exact: true })).toBeVisible();
  await expect(dialog.getByText('Password → Keychain')).toHaveCount(1);
  await expect(dialog.getByText('Needs password')).toHaveCount(1);
  await expect(dialog.getByText('TLS on, certificate not verified')).toBeVisible();
  await expect(dialog.getByLabel(/Save 1 password from this file in the Keychain/)).toBeChecked();
  let body: { connections: { name: string; saved_password?: string }[] } | null = null;
  await page.route('**/connections/import/create', async (r) => {
    body = r.request().postDataJSON();
    await r.fulfill({ json: { created: [saved('c-orders', 'orders', 'mysql', ncxRows[0].params), saved('c-billing', 'billing', 'postgres', ncxRows[1].params)], updated: [], skipped: [], failed: [] } });
  });
  let patch: { secret?: string; name?: string } | null = null;
  await page.route('**/connections/c-billing', async (r) => {
    patch = r.request().postDataJSON();
    await r.fulfill({ json: saved('c-billing', 'billing', 'postgres', ncxRows[1].params) });
  });
  // The create is mocked, so the list read answers what it would have made.
  await page.route(/\/workspaces\/[^/]+\/connections$/, (r) => (body && r.request().method() === 'GET' ? r.fulfill({ json: [saved('c-orders', 'orders', 'mysql', ncxRows[0].params), saved('c-billing', 'billing', 'postgres', ncxRows[1].params)] }) : r.fallback()));
  await dialog.getByRole('button', { name: /Import 2 selected/ }).click();
  await expect.poll(() => body?.connections.map((c) => [c.name, c.saved_password ?? null])).toEqual([['orders', 'B75D320B6211468D63EB3B67C9E85933'], ['billing', null]]);
  await expect(page.getByText('No connections yet')).toHaveCount(0);
  // Only the row that arrived without a password is listed.
  await expect(dialog.getByLabel('Password for billing')).toBeVisible();
  await expect(dialog.getByLabel('Password for orders')).toHaveCount(0);
  await dialog.getByLabel('Password for billing').fill('fixture-pw');
  await dialog.getByRole('button', { name: 'Save' }).click();
  await expect.poll(() => patch).toMatchObject({ name: 'billing', secret: 'fixture-pw' });
  await expect(dialog.getByText('Saved')).toBeVisible();
  if (process.env.OTTO_SHOTS_DIR) await page.screenshot({ path: `${process.env.OTTO_SHOTS_DIR}/navicat-passwords-step-light-1280.png` });
});

for (const [scheme, width] of [['light', 1280], ['dark', 1280], ['dark', 390]] as const) {
  test(`Navicat import preview screenshot (${scheme}, ${width}px)`, async ({ page }) => {
    await page.setViewportSize({ width, height: 860 });
    await page.addInitScript((s) => { localStorage.setItem('otto_theme', 'native'); localStorage.setItem('otto_scheme', s); }, scheme);
    const dialog = await openNavicatPreview(page);
    await expect(dialog.getByText('Password → Keychain')).toBeVisible();
    const dir = process.env.OTTO_SHOTS_DIR;
    if (dir) await page.screenshot({ path: `${dir}/navicat-preview-${scheme}-${width}.png` });
  });
}

test('imported rows default their environment from the name, and the create body carries it (C-455)', async ({ page }) => {
  const row = (name: string, host: string) => ({ source: 'dbeaver', name, kind: 'mysql', params: { host }, supported: true, needs_password: true });
  await page.route('**/connections/import/sources', (r) => r.fulfill({ json: [{ source: 'dbeaver', label: 'DBeaver', present: true, path: '/x', count: 2 }] }));
  await page.route('**/connections/import/scan', (r) => r.fulfill({ json: { source: 'dbeaver', path: '/x', connections: [row('orders-prod', 'db1.internal'), row('orders-dev', 'db2.internal')], warnings: [] } }));
  let body: { connections: { name: string; environment?: string }[] } | null = null;
  await page.route('**/connections/import/create', async (r) => {
    body = r.request().postDataJSON();
    await r.fulfill({ json: { created: [], updated: [], skipped: [], failed: [] } });
  });
  await page.goto('/#/connections');
  await pickMenuItem(page, () => page.getByTestId('page-header').getByRole('button', { name: /More/ }).click(), 'Import connections…');
  const dialog = page.getByRole('dialog', { name: 'Import connections' });
  await dialog.getByRole('button', { name: /DBeaver/ }).click();
  await expect(dialog.getByLabel('Environment for orders-prod')).toHaveValue('prod');
  await expect(dialog.getByLabel('Environment for orders-dev')).toHaveValue('dev');
  await dialog.getByLabel('Environment for orders-dev').selectOption('staging');
  await dialog.getByRole('button', { name: /Import 2 selected/ }).click();
  await expect.poll(() => body?.connections.map((c) => [c.name, c.environment])).toEqual([['orders-prod', 'prod'], ['orders-dev', 'staging']]);
});

test('the list behind the dialog shows the imported connections without a reload', async ({ page }) => {
  // The real daemon creates the row (no password, so nothing touches the Keychain).
  // Connection profiles are global to the test daemon: a unique name, and no assumption the list starts empty.
  const name = `imported-${Math.random().toString(36).slice(2, 8)}`;
  const row = { source: 'navicat', name, kind: 'redis', params: { host: 'cache.internal', port: 6379 }, supported: true, needs_password: false, folder: 'Caches' };
  await page.route('**/connections/import/sources', (r) => r.fulfill({ json: [{ source: 'dbeaver', label: 'DBeaver', present: false }] }));
  await page.route('**/connections/import/scan', (r) => r.fulfill({ json: { source: 'navicat', path: null, connections: [row], warnings: [] } }));
  await page.goto('/#/connections');
  await pickMenuItem(page, () => page.getByTestId('page-header').getByRole('button', { name: /More/ }).click(), 'Import connections…');
  const dialog = page.getByRole('dialog', { name: 'Import connections' });
  const chooser = page.waitForEvent('filechooser');
  await dialog.getByRole('button', { name: /From a file/ }).click();
  await (await chooser).setFiles({ name: 'connections.ncx', mimeType: 'application/xml', buffer: Buffer.from(NCX) });
  await dialog.getByRole('button', { name: /Import 1 selected/ }).click();
  await expect(dialog).toHaveCount(0);
  await expect(page.locator('.conn-row', { hasText: name })).toBeVisible();
});
