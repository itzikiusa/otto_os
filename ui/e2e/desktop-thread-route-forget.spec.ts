import { test, expect, type APIRequestContext, type Page } from '@playwright/test';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { apiCtx } from './seed';

// A remembered route — the sidebar's resume point for Threads / Agents, the
// saved Agents tabs, a relaunch — whose thread was deleted since is dropped
// quietly: the route goes to the list and the id leaves the saved state. Only
// a link someone followed to a missing thread still says why ("Couldn't open
// this thread"). 0.5.0 toasted that on every visit to Threads.

let ctx: APIRequestContext;
let base = '';
let wsId = '';
let dir = '';
const made: string[] = [];

async function thread(title: string): Promise<string> {
  const t = await ctx.post(`${base}/api/v1/workspaces/${wsId}/runtime-sessions`, { data: { provider: 'codex', cwd: dir, title } });
  expect(t.ok(), await t.text()).toBeTruthy();
  const id = (await t.json()).id as string;
  made.push(id);
  return id;
}

async function remove(id: string): Promise<void> {
  const d = await ctx.delete(`${base}/api/v1/runtime-sessions/${id}`);
  expect(d.ok(), await d.text()).toBeTruthy();
}

test.beforeAll(async () => {
  ({ ctx, base } = await apiCtx());
  dir = mkdtempSync(join(tmpdir(), 'otto-e2e-thread-forget-'));
  const w = await ctx.post(`${base}/api/v1/workspaces`, { data: { name: 'Forget WS', root_path: dir } });
  expect(w.ok(), await w.text()).toBeTruthy();
  wsId = (await w.json()).id as string;
});

test.afterAll(async () => {
  for (const id of made) await ctx.delete(`${base}/api/v1/runtime-sessions/${id}`).catch(() => {});
  await ctx?.dispose();
  if (dir) rmSync(dir, { recursive: true, force: true });
});

test.beforeEach(async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser project only');
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.addInitScript((id) => {
    if (sessionStorage.getItem('thread-forget-init')) return;
    sessionStorage.setItem('thread-forget-init', '1');
    localStorage.setItem('otto_workspace', id as string);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_nav_all_ws', '0');
    localStorage.setItem('otto_view_mode', 'tabs');
  }, wsId);
});

const hash = (page: Page) => page.evaluate(() => location.hash);
async function navTo(page: Page, id: string) {
  // Threads collapses the navigator when it mounts. After reload a click
  // can otherwise latch onto the outgoing button as it becomes hidden.
  if (id === 'agents' && (await hash(page)).startsWith('#/threads')) {
    await expect(page.getByTestId('threads-page')).toBeVisible();
  }
  await page.locator(`:is(.nav-item, .rail-btn)[data-nav-id="${id}"]:visible`).first().click();
}
const openToast = (page: Page) => page.getByText(/Couldn’t open this (thread|session)/);
/** Where routes, Threads panes and Agents tabs/panes are remembered. */
const memory = (page: Page) =>
  page.evaluate(() =>
    Object.keys(localStorage)
      .filter((k) => /^otto_(last_by_module|last_route|threads_v1|tabs_|panes_)/.test(k))
      .map((k) => localStorage.getItem(k))
      .join('\n'),
  );

async function quietly(page: Page): Promise<void> {
  await page.waitForTimeout(1500); // ui-guards: allow — proves an absence (no toast)
  await expect(openToast(page)).toHaveCount(0);
}

