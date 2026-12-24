import { expect, test, type APIRequestContext, type Browser, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';

// A saved request open in window A is saved again elsewhere (window B, or
// REST). An untouched tab follows by itself, also when it is restored by a
// reload or the event socket was down; an edited tab keeps its text, says so,
// and Save asks before anything is replaced. Never the wrong text on the daemon.

const SHOTS = process.env.OTTO_E2E_SHOTS;
const ORIGINAL = {
  name: 'Orders', method: 'POST', url: 'https://example.com/v1/orders',
  headers: [], query: [], body_mode: 'json', body: '{"v":1}', auth: { type: 'none' },
};
const NEWER = 'https://example.com/v2/orders';
const MINE = 'https://example.com/mine';

let ctx: APIRequestContext;
let path = '';
let ws = '';
let id = '';
test.beforeEach(async () => {
  const api = await apiCtx();
  ctx = api.ctx;
  ws = await seedWorkspace(ctx, api.base, 'API request versions');
  path = `${api.base}/api/v1/workspaces/${ws}/api-client/requests`;
  const r = await ctx.post(path, { data: ORIGINAL });
  expect(r.ok()).toBe(true);
  id = ((await r.json()) as { id: string }).id;
});
test.afterEach(async () => { await ctx?.dispose(); });

const stored = async () => (await ctx.get(`${path}/${id}`)).json() as Promise<{ name: string; url: string; body: string }>;
const savedElsewhere = async (change: Record<string, unknown>) => {
  const r = await ctx.patch(`${path}/${id}`, { data: { ...ORIGINAL, ...change } });
  expect(r.ok()).toBe(true);
};

const url = (p: Page) => p.getByLabel('Request URL', { exact: true });
const notice = (p: Page) => p.getByTestId('api-newer-saved');
const edited = (p: Page) => p.locator('.req-tab.active .req-tab-dirty');
const save = (p: Page) => p.getByRole('button', { name: 'Save', exact: true }).click();
const conflict = (p: Page) => p.getByRole('dialog', { name: 'Changed elsewhere' });

/** A signed-in window of its own on the API page. `socket.cut` closes its event
 *  socket and refuses new ones until `socket.restore`. */
async function openWindow(browser: Browser, colorScheme: 'light' | 'dark' = 'light') {
  const use = test.info().project.use;
  const context = await browser.newContext({
    storageState: use.storageState as string, baseURL: use.baseURL, colorScheme,
    viewport: { width: 1440, height: 900 }, serviceWorkers: 'block',
  });
  const page = await context.newPage();
  let acks = 0;
  page.on('websocket', (s) => {
    if (!new URL(s.url()).pathname.endsWith('/ws/events')) return;
    s.on('framereceived', (f) => { if (String(f.payload).includes('"hello_ack"')) acks += 1; });
  });
  await page.addInitScript((wsId) => {
    localStorage.setItem('otto_workspace', wsId);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    let offline = false;
    addEventListener('test-restore', () => { offline = false; });
    addEventListener('test-cut', () => { offline = true; });
    window.WebSocket = new Proxy(window.WebSocket, {
      construct(target, args) {
        const events = new URL(args[0] as string, location.href).pathname.endsWith('/ws/events');
        if (offline && events) throw new DOMException('Test socket cut', 'NetworkError');
        const socket = Reflect.construct(target, args) as WebSocket;
        if (events) {
          socket.addEventListener('close', () => { document.documentElement.dataset.testSocket = 'closed'; });
          addEventListener('test-cut', () => socket.close(), { once: true });
        }
        return socket;
      },
    });
  }, ws);
  // Its own link: a bare `#/api` opens the request saved last by any test beside this one.
  await page.goto(`/#/api/${id}`);
  await expect(url(page)).toHaveValue(ORIGINAL.url, { timeout: 60_000 });
  await expect(edited(page)).toHaveCount(0);
  await expect.poll(() => acks, { timeout: 30_000 }).toBeGreaterThan(0);
  return {
    page,
    socket: {
      cut: async () => {
        await page.evaluate(() => dispatchEvent(new Event('test-cut')));
        await expect(page.locator('html')).toHaveAttribute('data-test-socket', 'closed');
      },
      restore: async () => {
        const before = acks;
        await page.evaluate(() => dispatchEvent(new Event('test-restore')));
        await expect.poll(() => acks, { timeout: 60_000 }).toBeGreaterThan(before);
      },
    },
    close: () => context.close(),
  };
}

test('an untouched tab takes the version saved in another window, and Save keeps it', async ({ browser }) => {
  const a = await openWindow(browser);
  const b = await openWindow(browser);
  await url(b.page).fill(NEWER);
  await save(b.page);
  await expect(edited(b.page)).toHaveCount(0);
  await expect(url(a.page)).toHaveValue(NEWER);
  await expect(edited(a.page)).toHaveCount(0);
  await expect(notice(a.page)).toHaveCount(0);
  await save(a.page);
  await expect(a.page.locator('.toast')).toContainText('Request saved');
  expect((await stored()).url).toBe(NEWER);
  // A's own save is nothing new to B either.
  await expect(notice(b.page)).toHaveCount(0);
  await a.close();
  await b.close();
});

test('an untouched tab restored by a reload shows what was saved meanwhile', async ({ browser }) => {
  const a = await openWindow(browser);
  await a.page.goto('about:blank');
  await savedElsewhere({ url: NEWER });
  await a.page.goto('/#/api');
  await expect(url(a.page)).toHaveValue(NEWER, { timeout: 60_000 });
  await expect(edited(a.page)).toHaveCount(0);
  await expect(notice(a.page)).toHaveCount(0);
  await a.close();
});

test('tabs learn what they missed while the event socket was down', async ({ browser }) => {
  const a = await openWindow(browser);
  await a.socket.cut();
  await savedElsewhere({ url: NEWER });
  await a.socket.restore();
  await expect(url(a.page)).toHaveValue(NEWER, { timeout: 20_000 });
  await expect(edited(a.page)).toHaveCount(0);
  await a.close();
});

for (const scheme of ['light', 'dark'] as const) {
  test(`an edited tab keeps its text and Save asks: Cancel, then Keep my version (${scheme})`, async ({ browser }) => {
    const { page, close } = await openWindow(browser, scheme);
    await url(page).fill(MINE);
    await savedElsewhere({ url: NEWER });
    await expect(notice(page)).toBeVisible();
    await expect(url(page)).toHaveValue(MINE);
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/api-newer-saved-${scheme}.png` });

    // By keyboard: ⌘S asks, Escape cancels, nothing changes on either side.
    await url(page).press('ControlOrMeta+s');
    await expect(conflict(page)).toBeVisible();
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/api-conflict-${scheme}.png` });
    await page.keyboard.press('Escape');
    await expect(conflict(page)).toHaveCount(0);
    await expect(url(page)).toHaveValue(MINE);
    await expect(notice(page)).toBeVisible();
    expect((await stored()).url).toBe(NEWER);

    await save(page);
    await conflict(page).getByRole('button', { name: 'Keep my version' }).click();
    await expect(notice(page)).toHaveCount(0);
    await expect(edited(page)).toHaveCount(0);
    await expect(url(page)).toHaveValue(MINE);
    expect((await stored()).url).toBe(MINE);
    await close();
  });
}

