import { test, expect, devices, type APIRequestContext, type Page } from '@playwright/test';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { apiCtx } from './seed';
import { requireThreadMeta } from './daemonFeatures';
import { showThreadList } from './helpers';

// Pins, History and "seen" live on the thread (docs/contracts/api.md
// PATCH /runtime-sessions/{id} `meta`), so a Mac and a phone on one daemon
// agree — live, with no reload. Real structured threads (fake codex).

let ctx: APIRequestContext;
let base = '';
let wsId = '';
let root = '';
const ids: Record<string, string> = {};

test.describe.configure({ mode: 'serial' });

async function thread(key: string, title: string, prompt: string): Promise<void> {
  const r = await ctx.post(`${base}/api/v1/workspaces/${wsId}/runtime-sessions`, { data: { provider: 'codex', cwd: root, title } });
  expect(r.ok(), await r.text()).toBeTruthy();
  ids[key] = (await r.json()).id as string;
  expect((await ctx.post(`${base}/api/v1/runtime-sessions/${ids[key]}/prompt`, { data: { text: prompt } })).ok()).toBeTruthy();
}

async function idle(id: string): Promise<void> {
  await expect
    .poll(async () => ((await (await ctx.get(`${base}/api/v1/runtime-sessions/${id}`)).json()) as { status: string; last_turn_status?: string }).last_turn_status ?? '', { timeout: 30_000 })
    .toBe('completed');
}

test.beforeAll(async () => {
  ({ ctx, base } = await apiCtx());
  await requireThreadMeta(ctx, base);
  root = mkdtempSync(join(tmpdir(), 'otto-e2e-sync-'));
  writeFileSync(join(root, 'README.md'), '# Sync\n');
  const r = await ctx.post(`${base}/api/v1/workspaces`, { data: { name: 'Sync WS', root_path: root } });
  expect(r.ok(), await r.text()).toBeTruthy();
  wsId = (await r.json()).id as string;
  await thread('home', 'Sync home thread', 'hello');
  await thread('pin', 'Sync pin me', 'hello');
  await thread('hist', 'Sync move me', 'hello');
  await thread('done', 'Sync finish me', 'hello');
  for (const id of Object.values(ids)) await idle(id);
});

test.afterAll(async () => {
  for (const id of Object.values(ids)) await ctx.post(`${base}/api/v1/runtime-sessions/${id}/close`).catch(() => {});
  await ctx?.dispose();
  if (root) rmSync(root, { recursive: true, force: true });
});

async function open(page: Page): Promise<void> {
  await page.addInitScript((id) => {
    if (sessionStorage.getItem('sync-init')) return;
    sessionStorage.setItem('sync-init', '1');
    localStorage.setItem('otto_workspace', id as string);
    localStorage.removeItem('otto_threads_v1');
  }, wsId);
  await page.goto(`/#/threads/${ids.home}`);
  await expect(page.getByTestId(`runtime-thread-${ids.home}`)).toBeVisible({ timeout: 30_000 });
}