test('Threads: a remembered route to a deleted thread goes to the list quietly; a followed link still says why', async ({ page }) => {
  const mine = await thread('Pirlo chat');
  const later = await thread('Rui Costa chat');
  // Deleted in the app (from its Agents pane); the sidebar resumes Threads on it.
  await page.goto(`/#/threads/${mine}`);
  await expect(page.getByTestId(`runtime-thread-${mine}`).first()).toBeVisible({ timeout: 30_000 });
  await page.goto(`/#/agents/${mine}`);
  const pane = page.getByTestId(`thread-pane-${mine}`);
  await expect(pane).toBeVisible({ timeout: 30_000 });
  await pane.getByRole('button', { name: /^More…/ }).click();
  await page.getByRole('menuitem', { name: 'Delete thread…' }).click();
  await page.getByRole('dialog').getByRole('button', { name: /^Delete/ }).click();
  await expect(pane).toHaveCount(0, { timeout: 10_000 });
  await navTo(page, 'threads');
  await quietly(page);
  await expect.poll(() => hash(page)).toBe('#/threads');
  expect(await memory(page)).not.toContain(mine);
  // …and opens on the thread still there, not on an empty composer.
  await expect(page.locator('[data-testid^="runtime-thread-"]').first()).toBeVisible({ timeout: 10_000 });
  await expect(page.getByTestId('new-thread-stage')).toHaveCount(0);

  // Deleted elsewhere (the API), then a relaunch with the stale id remembered.
  await page.goto(`/#/threads/${later}`);
  await expect(page.getByTestId(`runtime-thread-${later}`).first()).toBeVisible({ timeout: 30_000 });
  await navTo(page, 'agents');
  await expect.poll(() => hash(page)).toMatch(/^#\/agents/);
  await remove(later);
  await page.reload();
  await navTo(page, 'threads');
  await quietly(page);
  await expect.poll(() => hash(page)).toBe('#/threads');
  expect(await memory(page)).not.toContain(later);

  // Someone followed a link to it: say why.
  await page.goto(`/#/threads/${mine}`);
  await expect(page.getByText('Couldn’t open this thread')).toBeVisible({ timeout: 10_000 });
});

test('Agents: a remembered route or saved pane of a deleted thread is dropped quietly', async ({ page }) => {
  const gone = await thread('Kaka chat');
  await page.goto(`/#/agents/${gone}`);
  await expect(page.getByTestId(`thread-pane-${gone}`)).toBeVisible({ timeout: 30_000 });
  await navTo(page, 'threads');
  await expect.poll(() => hash(page)).toMatch(/^#\/threads/);
  await remove(gone);
  // A relaunch: the saved tab and the resume point both still name it.
  await page.reload();
  await navTo(page, 'agents');
  await quietly(page);
  await expect.poll(() => hash(page)).toBe('#/agents');
  await expect(page.getByTestId(`thread-pane-${gone}`)).toHaveCount(0);
  expect(await memory(page)).not.toContain(gone);

  // Only the route remembers it (its tab was closed in another window).
  const also = await thread('Crespo chat');
  await page.goto(`/#/agents/${also}`);
  await expect(page.getByTestId(`thread-pane-${also}`)).toBeVisible({ timeout: 30_000 });
  await navTo(page, 'threads');
  await expect.poll(() => hash(page)).toMatch(/^#\/threads/);
  await remove(also);
  await page.evaluate(() => Object.keys(localStorage).filter((k) => /^otto_(tabs|panes)_/.test(k)).forEach((k) => localStorage.removeItem(k)));
  const r2 = await ctx.post(`${base}/api/v1/workspaces/${wsId}/sessions`, { data: { kind: 'agent', provider: 'shell', title: 'Pirlo shell', cwd: dir, meta: { origin: 'e2e' } } });
  const kept2 = (await r2.json()).id as string;
  await page.reload();
  await navTo(page, 'agents');
  await quietly(page);
  // …and opens the session still there, not "No open tabs".
  await expect(page.locator(`[data-pane-key][data-session="${kept2}"]`)).toBeVisible({ timeout: 10_000 });
  expect(await memory(page)).not.toContain(also);
  await ctx.delete(`${base}/api/v1/sessions/${kept2}`);
  // Wait for the delete WebSocket event to close kept2's pane and settle the
  // route on `#/agents` before navigating to the dead link (otherwise the late
  // session_deleted handler can clobber `#/agents/${gone}` back to `#/agents`).
  await expect(page.locator(`[data-pane-key][data-session="${kept2}"]`)).toHaveCount(0, { timeout: 10_000 });
  // Someone followed a link to it: say why.
  await page.goto(`/#/agents/${gone}`);
  await expect(page.getByText('Couldn’t open this session')).toBeVisible({ timeout: 10_000 });
});

test('a link to a session lands on that session: a Threads terminal-dock shell on Agents, a Threads terminal thread on Threads', async ({ page }) => {
  const shell = async (title: string, meta: Record<string, unknown>): Promise<string> => {
    const r = await ctx.post(`${base}/api/v1/workspaces/${wsId}/sessions`, { data: { kind: 'agent', provider: 'shell', title, cwd: dir, meta: { origin: 'e2e', ...meta } } });
    expect(r.ok(), await r.text()).toBeTruthy();
    return (await r.json()).id as string;
  };
  // A shell the Threads terminal dock started: Threads has no pane for it.
  const dock = await shell('Baresi dock shell', { surface: 'threads', threads_terminal: true });
  // A terminal thread (a Threads-scope agent session): Threads shows it.
  const term = await shell('Maldini terminal thread', { surface: 'threads' });
  try {
    for (const cold of [true, false]) {
      if (cold) await page.goto(`/#/agents/${dock}`);
      else await page.evaluate((sid) => (location.hash = `#/agents/${sid}`), dock);
      await expect(page.locator(`[data-pane-key][data-session="${dock}"]`), `dock shell, cold=${cold}`).toBeVisible({ timeout: 30_000 });
      expect(await hash(page)).toBe(`#/agents/${dock}`);
      await expect(page.getByTestId('new-thread-stage')).toHaveCount(0);

      await page.evaluate((sid) => (location.hash = `#/agents/${sid}`), term);
      await expect.poll(() => hash(page), { timeout: 15_000 }).toBe(`#/threads/${term}`);
      await expect(page.getByTestId(`thread-pane-${term}`), `terminal thread, cold=${cold}`).toBeVisible({ timeout: 30_000 });
      await expect(page.getByTestId('new-thread-stage')).toHaveCount(0);
    }
  } finally {
    for (const id of [dock, term]) await ctx.delete(`${base}/api/v1/sessions/${id}`).catch(() => {});
  }
});

test('Agents with no open tab shows no first-run coach to someone who has sessions (here: a "No workspace" one)', async ({ page }) => {
  const r = await ctx.post(`${base}/api/v1/workspaces/scratch/sessions`, {
    data: { kind: 'agent', provider: 'shell', title: 'Nesta scratch', cwd: dir, meta: { origin: 'e2e' } },
  });
  expect(r.ok(), await r.text()).toBeTruthy();
  const id = (await r.json()).id as string;
  try {
    await page.addInitScript(() => localStorage.removeItem('otto_firstrun_dismissed'));
    await page.goto('/#/agents');
    await expect(page.getByTestId(`agents-row-${id}`)).toBeVisible({ timeout: 30_000 });
    await expect(page.getByText('Let’s launch your first agent')).toHaveCount(0);
  } finally {
    await ctx.delete(`${base}/api/v1/sessions/${id}`).catch(() => {});
  }
});

test('deleting the thread open on Threads reads it no more and leaves nothing behind', async ({ page }) => {
  const id = await thread('Ambrosini chat');
  // A slow runner: the agent stopping sends its events over the WS, and they
  // can land after the DELETE's answer. Hold them until it has.
  let holding = false;
  const held: (() => void)[] = [];
  await page.routeWebSocket(/\/ws\/events/, (ws) => {
    const server = ws.connectToServer();
    ws.onMessage((m) => server.send(m));
    server.onMessage((m) => (holding && String(m).includes(id) ? held.push(() => ws.send(m)) : ws.send(m)));
  });
  await page.goto(`/#/threads/${id}`);
  const view = page.getByTestId(`runtime-thread-${id}`).first();
  await expect(view).toBeVisible({ timeout: 30_000 });
  const after: string[] = [];
  let deleted = false;
  page.on('request', (r) => {
    const p = new URL(r.url()).pathname;
    if (!p.includes(id)) return;
    if (r.method() === 'DELETE') deleted = true;
    else if (deleted) after.push(`${r.method()} ${p}`);
  });
  await page.getByTestId('threads-thread-menu').click();
  await page.locator('.ctx-menu').getByRole('menuitem', { name: 'Delete thread…' }).click();
  holding = true;
  await page.getByRole('dialog').getByRole('button', { name: /^Delete/ }).click();
  await expect(view).toHaveCount(0, { timeout: 10_000 });
  await expect.poll(() => held.length, { message: 'the agent stopping sent events' }).toBeGreaterThan(0);
  held.forEach((send) => send());
  await quietly(page);
  expect(deleted, 'the thread was deleted').toBe(true);
  expect(after, 'reads after the delete').toEqual([]);
  expect(await memory(page)).not.toContain(id);
});

test('a thread being deleted is not read while its DELETE is on the wire', async ({ page }) => {
  const id = await thread('Seedorf chat');
  await page.goto(`/#/threads/${id}`);
  const view = page.getByTestId(`runtime-thread-${id}`).first();
  await expect(view).toBeVisible({ timeout: 30_000 });
  // The daemon deletes at once (its agent stopping sends its events over the
  // WS) but the answer lands late: a liveness tick and a focus wake pass first.
  let answered: () => void = () => {};
  const late = new Promise<void>((done) => (answered = done));
  await page.route(`**/api/v1/runtime-sessions/${id}`, async (route) => {
    if (route.request().method() !== 'DELETE') return route.fallback();
    const res = await route.fetch();
    await late;
    await route.fulfill({ response: res });
  });
  const during: string[] = [];
  let deleted = false;
  page.on('request', (r) => {
    const p = new URL(r.url()).pathname;
    if (!p.includes(id)) return;
    if (r.method() === 'DELETE') deleted = true;
    else if (deleted) during.push(`${r.method()} ${p}`);
  });
  await page.getByTestId('threads-thread-menu').click();
  await page.locator('.ctx-menu').getByRole('menuitem', { name: 'Delete thread…' }).click();
  await page.getByRole('dialog').getByRole('button', { name: /^Delete/ }).click();
  await expect.poll(() => deleted).toBe(true);
  await page.waitForTimeout(4500); // ui-guards: allow — a liveness tick (4 s) passes with the DELETE pending
  await page.evaluate(() => window.dispatchEvent(new Event('focus')));
  await page.waitForTimeout(500); // ui-guards: allow — proves an absence (no read)
  answered();
  await expect(view).toHaveCount(0, { timeout: 10_000 });
  await quietly(page);
  expect(during, 'reads while and after the delete').toEqual([]);
});
