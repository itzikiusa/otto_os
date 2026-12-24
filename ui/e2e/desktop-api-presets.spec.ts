import { test, expect, type APIRequestContext, type Locator, type Page } from '@playwright/test';
import { createHmac } from 'node:crypto';
import { createServer, type IncomingHttpHeaders, type Server } from 'node:http';
import type { AddressInfo } from 'node:net';
import { apiCtx, seedWorkspace } from './seed';
import { expectFingerSized, expectFullyInViewport, expectNoHorizontalOverflow, openApiEditor, pickMenuItem } from './helpers';

// Presets of the API client: a login, a group of headers and a script, each
// saved from one request, used in a second, changed once for both, copied into
// one of them, and deleted while the other still uses it. A small server in
// this process says what really arrived.
//   • a login without its key says so, stops the send and takes the key once
//   • a preset goes on a whole collection, and says what it left alone
//   • one that is added elsewhere appears by itself
//   • a phone reaches all of it
// Desktop-browser project only.

test.use({ serviceWorkers: 'block' });

let ws = '', api = '', target = '';
let ctx: APIRequestContext;
let server: Server;
const received: { url: string; headers: IncomingHttpHeaders }[] = [];
const own = (label: string) => `${label} ${ws.slice(-8)}`;

async function ok(r: Awaited<ReturnType<APIRequestContext['post']>>): Promise<any> {
  if (!r.ok()) throw new Error(`${r.url()} → ${r.status()} ${await r.text()}`);
  return r.status() === 204 ? null : r.json();
}

test.beforeAll(async () => {
  server = createServer((req, res) => {
    received.push({ url: req.url ?? '', headers: req.headers });
    res.setHeader('content-type', 'application/json');
    res.end('{"ok":true}');
  });
  await new Promise<void>((done) => server.listen(0, '127.0.0.1', done));
  target = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
});
test.afterAll(() => { server?.close(); });

test.beforeEach(async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  const made = await apiCtx();
  ctx = made.ctx;
  ws = await seedWorkspace(ctx, made.base);
  api = `${made.base}/api/v1/workspaces/${ws}/api-client`;
  // The server is on this machine; the network guard blocks that by default.
  await ok(await ctx.patch(`${made.base}/api/v1/workspaces/${ws}`, { data: { settings: { api_client: { allow_local: true } } } }));
  const col = await ok(await ctx.post(`${api}/collections`, { data: { name: own('Shop') } }));
  const folder = await ok(await ctx.post(`${api}/collections`, { data: { name: own('Inside'), parent_id: col.id } }));
  for (const [name, path, collection_id] of [['Orders', 'orders', col.id], ['Offers', 'offers', folder.id]]) {
    await ok(await ctx.post(`${api}/requests`, { data: { collection_id, name: own(name), method: 'GET', url: `${target}/${path}`, headers: [], query: [], body_mode: 'none', body: '', auth: { type: 'none' } } }));
  }
  received.length = 0;
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_right_open', '0');
    localStorage.setItem('otto_rail_expanded', '0');
  }, ws);
  await page.setViewportSize({ width: 1360, height: 860 });
});
// The lists span every workspace: leave them as they were for the other specs.
test.afterEach(async () => {
  if (!ctx) return;
  for (const kind of ['requests', 'collections', 'saved-parts']) {
    for (const row of (await ok(await ctx.get(`${api}/${kind}`))).filter((r: any) => r.workspace_id === ws)) await ctx.delete(`${api}/${kind}/${row.id}${kind === 'saved-parts' ? '?copy=true' : ''}`);
  }
  await ctx.dispose();
});