test('a pin, History and "seen" made on one device show on the other at once', async ({ page, browser }, info) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await open(page);
  const mac = page.getByTestId('threads-sidebar');

  const phoneCtx = await browser.newContext({ ...devices['iPhone 14'], storageState: info.project.use.storageState as string, baseURL: info.project.use.baseURL });
  const phone = await phoneCtx.newPage();
  await open(phone);
  await showThreadList(phone);
  const sheet = phone.getByTestId('threads-sidebar');
  await expect(sheet).toBeVisible();

  // Mac pins → the phone's sheet shows it pinned, live.
  await mac.getByTestId(`thread-row-${ids.pin}`).hover();
  await page.getByTestId(`thread-pin-${ids.pin}`).click();
  await expect(mac.getByTestId(`thread-pinned-${ids.pin}`)).toBeVisible();
  await expect(sheet.getByTestId(`thread-pinned-${ids.pin}`)).toBeVisible({ timeout: 15_000 });

  // Undo goes through the same write: unpinned on both.
  await page.locator('.toast', { hasText: 'Pinned' }).locator('.toast-action').click();
  await expect(sheet.getByTestId(`thread-pinned-${ids.pin}`)).toHaveCount(0, { timeout: 15_000 });
  await mac.getByTestId(`thread-row-${ids.pin}`).hover();
  await page.getByTestId(`thread-pin-${ids.pin}`).click();
  await expect(sheet.getByTestId(`thread-pinned-${ids.pin}`)).toBeVisible({ timeout: 15_000 });

  // The phone moves one to History (long press › Move to History) → gone from the Mac's list.
  const main = sheet.getByTestId(`thread-row-${ids.hist}`).locator('.tr-main');
  const box = (await main.boundingBox())!;
  const at = { pointerType: 'touch', isPrimary: true, clientX: box.x + 40, clientY: box.y + 20 };
  await main.dispatchEvent('pointerdown', at);
  await expect(phone.locator('.ctx-menu')).toBeVisible();
  await main.dispatchEvent('pointerup', at);
  await phone.locator('.ctx-menu').getByRole('menuitem', { name: 'Move to History' }).tap();
  await expect(mac.getByTestId('threads-active-list').getByTestId(`thread-row-${ids.hist}`)).toHaveCount(0, { timeout: 15_000 });
  await mac.getByTestId('threads-history-toggle').click();
  await expect(mac.getByTestId(`thread-history-${ids.hist}`)).toBeVisible();

  // A turn ends while neither device has the thread in front: Done on both.
  // The phone opens it → the Mac's Done clears, live.
  await ctx.post(`${base}/api/v1/runtime-sessions/${ids.done}/prompt`, { data: { text: 'hello again' } });
  await expect(mac.getByTestId(`thread-status-${ids.done}`)).toHaveText('Done', { timeout: 30_000 });
  await expect(sheet.getByTestId(`thread-status-${ids.done}`)).toHaveText('Done', { timeout: 30_000 });
  await sheet.getByTestId(`thread-row-${ids.done}`).locator('.tr-main').tap();
  await expect(phone.getByTestId(`runtime-thread-${ids.done}`)).toBeVisible();
  await expect(mac.getByTestId(`thread-status-${ids.done}`)).not.toHaveText('Done', { timeout: 15_000 });

  // A reload (a new device's first look) reads it all from the threads.
  await page.reload();
  await expect(mac.getByTestId(`thread-pinned-${ids.pin}`)).toBeVisible({ timeout: 30_000 });
  await expect(mac.getByTestId('threads-active-list').getByTestId(`thread-row-${ids.hist}`)).toHaveCount(0);
  await expect(mac.getByTestId(`thread-status-${ids.done}`)).not.toHaveText('Done');
  const rows = (await (await ctx.get(`${base}/api/v1/workspaces/${wsId}/runtime-sessions`)).json()) as { id: string; meta?: Record<string, unknown> }[];
  const meta = (k: string) => rows.find((r) => r.id === ids[k])?.meta ?? {};
  expect(meta('pin').thread_pinned).toBe(true);
  expect(meta('hist').thread_history).toBe(true);
  expect(typeof meta('done').thread_seen_at).toBe('string');
  await phoneCtx.close();
});

test('the old local pins move onto the threads once; a refused write rolls back', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  // This browser still has an old local list (before pins lived on threads).
  await page.addInitScript(([w, home]) => {
    if (sessionStorage.getItem('mig-init')) return;
    sessionStorage.setItem('mig-init', '1');
    localStorage.setItem('otto_workspace', w);
    localStorage.removeItem('otto_threads_meta_migrated');
    localStorage.setItem('otto_threads_v1', JSON.stringify({ pinnedIds: [home, 'gone-thread'], settledIds: [] }));
  }, [wsId, ids.home]);
  await page.goto(`/#/threads/${ids.pin}`);
  const mac = page.getByTestId('threads-sidebar');
  await expect(mac.getByTestId(`thread-pinned-${ids.home}`)).toBeVisible({ timeout: 30_000 });
  await expect
    .poll(async () => ((await (await ctx.get(`${base}/api/v1/runtime-sessions/${ids.home}`)).json()) as { meta?: Record<string, unknown> }).meta?.thread_pinned, { timeout: 15_000 })
    .toBe(true);
  await expect.poll(() => page.evaluate(() => JSON.parse(localStorage.getItem('otto_threads_v1') ?? '{}').pinnedIds ?? null)).toBeNull();

  // A list longer than the sidebar never squeezes Pinned to nothing under it
  // (InboxFold in a scrolling column): its rows stay full height and reachable.
  await page.setViewportSize({ width: 1440, height: 380 });
  const pinned = mac.getByTestId('threads-pinned-list');
  await expect
    .poll(() => pinned.evaluate((el) => Math.round(el.closest('section')!.getBoundingClientRect().height - el.getBoundingClientRect().height)))
    .toBeGreaterThanOrEqual(0);

  // The daemon refuses: the pin rolls back with the shared error toast.
  await page.route('**/api/v1/runtime-sessions/*', (route) =>
    route.request().method() === 'PATCH' ? route.fulfill({ status: 403, json: { title: 'Forbidden', detail: 'not yours' } }) : route.fallback(),
  );
  await mac.getByTestId(`thread-pinned-${ids.home}`).hover();
  await mac.getByTestId(`thread-pinned-${ids.home}`).locator('.tr-main').click({ button: 'right' });
  await page.locator('.ctx-menu').getByRole('menuitem', { name: 'Unpin thread' }).click();
  await expect(page.locator('.toast', { hasText: 'Couldn’t save that change' })).toBeVisible();
  await expect(mac.getByTestId(`thread-pinned-${ids.home}`)).toBeVisible();
});

