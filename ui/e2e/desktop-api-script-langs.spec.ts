import { test, expect, type APIRequestContext, type Page } from '@playwright/test';
import { createServer, type IncomingHttpHeaders, type Server } from 'node:http';
import type { AddressInfo } from 'node:net';
import { apiCtx, seedWorkspace } from './seed';
import { expectFingerSized, expectFullyInViewport, expectNoHorizontalOverflow, openApiEditor, pickMenuItem } from './helpers';

// Scripts of a request in other languages than JavaScript, run by the daemon
// with the tools of this computer. A small server in this process says what
// really arrived.
//   • Python before sending and Shell after it, typed here: no question
//   • an error has the line of the person's own script
//   • a script from elsewhere is shown and asked about once, and again when it changed
//   • Go is compiled and sent (skipped where Go is missing)
//   • how far a program is, a tool that is missing, and an example in place of a program
//   • a preset keeps its language, and is no copy where that can't be
//   • a phone reaches all of it
// Desktop-browser project only.

test.use({ serviceWorkers: 'block' });

let ws = '', api = '', target = '';
let ctx: APIRequestContext;
let server: Server;
const received: IncomingHttpHeaders[] = [];
const own = (label: string) => `${label} ${ws.slice(-8)}`;

async function ok(r: Awaited<ReturnType<APIRequestContext['post']>>): Promise<any> {
  if (!r.ok()) throw new Error(`${r.url()} → ${r.status()} ${await r.text()}`);
  return r.status() === 204 ? null : r.json();
}

test.beforeAll(async () => {
  server = createServer((req, res) => {
    received.push(req.headers);
    res.setHeader('content-type', 'application/json');
    res.end('{"token":"abc"}');
  });
  await new Promise<void>((done) => server.listen(0, '127.0.0.1', done));
  target = `http://127.0.0.1:${(server.address() as AddressInfo).port}`;
});
test.afterAll(() => { server?.close(); });

const seedRequest = (name: string, scripts?: object, extra: object = {}): Promise<any> => ctx.post(`${api}/requests`, {
  data: { name: own(name), method: 'GET', url: `${target}/${name.toLowerCase()}`, headers: [], query: [], body_mode: 'none', body: '', auth: { type: 'none' }, ...(scripts ? { extras: { v: 1, scripts } } : {}), ...extra },
}).then(ok);

test.beforeEach(async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser only');
  const made = await apiCtx();
  ctx = made.ctx;
  ws = await seedWorkspace(ctx, made.base);
  api = `${made.base}/api/v1/workspaces/${ws}/api-client`;
  // The server is on this machine; the network guard blocks that by default.
  await ok(await ctx.patch(`${made.base}/api/v1/workspaces/${ws}`, { data: { settings: { api_client: { allow_local: true } } } }));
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
  for (const kind of ['requests', 'saved-parts']) {
    for (const row of (await ok(await ctx.get(`${api}/${kind}`))).filter((r: any) => r.workspace_id === ws)) await ctx.delete(`${api}/${kind}/${row.id}${kind === 'saved-parts' ? '?copy=true' : ''}`);
  }
  await ctx.dispose();
});

const builder = (page: Page) => page.locator('.builder-pane');
const block = (page: Page, title: 'Before sending' | 'After the response (tests)') => builder(page).getByRole('group', { name: title });
const code = (page: Page, title: 'Before sending' | 'After the response (tests)' = 'Before sending') => block(page, title).locator('.cm-content');
const picker = (page: Page, title: 'Before sending' | 'After the response (tests)' = 'Before sending') => block(page, title).getByLabel(`Language: ${title}`);
const question = (page: Page) => page.getByRole('dialog', { name: 'Run this script?' });
async function openScripts(page: Page, name: string): Promise<void> {
  await openApiEditor(page);
  await page.getByLabel('Search collections and requests').fill(ws.slice(-8));
  await page.locator('.req-open', { hasText: own(name) }).click();
  await expect(page.getByLabel('Request URL', { exact: true })).toHaveValue(`${target}/${name.toLowerCase()}`);
  await builder(page).getByRole('tab', { name: /^Scripts/ }).click();
}
const press = (page: Page) => page.getByRole('button', { name: 'Send', exact: true }).click();
/** Send, and what the server got. */
async function send(page: Page): Promise<IncomingHttpHeaders> {
  const before = received.length;
  await press(page);
  await expect.poll(() => received.length, { timeout: 30_000 }).toBe(before + 1);
  await expect(page.getByRole('button', { name: 'Send', exact: true })).toBeEnabled({ timeout: 30_000 });
  return received[before];
}
// With the workspace in it: an approval is remembered for exactly that text.
const HEADER = (value: string) => `from otto import pm\npm.request.headers.upsert("X-Tenant", "${value}") # ${ws}`;