const builder = (page: Page) => page.locator('.builder-pane');
async function openRequest(page: Page, name: string): Promise<void> {
  await page.getByLabel('Search collections and requests').fill(ws.slice(-8));
  await page.locator('.req-open', { hasText: own(name) }).click();
  await expect(page.getByLabel('Request URL', { exact: true })).toHaveValue(`${target}/${name.toLowerCase()}`);
}
const part = (page: Page, name: string) => builder(page).getByRole('tab', { name: new RegExp(`^${name}`) }).click();
async function saveRequest(page: Page): Promise<void> {
  await page.getByLabel('Request URL', { exact: true }).click();
  await page.keyboard.press('ControlOrMeta+s');
  await expect(page.locator('.req-tab.active .req-tab-main')).not.toHaveAccessibleName(/unsaved changes/);
}
/** Send, and what the server got. A secret that is new to a host is confirmed. */
async function send(page: Page): Promise<IncomingHttpHeaders> {
  const before = received.length;
  await page.getByRole('button', { name: 'Send', exact: true }).click();
  const newHost = page.getByRole('dialog').getByRole('button', { name: /^Send/ });
  await expect.poll(async () => {
    if (await newHost.isVisible()) await newHost.click();
    return received.length;
  }).toBe(before + 1);
  await expect(page.getByRole('button', { name: 'Send', exact: true })).toBeEnabled();
  return received[before].headers;
}
async function saveAs(page: Page, name: string): Promise<void> {
  await builder(page).getByRole('button', { name: 'Save as preset…', exact: true }).first().click();
  const dialog = page.getByRole('dialog');
  await dialog.getByLabel('Name', { exact: true }).fill(name);
  await dialog.getByRole('button', { name: 'Save', exact: true }).click();
  await expect(dialog).toHaveCount(0);
}
async function openPresets(page: Page, kind: string): Promise<Locator> {
  await pickMenuItem(page, () => page.getByRole('button', { name: 'More request actions', exact: true }).click(), 'Presets…');
  const dialog = page.getByRole('dialog', { name: 'Presets' });
  await dialog.getByRole('tab', { name: new RegExp(`^${kind}`) }).click();
  return dialog;
}
/** Delete one that is in use: the requests are named, and each gets its copy. */
async function deleteUsed(page: Page, kind: string, name: string, user: string): Promise<void> {
  const dialog = await openPresets(page, kind);
  await expect(dialog.getByRole('listitem').filter({ hasText: name })).toContainText('Used by 1 request');
  await pickMenuItem(page, () => dialog.getByRole('button', { name: `More actions for ${name}` }).click(), 'Delete…');
  const ask = page.getByRole('alertdialog').or(page.getByRole('dialog').filter({ hasText: 'Each of them first gets its own copy' }));
  await expect(ask).toContainText(own(user));
  await ask.getByRole('button', { name: 'Copy and delete', exact: true }).click();
  await expect(dialog.getByRole('listitem').filter({ hasText: name })).toHaveCount(0);
  await dialog.getByRole('button', { name: 'Close', exact: true }).last().click();
}
const savedRequest = async (name: string): Promise<any> => {
  const list = await ok(await ctx.get(`${api}/requests`));
  return list.find((r: any) => r.name === own(name));
};

test('headers: saved, used twice, changed once, copied, and deleted while in use', async ({ page }) => {
  const name = own('Tenant');
  await openApiEditor(page);
  await openRequest(page, 'Orders');
  await part(page, 'Headers');
  await builder(page).getByLabel('Header name').fill('X-Tenant');
  await builder(page).getByLabel('Value', { exact: true }).fill('one');
  await saveAs(page, name);
  const used = builder(page).getByRole('list', { name: 'Headers presets in use' });
  await expect(used).toContainText(name);
  await expect(builder(page).getByLabel('Header name')).toHaveValue('');
  await used.getByText(name).click();
  await expect(used.getByText('one', { exact: true })).toBeVisible();
  await saveRequest(page);

  await openRequest(page, 'Offers');
  await part(page, 'Headers');
  await pickMenuItem(page, () => builder(page).getByRole('button', { name: 'Use a preset', exact: true }).click(), name);
  await saveRequest(page);
  expect((await send(page))['x-tenant']).toBe('one');

  // Changed once: both send the new value.
  await pickMenuItem(page, () => used.getByRole('button', { name: `More actions for ${name}` }).click(), 'Edit…');
  const form = page.getByRole('dialog', { name: 'Edit headers preset' });
  await expect(form).toContainText('Used by 2 requests');
  await form.getByLabel('Value', { exact: true }).fill('two');
  await form.getByRole('button', { name: 'Save', exact: true }).click();
  await expect(form).toHaveCount(0);
  expect((await send(page))['x-tenant']).toBe('two');
  await openRequest(page, 'Orders');
  expect((await send(page))['x-tenant']).toBe('two');

  // Its own copy: the row is the request's, and the next change doesn't reach it.
  await part(page, 'Headers');
  await pickMenuItem(page, () => used.getByRole('button', { name: `More actions for ${name}` }).click(), 'Make a copy');
  await expect(builder(page).getByLabel('Header name')).toHaveValue('X-Tenant');
  await saveRequest(page);
  const [preset] = (await ok(await ctx.get(`${api}/saved-parts`))).filter((p: any) => p.name === name);
  await ok(await ctx.patch(`${api}/saved-parts/${preset.id}`, { data: { data: { headers: [{ key: 'X-Tenant', value: 'three', enabled: true }] } } }));
  expect((await send(page))['x-tenant']).toBe('two');

  await deleteUsed(page, 'Headers', name, 'Offers');
  await openRequest(page, 'Offers');
  await expect(used).toHaveCount(0);
  expect((await send(page))['x-tenant']).toBe('three');
  expect((await savedRequest('Offers')).extras?.saved).toBeUndefined();
});