test('a missed turn and a pin catch up after network loss without replacing the unsent draft', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  // Browser offline emulation can leave an established loopback WebSocket
  // live, and WebKit can still open a new one. Close it and refuse attempts
  // during the outage without intercepting the protocol or any messages.
  await page.addInitScript(() => {
    let offline = false;
    window.addEventListener('drop-test-stream', () => { offline = true; });
    window.addEventListener('restore-test-stream', () => { offline = false; });
    window.WebSocket = new Proxy(window.WebSocket, {
      construct(target, args) {
        if (offline && new URL(args[0], location.href).pathname.endsWith('/ws/events')) {
          throw new DOMException('Test device disconnected', 'NetworkError');
        }
        const ws = Reflect.construct(target, args) as WebSocket;
        if (new URL(ws.url).pathname.endsWith('/ws/events')) {
          ws.addEventListener('open', () => { document.documentElement.dataset.eventsConnected = 'yes'; });
          ws.addEventListener('close', () => { document.documentElement.dataset.eventsConnected = 'no'; });
          window.addEventListener('drop-test-stream', () => ws.close(), { once: true });
        }
        return ws;
      },
    });
  });
  await open(page);
  await expect(page.locator('html')).toHaveAttribute('data-events-connected', 'yes');
  const current = page.getByTestId(`runtime-thread-${ids.home}`);
  const composer = current.getByTestId('runtime-composer');
  const saved = current.getByTestId('runtime-draft-status');
  const reply = current.locator('.rt-assistant', { hasText: 'from the other device' });
  const pin = page.getByTestId(`thread-pinned-${ids.done}`);
  const draft = 'Unsent before and after reconnect';
  await composer.fill(draft);
  await expect(saved).toHaveAttribute('data-state', 'saved');
  await expect(pin).toHaveCount(0);
  const edited = draft + '\nTyped while the phone was offline.';
  await page.context().setOffline(true);
  try {
    await page.evaluate(() => window.dispatchEvent(new Event('drop-test-stream')));
    await expect(page.locator('html')).toHaveAttribute('data-events-connected', 'no');
    await composer.fill(edited);
    await expect(saved).toHaveAttribute('data-state', 'error');
    const sessions = base + '/api/v1/runtime-sessions/';
    const pinned = await ctx.patch(sessions + ids.done, { data: { meta: { thread_pinned: true } } });
    expect(pinned.ok(), await pinned.text()).toBeTruthy();
    const posted = await ctx.post(sessions + ids.home + '/prompt', { data: { text: 'from the other device' } });
    expect(posted.ok(), await posted.text()).toBeTruthy();
    await idle(ids.home);
    await expect(pin).toHaveCount(0);
    await expect(reply).toHaveCount(0);
  } finally {
    await page.context().setOffline(false);
    await page.evaluate(() => window.dispatchEvent(new Event('restore-test-stream')));
  }
  await expect(page.locator('html')).toHaveAttribute('data-events-connected', 'yes', { timeout: 20_000 });
  await expect(pin).toBeVisible({ timeout: 15_000 });
  await expect(reply).toHaveCount(1, { timeout: 15_000 });
  await expect(composer).toHaveValue(edited);
  await saved.getByRole('button', { name: /Retry/ }).click();
  await expect(saved).toHaveAttribute('data-state', 'saved');
  await page.reload();
  await expect(composer).toHaveValue(edited);
  await expect(reply).toHaveCount(1);
});