test('an edited tab can load the newer version, from Save and from the notice', async ({ browser }) => {
  const { page, close } = await openWindow(browser);
  await url(page).fill(MINE);
  await savedElsewhere({ url: NEWER });
  await expect(notice(page)).toBeVisible();
  await save(page);
  await conflict(page).getByRole('button', { name: /^Discard my edits/ }).click();
  await expect(url(page)).toHaveValue(NEWER);
  await expect(edited(page)).toHaveCount(0);
  await expect(notice(page)).toHaveCount(0);
  expect((await stored()).url).toBe(NEWER);

  await url(page).fill(MINE);
  await savedElsewhere({ url: `${NEWER}?again` });
  await notice(page).getByRole('button', { name: 'Load newer version' }).click();
  await page.getByRole('dialog', { name: 'Load the newer version?' }).getByRole('button', { name: 'Discard my edits' }).click();
  await expect(url(page)).toHaveValue(/v2\/orders/);
  await expect(edited(page)).toHaveCount(0);
  await close();
});

test('an edited tab restored by a reload still asks before it replaces the newer version', async ({ browser }) => {
  const { page, close } = await openWindow(browser);
  await url(page).fill(MINE);
  await expect(edited(page)).toBeVisible();
  await page.goto('about:blank');
  await savedElsewhere({ url: NEWER });
  await page.goto('/#/api');
  await expect(url(page)).toHaveValue(MINE, { timeout: 60_000 });
  await expect(notice(page)).toBeVisible();
  await save(page);
  await expect(conflict(page)).toBeVisible();
  await page.keyboard.press('Escape');
  expect((await stored()).url).toBe(NEWER);
  await close();
});

test('an edited tab restored by a reload has no credentials of the newer version, and says so', async ({ browser }) => {
  const key = (value: string) => ({ headers: [{ key: 'X-Api-Key', value, enabled: true }] });
  await savedElsewhere(key('first-key'));
  const { page, close } = await openWindow(browser);
  await url(page).fill(MINE);
  await savedElsewhere(key('second-key'));
  await expect(notice(page)).toBeVisible();
  await expect(notice(page)).not.toContainText('X-Api-Key');
  await page.reload();
  await expect(url(page)).toHaveValue(MINE, { timeout: 60_000 });
  await expect(notice(page)).toContainText('Enter them again: X-Api-Key');
  if (SHOTS) {
    await page.screenshot({ path: `${SHOTS}/api-lost-credential.png` });
    await page.emulateMedia({ colorScheme: 'dark' });
    await page.screenshot({ path: `${SHOTS}/api-lost-credential-dark.png`, animations: 'disabled' });
  }
  expect(await page.evaluate(() => JSON.stringify(localStorage))).not.toMatch(/(first|second)-key/);
  await page.getByRole('tab', { name: /^Headers/ }).click();
  await expect(page.locator('.kv-row .kv-val').first()).toHaveValue('');
  await page.locator('.kv-row .kv-val').first().fill('typed');
  await expect(notice(page)).not.toContainText('X-Api-Key');
  await close();
});

test('a background tab that follows a newer version leaves the URL being typed alone', async ({ browser }) => {
  const { page, close } = await openWindow(browser);
  await page.getByRole('button', { name: 'New request tab' }).click();
  await url(page).fill('https://example.com/typing?a');
  await savedElsewhere({ url: NEWER, method: 'PUT' });
  await expect(page.locator('.req-tab', { hasText: 'Orders' })).toContainText('PUT');
  await expect(url(page)).toHaveValue('https://example.com/typing?a');
  await close();
});

test('a rename elsewhere is kept by a save here, without a question', async ({ browser }) => {
  const { page, close } = await openWindow(browser);
  await url(page).fill(MINE);
  await savedElsewhere({ name: 'Orders, renamed' });
  await expect(page.locator('.req-tab.active .req-tab-label')).toHaveText('Orders, renamed');
  await expect(notice(page)).toHaveCount(0);
  await save(page);
  await expect(edited(page)).toHaveCount(0);
  await expect(conflict(page)).toHaveCount(0);
  const now = await stored();
  expect([now.name, now.url]).toEqual(['Orders, renamed', MINE]);
  await close();
});
