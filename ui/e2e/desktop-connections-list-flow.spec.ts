import { test, expect, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { mockDbRoutes, seedMockDbConnection } from './db-mock';
import { pickMenuItem } from './helpers';

// The redesigned Connections flows on the desktop: the list → open → run →
// rows path, and New connection in two steps (paste a URI or pick a kind,
// then that kind's few fields + Test; the rest under More options).
test.use({ serviceWorkers: 'block' });

let workspaceId = '';
test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  workspaceId = await seedWorkspace(ctx, base);
  await ctx.dispose();
});
test.beforeEach(async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  await page.addInitScript((w) => {
    localStorage.setItem('otto_workspace', w as string);
    localStorage.setItem('otto_connhub_filter', 'all');
  }, workspaceId);
});

/** Visible, enabled-or-not interactive controls inside a locator. */
async function controlCount(page: Page, scope: string): Promise<number> {
  return page.locator(scope).evaluate((root) =>
    [...root.querySelectorAll('button, input, select, textarea')].filter((el) => {
      const r = (el as HTMLElement).getBoundingClientRect();
      return r.width > 0 && r.height > 0;
    }).length,
  );
}

test('list → open → run → rows', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const name = `flow-${Date.now()}`;
  const connId = await seedMockDbConnection(ctx, base, workspaceId, name);
  await ctx.dispose();
  await mockDbRoutes(page, connId);
  await page.goto('/#/connections');
  const row = page.locator('.conn-row', { hasText: name });
  await expect(row).toContainText('Not checked');
  await row.getByRole('button', { name: 'Show details for ' + name }).click();
  await expect(page).toHaveURL(/#\/connections$/);
  await expect(page.getByRole('region', { name: 'Connection details' }).getByRole('heading', { name })).toBeVisible();
  await page.keyboard.press('Escape');
  await row.locator('.tr-main').click();
  await expect(page).toHaveURL(new RegExp(`#/database/${connId}$`));
  await expect(page.getByTestId('page-header')).toContainText(name);
  const editor = page.locator('.qe-edit .cm-content');
  await editor.click();
  await page.keyboard.press('ControlOrMeta+A');
  await page.keyboard.insertText('SELECT * FROM shop.orders LIMIT 5');
  await page.keyboard.press('ControlOrMeta+Enter');
  await expect(page.locator('.grid tbody tr').first()).toBeVisible();
  // Back on the list, the row now says what the workbench learned.
  await page.getByRole('button', { name: 'All connections', exact: true }).click();
  await expect(page.locator('.conn-row', { hasText: name })).toContainText(/Connected|Can’t connect|Not checked/);
});

test('opening the list as root makes no capability requests, even on hover', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const tag = `rights-${Date.now()}`;
  const ids: string[] = [];
  for (const n of [1, 2, 3]) ids.push(await seedMockDbConnection(ctx, base, workspaceId, `${tag}-${n}`));
  await ctx.dispose();
  const seen: string[] = [];
  page.on('request', (r) => seen.push(new URL(r.url()).pathname));
  await page.goto('/#/connections');
  await expect(page.locator('.conn-row', { hasText: `${tag}-3` })).toBeVisible();
  // The isolated daemon signs in as root. Since 0.7.5 only non-root users
  // need a resource decision and their checks are lazy on interaction.
  await page.locator('.conn-row', { hasText: tag + '-3' }).hover();
  await page.getByRole('button', { name: 'Actions for ' + tag + '-3' }).focus();
  await page.waitForTimeout(1500); // ui-guards: allow — proves no late per-row request arrives
  expect(seen.filter((p) => ids.some((id) => p.includes(`/access/connection/${id}/`))), 'no per-row access read').toEqual([]);
  expect(seen.filter((p) => p === '/api/v1/access/connection/capabilities/batch'), 'no unnecessary batch read').toHaveLength(0);
});

// The empty library opens a form directly. Give these menu tests one saved
// item without adding a global profile to the daemon shared with other tests.
async function openPopulatedList(page: Page) {
  const row = {
    id: 'menu-example', workspace_id: workspaceId, name: 'Menu example', kind: 'mysql',
    params: { host: 'menu.invalid' }, environment: 'dev', read_only: true, section_id: null,
  };
  await page.route(`**/workspaces/${workspaceId}/connections`, route =>
    route.request().method() === 'GET' ? route.fulfill({ json: [row] }) : route.fallback());
  await page.goto('/#/connections');
  await expect(page.locator('.conn-row', { hasText: row.name })).toBeVisible();
}