test('a script: the example signs a token, runs from a second request, and stops the send when it fails', async ({ page }) => {
  const name = own('Sign it');
  await openApiEditor(page);
  await openRequest(page, 'Orders');
  await part(page, 'Scripts');
  const before = builder(page).getByRole('group', { name: 'Before sending' });
  await pickMenuItem(page, () => before.getByRole('button', { name: 'Insert example', exact: true }).click(), 'Sign a token before sending');
  await expect(before.locator('.cm-content')).toContainText('pm.jwt.sign');
  await before.locator('.cm-content').fill(`const token = pm.jwt.sign({ sub: 'me' }, 'secret', { expiresInMinutes: 5 });
pm.request.headers.upsert({ key: 'jwt-auth', value: token });`);
  await before.getByRole('button', { name: 'Save as preset…', exact: true }).click();
  await page.getByRole('dialog').getByLabel('Name', { exact: true }).fill(name);
  await page.getByRole('dialog').getByRole('button', { name: 'Save', exact: true }).click();
  await expect(before.getByRole('list')).toContainText(name);
  await saveRequest(page);

  await openRequest(page, 'Offers');
  await part(page, 'Scripts');
  await pickMenuItem(page, () => before.getByRole('button', { name: 'Use a preset', exact: true }).click(), name);
  await before.locator('.cm-content').fill("pm.request.headers.upsert({ key: 'X-Own', value: 'yes' });");
  await saveRequest(page);
  const got = await send(page);
  expect(got['x-own']).toBe('yes');
  const [head, claims, signature] = String(got['jwt-auth']).split('.');
  expect(signature).toBe(createHmac('sha256', 'secret').update(`${head}.${claims}`).digest('base64url'));
  expect(JSON.parse(Buffer.from(claims, 'base64url').toString()).sub).toBe('me');

  // Changed once, with a mistake: neither request leaves, and it is named.
  const dialog = await openPresets(page, 'Scripts');
  await dialog.getByRole('button', { name: `Edit ${name}` }).click();
  const form = page.getByRole('dialog', { name: 'Edit script preset' });
  await form.locator('.cm-content').fill("throw new Error('no key');");
  await form.getByRole('button', { name: 'Save', exact: true }).click();
  await dialog.getByRole('button', { name: 'Close', exact: true }).last().click();
  const count = received.length;
  await page.getByRole('button', { name: 'Send', exact: true }).click();
  await expect(page.getByText(`Preset “${name}” failed: `).first()).toBeVisible();
  expect(received.length).toBe(count);

  await pickMenuItem(page, () => before.getByRole('button', { name: `More actions for ${name}` }).click(), 'Make a copy');
  await expect(before.locator('.cm-content')).toContainText('no key');
  await expect(before.locator('.cm-content')).toContainText('X-Own');
  await pickMenuItem(page, () => before.getByRole('button', { name: 'Use a preset', exact: true }).click(), name);
  await saveRequest(page);
  const list = await openPresets(page, 'Scripts');
  await expect(list.getByRole('listitem').filter({ hasText: name })).toContainText('Used by 2 requests');
  await pickMenuItem(page, () => list.getByRole('button', { name: `More actions for ${name}` }).click(), 'Delete…');
  await page.getByRole('button', { name: 'Copy and delete', exact: true }).click();
  await expect(list.getByRole('listitem').filter({ hasText: name })).toHaveCount(0);
  expect((await savedRequest('Orders')).extras).toMatchObject({ scripts: { pre: "throw new Error('no key');" } });
});

