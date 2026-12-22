import { expect, test, type Browser } from '@playwright/test';
import { closeWindows, liveApi, openWindow, prove, record, text, watch, WATCH_MS, type Api, type Win } from './live-proof';
import { apiCtx, seedWorkspace } from './seed';

// API client. A1 can lose data, so it is recorded field by field: what A shows
// after someone else saved the request it has open, and what the stored request
// holds once A presses Save without having typed anything.
test.beforeEach(({}, info) => { test.skip(info.project.name !== 'live-proof', 'npx playwright test -c playwright.live-proof.config.ts'); });

let api: Api;
let ws = '';
test.beforeEach(async () => {
  api = await liveApi();
  const { ctx, base } = await apiCtx();
  ws = await seedWorkspace(ctx, base, 'Live proof API');
  await ctx.dispose();
});
test.afterEach(async () => { await closeWindows(); await api?.dispose(); });

const ORIGINAL = {
  name: 'Orders', method: 'POST', url: 'https://example.com/v1/orders',
  headers: [{ key: 'X-Team', value: 'one', enabled: true }], query: [], body_mode: 'json', body: '{"v":1}', auth: { type: 'none' },
};
const CHANGED = { ...ORIGINAL, method: 'PUT', url: 'https://example.com/v2/orders', headers: [{ key: 'X-Team', value: 'two', enabled: true }], body: '{"v":2}' };
const fields = (r: any) => ({ method: r.method, url: r.url, headers: (r.headers ?? []).map((h: any) => `${h.key}: ${h.value}`), body: r.body });

const urlOf = (w: Win) => w.page.getByLabel('Request URL', { exact: true });
const methodOf = (w: Win) => w.page.getByLabel('HTTP method', { exact: true });
async function shown(w: Win): Promise<Record<string, unknown>> {
  return {
    method: await methodOf(w).inputValue(),
    url: await urlOf(w).inputValue(),
    edited: await w.page.locator('.edited').isVisible(),
    toast: await text(w.page.locator('.toast')),
    dialog: await text(w.page.getByRole('dialog')),
  };
}
async function openRequest(browser: Browser): Promise<Win> {
  const w = await openWindow(browser, 'api', ws);
  await expect(urlOf(w)).toHaveValue(ORIGINAL.url, { timeout: 30_000 });
  await expect(w.page.locator('.edited')).toHaveCount(0);
  return w;
}
async function save(w: Win): Promise<void> {
  const done = w.page.waitForResponse((r) => r.request().method() === 'PATCH' && /api-client\/requests\//.test(r.url()), { timeout: 15_000 }).catch(() => null);
  await w.page.getByRole('button', { name: 'Save', exact: true }).click();
  await done;
}

for (const from of ['window B', 'REST'] as const) {
  test(`A1: a request open and unedited in A, changed and saved from ${from}, then Save in A`, async ({ browser }) => {
    const path = `/workspaces/${ws}/api-client/requests`;
    const { id } = await api.post(path, ORIGINAL);
    const a = await openRequest(browser);
    const before = await shown(a);
    if (from === 'REST') await api.patch(`${path}/${id}`, CHANGED);
    else {
      const b = await openRequest(browser);
      await methodOf(b).selectOption(CHANGED.method);
      await urlOf(b).fill(CHANGED.url);
      await b.page.getByRole('tab', { name: /^Headers/ }).click();
      await b.page.locator('.kv-row .kv-val').first().fill('two');
      await save(b);
      await b.close();
    }
    const stored = fields(await api.get(`${path}/${id}`));
    expect(stored.url, 'the other side really saved it').toBe(CHANGED.url);
    const ms = await watch(async () => (await urlOf(a).inputValue()) === CHANGED.url);
    const after = await shown(a);
    await a.page.screenshot({ path: test.info().outputPath('a-before-save.png') });
    const list = await text(a.page.getByRole('tree').or(a.page.locator('.tree')));
    await save(a);
    await a.page.waitForTimeout(1_000); // ui-guards: allow — a refused save would show its notice here
    const afterSave = await shown(a);
    const storedAfterSave = fields(await api.get(`${path}/${id}`));
    record({
      row: 'B/A1', what: `open unedited request changed and saved from ${from}`, ms, watchedMs: WATCH_MS,
      before, after, list, stored, savedInA: afterSave, storedAfterSave, events: [...new Set(a.events)],
      verdict: ms === null ? 'STALE' : 'LIVE', dataLost: storedAfterSave.url !== CHANGED.url,
    });
    test.fail(true, 'B/A1: an unedited open request keeps its old text, and Save writes it over the newer version');
    expect.soft(ms, 'A shows the newer version').not.toBeNull();
    expect(storedAfterSave, 'Save in A keeps what the other side saved').toEqual(stored);
  });
}

test('A1: after a reload, and after closing the tab, does A show the newer version?', async ({ browser }) => {
  const path = `/workspaces/${ws}/api-client/requests`;
  const { id } = await api.post(path, ORIGINAL);
  const a = await openRequest(browser);
  await prove({
    row: 'B/A1 (reload)', what: 'open unedited request changed over REST, then A reloaded', a,
    change: () => api.patch(`${path}/${id}`, CHANGED),
    shows: async () => (await urlOf(a).inputValue()) === CHANGED.url,
    reads: async () => JSON.stringify(await shown(a)),
    // The tab itself is kept in local storage, so a reload may bring the old
    // text back: record that, then prove the change with a fresh window.
    proof: async () => {
      await a.page.reload();
      await expect(urlOf(a)).toBeVisible({ timeout: 30_000 });
      await a.page.waitForTimeout(3_000); // ui-guards: allow — the restored tab's saved row loads
      const reloaded = await shown(a);
      const c = await openWindow(browser, 'api', ws);
      await expect(urlOf(c)).toHaveValue(CHANGED.url, { timeout: 30_000 });
      record({ row: 'B/A1 (reload)', note: 'A after a reload / a fresh window', reloaded, fresh: await shown(c) });
      await c.close();
    },
    gap: 'B/A1: an unedited open request keeps its old text (also after a reload)',
  });
});

test('12: a request and a collection added while the socket was down', async ({ browser }) => {
  await api.post(`/workspaces/${ws}/api-client/requests`, ORIGINAL);
  const a = await openRequest(browser);
  await prove({
    row: 'B/A2', what: 'POST a collection and a request while the event socket was cut, then reconnected', a, watchMs: 60_000,
    change: () => a.whileCut(async () => {
      await api.post(`/workspaces/${ws}/api-client/collections`, { name: 'Added offline' });
      await api.post(`/workspaces/${ws}/api-client/requests`, { ...ORIGINAL, name: 'Request offline' });
    }),
    shows: async () => (await a.page.getByText('Added offline').count()) > 0 && (await a.page.getByText('Request offline').count()) > 0,
    reads: async () => `collection: ${await a.page.getByText('Added offline').count()}, request: ${await a.page.getByText('Request offline').count()}`,
    gap: 'B/A2: the resync reloads the history only',
  });
  await a.close();
});