test('New connection: pick a kind, then only its fields; the rest folds under More options', async ({ page }) => {
  await openPopulatedList(page);
  await page.getByRole('button', { name: /New connection/ }).first().click();
  await page.getByRole('menuitem', { name: /^Database…/ }).click();
  const dialog = page.getByRole('dialog');
  // Step 1: a URI field and the kinds — nothing else to fill yet.
  await expect(dialog.getByLabel('Paste a connection URI')).toBeVisible();
  for (const k of ['MySQL', 'PostgreSQL', 'ClickHouse', 'MongoDB', 'Redis']) {
    await expect(dialog.getByRole('button', { name: k, exact: true })).toBeVisible();
  }
  await expect(dialog.getByLabel('Host', { exact: true })).toHaveCount(0);
  expect(await controlCount(page, '[role="dialog"]')).toBeLessThanOrEqual(12);
  // Step 2: MySQL's fields + Test; TLS / SSH tunnel stay folded.
  await dialog.getByRole('button', { name: 'MySQL', exact: true }).click();
  for (const label of ['Name', 'Host', 'User', 'Password']) {
    await expect(dialog.getByLabel(label, { exact: false }).first()).toBeVisible();
  }
  await expect(dialog.getByRole('button', { name: 'Test', exact: true })).toBeVisible();
  await expect(dialog.getByLabel('TLS / SSL')).toHaveCount(0);
  await expect(dialog.getByText('SSH tunnel', { exact: false })).toHaveCount(0);
  expect(await controlCount(page, '[role="dialog"]')).toBeLessThanOrEqual(16);
  await dialog.getByRole('button', { name: /More options/ }).click();
  await expect(dialog.getByLabel('TLS / SSL')).toBeVisible();
  await expect(dialog.getByText('SSH tunnel', { exact: false }).first()).toBeVisible();
});

test('New connection: Esc closes an untouched form, asks before discarding a typed one (C-552)', async ({ page }) => {
  await openPopulatedList(page);
  const open = async () => {
    await page.getByRole('button', { name: /New connection/ }).first().click();
    await page.getByRole('menuitem', { name: /^Database…/ }).click();
    await page.getByRole('dialog').getByRole('button', { name: 'MySQL', exact: true }).click();
  };
  await open();
  await page.keyboard.press('Escape');
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await open();
  await page.getByRole('dialog').getByLabel('Host', { exact: true }).fill('db.internal');
  await page.keyboard.press('Escape');
  const ask = page.getByRole('dialog', { name: /Discard unsaved changes/ });
  await expect(ask).toBeVisible();
  await ask.getByRole('button', { name: /Cancel|Keep/ }).click();
  await expect(page.getByRole('dialog').getByLabel('Host', { exact: true })).toHaveValue('db.internal');
});

test('New connection: a pasted URI fills the fields and names the profile', async ({ page }) => {
  await openPopulatedList(page);
  await page.getByRole('button', { name: /New connection/ }).first().click();
  await page.getByRole('menuitem', { name: /^Database…/ }).click();
  const dialog = page.getByRole('dialog');
  await dialog.getByLabel('Paste a connection URI').fill('postgres://app:pw@db.internal:5432/orders');
  await dialog.getByRole('button', { name: 'Continue', exact: true }).click();
  await expect(dialog.getByText('PostgreSQL', { exact: true })).toBeVisible();
  await expect(dialog.getByLabel('Host', { exact: true })).toHaveValue('db.internal');
  await expect(dialog.getByLabel('Name', { exact: true })).toHaveValue('db.internal/orders');
  await expect(dialog.getByLabel(/^User/)).toHaveValue('app');
  await expect(dialog.getByLabel(/^Database/)).toHaveValue('orders');
});

test('Re-pasting a verify-full URI after an allow-invalid-certificates one verifies again (R2-004)', async ({ page }) => {
  const { ctx, base } = await apiCtx(); // one row, so the header carries the New connection menu
  expect((await ctx.post(`${base}/api/v1/workspaces/${workspaceId}/connections`, { data: { name: `tls-paste-${Date.now()}`, kind: 'ssh', params: { host: 'paste.invalid' }, secret: null } })).ok()).toBeTruthy();
  await ctx.dispose();
  await page.goto('/#/connections');
  await page.getByRole('button', { name: /New connection/ }).first().click();
  await page.getByRole('menuitem', { name: /^Database…/ }).click();
  const dialog = page.getByRole('dialog');
  const paste = async (uri: string) => {
    await dialog.getByLabel('Paste a connection URI').fill(uri);
    await dialog.getByRole('button', { name: 'Continue', exact: true }).click();
  };
  await paste('postgres://dev.internal/app?sslmode=require&tlsAllowInvalidCertificates=true');
  await dialog.getByRole('button', { name: /More options/ }).click();
  const verify = dialog.getByLabel('Verify server certificate');
  await expect(verify).not.toBeChecked();
  await dialog.getByRole('button', { name: 'Change', exact: true }).click();
  await paste('postgres://prod.internal/app?sslmode=verify-full');
  await expect(dialog.getByLabel('Host', { exact: true })).toHaveValue('prod.internal');
  if ((await dialog.getByRole('button', { name: /More options/ }).getAttribute('aria-expanded')) !== 'true') await dialog.getByRole('button', { name: /More options/ }).click();
  await expect(dialog.getByLabel('TLS / SSL')).toHaveValue('required');
  await expect(verify).toBeChecked();
});