test('a login: a signed token for two requests, changed once, copied, and deleted while in use', async ({ page }) => {
  const name = own('Platform');
  await openApiEditor(page);
  await openRequest(page, 'Orders');
  await part(page, 'Auth');
  const type = builder(page).getByLabel('Auth type');
  await type.selectOption('jwt');
  await builder(page).getByLabel('Key', { exact: true }).fill('top-secret-key');
  await builder(page).getByLabel('Subject', { exact: true }).fill('me');
  await saveAs(page, name);
  await expect(builder(page).getByTestId('used-login')).toContainText(`${name}`);
  await expect(builder(page).getByTestId('used-login')).toContainText('Signed token (JWT)');
  await saveRequest(page);

  const claimsOf = (headers: IncomingHttpHeaders, header = 'authorization'): any => {
    const [head, claims, signature] = String(headers[header]).replace(/^Bearer /, '').split('.');
    expect(signature).toBe(createHmac('sha256', 'top-secret-key').update(`${head}.${claims}`).digest('base64url'));
    return JSON.parse(Buffer.from(claims, 'base64url').toString());
  };
  await openRequest(page, 'Offers');
  await part(page, 'Auth');
  await type.selectOption({ label: name });
  await saveRequest(page);
  expect(claimsOf(await send(page)).sub).toBe('me');

  await builder(page).getByTestId('used-login').getByRole('button', { name: 'Edit', exact: true }).click();
  const form = page.getByRole('dialog', { name: 'Edit login preset' });
  await expect(form.getByLabel('Key', { exact: true })).toHaveValue('');
  await expect(form.getByLabel('Key', { exact: true })).toHaveAttribute('placeholder', /stored in Keychain/);
  await form.getByLabel('Subject', { exact: true }).fill('you');
  await form.getByLabel('Header', { exact: true }).fill('jwt-auth');
  await form.getByLabel('Prefix', { exact: true }).fill('');
  await form.getByRole('button', { name: 'Save', exact: true }).click();
  await expect(form).toHaveCount(0);
  expect(claimsOf(await send(page), 'jwt-auth').sub).toBe('you');
  await openRequest(page, 'Orders');
  expect(claimsOf(await send(page), 'jwt-auth').sub).toBe('you');

  // Neither the key nor a token is in the copied code or the history.
  await pickMenuItem(page, () => page.getByRole('button', { name: 'More request actions', exact: true }).click(), /code/i);
  const code = page.getByRole('dialog');
  await expect(code.locator('pre')).toContainText('jwt-auth');
  await expect(code.locator('pre')).not.toContainText(/top-secret-key|eyJ/);
  await code.getByRole('button', { name: 'Close', exact: true }).last().click();
  const [latest] = await ok(await ctx.get(`${api}/history/summaries`));
  expect(JSON.stringify(await ok(await ctx.get(`${api}/history/${latest.id}`)))).not.toMatch(/top-secret-key|eyJ/);

  await part(page, 'Auth');
  await builder(page).getByRole('button', { name: 'Make a copy', exact: true }).click();
  await expect(type).toHaveValue('jwt');
  await saveRequest(page);
  await deleteUsed(page, 'Logins', name, 'Offers');
  await openRequest(page, 'Offers');
  await part(page, 'Auth');
  await expect(type).toHaveValue('jwt');
  expect(claimsOf(await send(page), 'jwt-auth').sub).toBe('you');
  await openRequest(page, 'Orders');
  expect(claimsOf(await send(page), 'jwt-auth').sub).toBe('you');
});