test('Python and Shell typed here run without a question, and an error has its line', async ({ page }) => {
  await seedRequest('Orders');
  await openScripts(page, 'Orders');
  await picker(page).selectOption('python');
  await code(page).fill(HEADER('acme'));
  await picker(page, 'After the response (tests)').selectOption('shell');
  await code(page, 'After the response (tests)').fill(`pm_test 'is 200' [ "$(pm_response_code)" = 200 ]\npm_var_set seen "$(pm_response_json token)"\npm_log done`);
  expect((await send(page))['x-tenant']).toBe('acme');
  await expect(question(page)).toHaveCount(0);
  await page.getByRole('tab', { name: /^Tests/ }).click();
  await expect(page.getByText('is 200', { exact: true })).toBeVisible();
  await expect(page.getByText('[test] done')).toBeVisible();

  // The languages are saved with the request; JavaScript would have none.
  await page.getByLabel('Request URL', { exact: true }).click();
  await page.keyboard.press('ControlOrMeta+s');
  await expect(page.locator('.req-tab.active .req-tab-main')).not.toHaveAccessibleName(/unsaved changes/);
  const saved = (await ok(await ctx.get(`${api}/requests`))).find((r: any) => r.name === own('Orders'));
  const { extras } = await ok(await ctx.get(`${api}/requests/${saved.id}`));
  expect([extras.scripts.pre_lang, extras.scripts.post_lang]).toEqual(['python', 'shell']);

  await code(page).fill(`${HEADER('acme')}\nprint(missing)`);
  const before = received.length;
  await press(page);
  const line = block(page, 'Before sending').getByRole('button', { name: 'Line 3', exact: true });
  await expect(line).toBeVisible();
  await expect(block(page, 'Before sending').locator('.problem')).toContainText('NameError');
  await expect(page.locator('.failure')).toContainText('line 3: NameError');
  expect(received.length, 'a script that fails stops the send').toBe(before);
  await line.click();
  await code(page).fill(HEADER('two'));
  await expect(line).toHaveCount(0);
  expect((await send(page))['x-tenant']).toBe('two');
});

test('a script from elsewhere is still asked about after it was cleared and undone', async ({ page }) => {
  await seedRequest('Undone', { pre: HEADER('theirs'), pre_lang: 'python' });
  await openScripts(page, 'Undone');
  await code(page).fill('');
  await expect(code(page)).not.toContainText('theirs');
  await code(page).press('ControlOrMeta+z');
  await expect(code(page)).toContainText('theirs');
  await press(page);
  await expect(question(page).locator('.cm-content')).toContainText('theirs');
  await page.keyboard.press('Escape');
  await expect(question(page)).toHaveCount(0);
  expect(received).toHaveLength(0);
});