test('Editing a profile that uses TLS opens More options by itself', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const name = `tls-edit-${Date.now()}`;
  const res = await ctx.post(`${base}/api/v1/workspaces/${workspaceId}/connections`, {
    data: { name, kind: 'redis', params: { host: 'fixture.invalid', tls: { mode: 'required', verify: true } }, secret: null },
  });
  expect(res.ok()).toBeTruthy();
  await ctx.dispose();
  await page.goto('/#/connections');
  await pickMenuItem(page, () => page.locator('.conn-row', { hasText: name }).click({ button: 'right' }), 'Edit');
  const dialog = page.getByRole('dialog');
  await expect(dialog.getByLabel('TLS / SSL')).toHaveValue('required');
  await expect(dialog.getByRole('button', { name: /More options/ })).toHaveAttribute('aria-expanded', 'true');
});

test('a corrected SSH tunnel is retested and saved with just the current settings', async ({ page }) => {
  await openPopulatedList(page);
  await page.getByRole('button', { name: /New connection/ }).first().click();
  await page.getByRole('menuitem', { name: /^Database…/ }).click();
  const dialog = page.getByRole('dialog');
  const capture = async (name: string) => {
    if (process.env.OTTO_E2E_SHOTS) await dialog.screenshot({ scale: 'css', path: process.env.OTTO_E2E_SHOTS + '/' + name + '.png' });
  };
  await expect(dialog.getByRole('button', { name: 'PostgreSQL', exact: true })).toBeVisible();
  await capture('new-connection');
  await dialog.getByRole('button', { name: 'PostgreSQL', exact: true }).click();
  await dialog.locator('#cf-name').fill('AMS Analytics');
  await dialog.locator('#cf-host').fill('reports.example.com');
  await dialog.locator('#cf-db').fill('analytics');
  await dialog.getByRole('button', { name: /More options/ }).click();
  await dialog.locator('#cf-tls-mode').selectOption('required');
  await dialog.getByRole('checkbox', { name: /SSH tunnel/ }).check();
  const gateway = dialog.locator('#cf-tun-host');
  await gateway.fill('unavailable.example.com');
  const attempts: string[] = [];
  await page.route('**/connections/unsaved/db/test', async route => {
    const { params } = route.request().postDataJSON();
    attempts.push(params.ssh.host);
    const ok = params.ssh.host === 'gateway.example.com';
    await route.fulfill({ json: { ok, latency_ms: 42, message: ok ? 'Connected' : 'SSH tunnel refused the connection' } });
  });
  const probe = dialog.getByRole('button', { name: 'Test', exact: true });
  await probe.click();
  await expect(dialog.locator('.test-panel')).toContainText('SSH tunnel refused');
  await expect(dialog.locator('.destination')).toContainText('reports.example.com / analytics');
  await capture('tunnel-retry');
  await gateway.fill('gateway.example.com');
  await expect(dialog.locator('.test-panel')).toHaveCount(0);
  await probe.click();
  await expect(dialog.locator('.test-result')).toContainText('Connected');
  expect(attempts).toEqual(['unavailable.example.com', 'gateway.example.com']);
  const save = page.waitForRequest(r => r.method() === 'POST' && r.url().endsWith('/workspaces/' + workspaceId + '/connections'));
  await page.route(`**/workspaces/${workspaceId}/connections`, async route => {
    if (route.request().method() !== 'POST') return route.fallback();
    await route.fulfill({ json: { ...route.request().postDataJSON(), id: 'reports-test', workspace_id: workspaceId } });
  });
  await mockDbRoutes(page, 'reports-test', { engine: 'postgres' });
  await dialog.getByRole('button', { name: /^Create connection/ }).click();
  expect((await save).postDataJSON()).toMatchObject({
    name: 'AMS Analytics', params: { host: 'reports.example.com', ssh: { host: 'gateway.example.com' }, tls: { mode: 'required' } },
  });
  await expect(dialog).toBeHidden();
});