test('a login without its key goes on a collection, asks for the key once, and appears by itself', async ({ page }) => {
  const name = own('Partner');
  await openApiEditor(page);
  await openRequest(page, 'Orders');
  await part(page, 'Auth');
  const type = builder(page).getByLabel('Auth type');
  await expect(type).toBeVisible();
  // Added elsewhere, while this page is open.
  await ok(await ctx.post(`${api}/saved-parts`, { data: { kind: 'auth', name, data: { auth: { type: 'bearer', token: '' } } } }));
  await expect(type.locator('option', { hasText: name })).toHaveCount(1);

  await page.locator('.col-head .side-row-main', { hasText: own('Shop') }).click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Use a preset…', exact: true }).click();
  const dialog = page.getByRole('dialog');
  await dialog.getByLabel('Preset', { exact: true }).selectOption({ label: name });
  await expect(dialog).toContainText('All 2 requests');
  await expect(dialog).toContainText('Needs a key');
  await dialog.getByRole('button', { name: 'Use preset', exact: true }).click();
  await expect(dialog).toContainText(`2 requests now use “${name}”.`);
  await dialog.getByRole('button', { name: 'Done', exact: true }).click();

  const used = builder(page).getByTestId('used-login');
  await expect(used).toContainText('Needs a key');
  await page.getByRole('button', { name: 'Send', exact: true }).click();
  await expect(page.getByText(`The preset “${name}” needs a key.`).first()).toBeVisible();
  expect(received).toHaveLength(0);
  await used.getByLabel('Token', { exact: true }).fill('partner-token');
  await used.getByRole('button', { name: 'Save key', exact: true }).click();
  await expect(used).not.toContainText('Needs a key');
  expect((await send(page)).authorization).toBe('Bearer partner-token');
  await openRequest(page, 'Offers');
  expect((await send(page)).authorization).toBe('Bearer partner-token');
});

test('a phone saves, uses and edits a preset', async ({ page }) => {
  const name = own('Phone');
  await ok(await ctx.post(`${api}/saved-parts`, { data: { kind: 'headers', name, data: { headers: [{ key: 'X-Phone', value: '1', enabled: true }] } } }));
  // As the daemon answers for one that an agent made.
  await page.route(/\/api-client\/saved-parts$/, async (route) => {
    if (route.request().method() !== 'GET') return route.continue();
    const res = await route.fetch();
    await route.fulfill({ response: res, json: (await res.json()).map((p: object) => ({ ...p, by_agent: true })) });
  });
  await page.setViewportSize({ width: 390, height: 844 });
  await openApiEditor(page);
  await page.getByLabel('Request URL', { exact: true }).fill(`${target}/phone`);
  await builder(page).getByRole('tab', { name: /^Headers/ }).click();
  const use = builder(page).getByRole('button', { name: 'Use a preset', exact: true });
  await expectFingerSized(use);
  await pickMenuItem(page, () => use.click(), name);
  const used = builder(page).getByRole('list', { name: 'Headers presets in use' });
  await expect(used).toContainText(name);
  await expectFingerSized(used.getByRole('button', { name: `More actions for ${name}` }));
  await expectNoHorizontalOverflow(page);
  await builder(page).getByRole('tab', { name: /^Auth/ }).click();
  await builder(page).getByLabel('Auth type').selectOption('jwt');
  await expect(builder(page).getByLabel('Key is used as')).toBeVisible();
  await expectNoHorizontalOverflow(page);
  const dialog = await openPresets(page, 'Headers');
  await expectFullyInViewport(page, dialog);
  await expect(dialog.getByRole('listitem').filter({ hasText: name }).getByTitle('Made or last changed by an agent')).toBeVisible();
  const edit = dialog.getByRole('button', { name: `Edit ${name}` });
  await expectFingerSized(edit);
  await edit.click();
  await expect(page.getByRole('dialog', { name: 'Edit headers preset' }).getByLabel('Header name')).toHaveValue('X-Phone');
  await expectNoHorizontalOverflow(page);
});