test('a script from elsewhere is shown and asked about once, and again when it changed', async ({ page }) => {
  const request = await seedRequest('Offers', { pre: HEADER('theirs'), pre_lang: 'python' });
  await openScripts(page, 'Offers');
  await expect(picker(page)).toHaveValue('python');
  await press(page);
  await expect(question(page)).toContainText('This Python script of the request is new to this computer');
  await expect(question(page).locator('.cm-content')).toContainText('theirs');
  await expectFullyInViewport(page, question(page), 'question');
  await question(page).getByRole('button', { name: 'Don’t run', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Send', exact: true })).toBeEnabled();
  expect(received).toHaveLength(0);

  await press(page);
  await question(page).getByRole('button', { name: 'Run script', exact: true }).click();
  await expect.poll(() => received.length).toBe(1);
  expect(received[0]['x-tenant']).toBe('theirs');
  await send(page);

  // Someone else changes it: that text is new again.
  await ok(await ctx.patch(`${api}/requests/${request.id}`, { data: { name: own('Offers'), method: 'GET', url: `${target}/offers`, headers: [], query: [], body_mode: 'none', body: '', auth: { type: 'none' }, extras: { v: 1, scripts: { pre: HEADER('changed'), pre_lang: 'python' } } } }));
  await expect(code(page)).toContainText('changed');
  await press(page);
  await expect(question(page).locator('.cm-content')).toContainText('changed');
  await page.keyboard.press('Escape');
  await expect(question(page)).toHaveCount(0);
  expect(received).toHaveLength(2);
});

test('Go is compiled, signs a token, and names a mistake once saved', async ({ page }) => {
  test.setTimeout(120_000);
  const { languages } = await ok(await ctx.get(`${api}/scripts/languages`));
  test.skip(!languages.find((l: any) => l.lang === 'go')?.available, 'Go is not on this computer');
  await seedRequest('Orders');
  await openScripts(page, 'Orders');
  await picker(page).selectOption('go');
  await pickMenuItem(page, () => block(page, 'Before sending').getByRole('button', { name: 'Insert example', exact: true }).click(), 'Sign a token before sending');
  await expect(code(page)).toContainText('pm.JWT.Sign');
  await code(page).fill((await code(page).innerText()).replace('pm.Environment.Get("jwt_key")', '"secret"'));
  const before = received.length;
  await press(page);
  await expect.poll(() => received.length, { timeout: 90_000 }).toBe(before + 1);
  await expect(block(page, 'Before sending').getByText('Ready', { exact: true })).toBeVisible();
  // Saved with a mistake: it is compiled at once, and the line is named without a send.
  await code(page).fill('package main\n\nfunc main() {\n\tmissing()\n}');
  await page.getByLabel('Request URL', { exact: true }).click();
  await page.keyboard.press('ControlOrMeta+s');
  await expect(page.locator('.req-tab.active .req-tab-main')).not.toHaveAccessibleName(/unsaved changes/);
  await expect(block(page, 'Before sending').getByRole('button', { name: 'Line 4', exact: true })).toBeVisible({ timeout: 60_000 });
  await expect(block(page, 'Before sending').locator('.problem')).toContainText('undefined: missing');
  expect(received[before].authorization).toMatch(/^Bearer [\w-]+\.[\w-]+\.[\w-]+$/);
});

test('the state of a program, a tool that is missing, and an example in place of a program', async ({ page }) => {
  let state: object = { state: 'compiling', error: null, error_line: null };
  await page.route('**/scripts/compile', (route) => route.fulfill({ json: state }));
  await page.route('**/scripts/languages', (route) => route.fulfill({ json: { allowed: true, reason: null, languages: [
    { lang: 'python', available: true, version: '3.13', hint: null }, { lang: 'shell', available: true, version: null, hint: null },
    { lang: 'go', available: true, version: '1.26', hint: null }, { lang: 'rust', available: true, version: '1.90', hint: null },
    { lang: 'java', available: false, version: null, hint: 'Java is not on this computer. Install a JDK, or choose one in the IDE under Toolchains.' },
  ] } }));
  await seedRequest('Orders');
  await openScripts(page, 'Orders');
  const before = block(page, 'Before sending');
  await expect(picker(page).locator('option')).toHaveText(['JavaScript', 'Python', 'Shell', 'Go', 'Java (not installed)', 'Rust']);
  await picker(page).selectOption('java');
  await expect(before).toContainText('Install a JDK');

  await picker(page).selectOption('go');
  await expect(before).not.toContainText('Install a JDK');
  await code(page).fill('package main\n\nfunc main() { x := 1 }');
  await expect(before.getByText('Compiling…')).toBeVisible();
  state = { state: 'failed', error: 'declared and not used: x', error_line: 3 };
  await expect(before.getByText('Doesn’t compile')).toBeVisible();
  await expect(before.getByRole('button', { name: 'Line 3', exact: true })).toBeVisible();
  await expect(before.locator('.problem')).toContainText('declared and not used');
  state = { state: 'ready', error: null, error_line: null };
  await code(page).fill('package main\n\nfunc main() {}');
  await expect(before.getByText('Ready', { exact: true })).toBeVisible();
  await expect(before.locator('.problem')).toHaveCount(0);

  // One program has one main: the example replaces it, after a question.
  const insert = () => pickMenuItem(page, () => before.getByRole('button', { name: 'Insert example', exact: true }).click(), 'Set a variable');
  await insert();
  await page.getByRole('button', { name: 'Replace', exact: true }).click();
  await expect(code(page)).toContainText('order_id');
  await expect(code(page)).not.toContainText('func main() {}');

  // The language chosen last comes first the next time.
  await builder(page).getByRole('tab', { name: /^Headers/ }).click();
  await builder(page).getByRole('tab', { name: /^Scripts/ }).click();
  await expect(picker(page).locator('option').first()).toHaveText('Go');
});

test('a preset keeps its language, and becomes no copy beside another script', async ({ page }) => {
  const name = own('Tenant');
  await seedRequest('Orders');
  await openScripts(page, 'Orders');
  await picker(page).selectOption('python');
  await code(page).fill(HEADER('preset'));
  await block(page, 'Before sending').getByRole('button', { name: 'Save as preset…', exact: true }).click();
  await page.getByRole('dialog').getByLabel('Name', { exact: true }).fill(name);
  await page.getByRole('dialog').getByRole('button', { name: 'Save', exact: true }).click();
  const used = builder(page).getByRole('list', { name: 'Script presets before sending' });
  await expect(used).toContainText('Python: from otto import pm');
  const [preset] = (await ok(await ctx.get(`${api}/saved-parts`))).filter((p: any) => p.name === name);
  expect(preset.data).toEqual({ code: HEADER('preset'), lang: 'python' });
  await expect(async () => { expect((await send(page))['x-tenant']).toBe('preset'); }, 'saving it was the approval').toPass();
  await expect(question(page)).toHaveCount(0);

  await picker(page).selectOption('js');
  await code(page).fill("pm.request.headers.upsert({ key: 'X-Own', value: 'yes' });");
  expect(await send(page)).toMatchObject({ 'x-tenant': 'preset', 'x-own': 'yes' });
  await used.getByRole('button', { name: `More actions for ${name}` }).click();
  await expect(page.getByRole('menuitem', { name: 'Make a copy' })).toBeDisabled();
  await page.keyboard.press('Escape');
  await code(page).fill('');
  await pickMenuItem(page, () => used.getByRole('button', { name: `More actions for ${name}` }).click(), 'Make a copy');
  await expect(picker(page)).toHaveValue('python');
  await expect(code(page)).toContainText('preset');
});

test('phone: the picker, an error and the question are within reach', async ({ page }) => {
  await seedRequest('Offers', { pre: `raise ValueError("a long text that says what went wrong in this script and does not end soon") # ${ws}`, pre_lang: 'python' });
  await openScripts(page, 'Offers');
  await page.setViewportSize({ width: 390, height: 844 });
  await picker(page).scrollIntoViewIfNeeded();
  await expectFingerSized(picker(page));
  await press(page);
  await expectFullyInViewport(page, question(page), 'question');
  await question(page).getByRole('button', { name: 'Run script', exact: true }).click();
  await expect(question(page)).toHaveCount(0);
  await expectNoHorizontalOverflow(page);
  await builder(page).getByRole('tab', { name: /^Scripts/ }).click();
  const line = block(page, 'Before sending').getByRole('button', { name: 'Line 1', exact: true });
  await line.scrollIntoViewIfNeeded();
  await expectFingerSized(line);
  await expectNoHorizontalOverflow(page);
});
