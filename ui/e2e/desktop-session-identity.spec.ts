import { test, expect, type APIRequestContext, type Page } from '@playwright/test';
import { apiCtx, tempDir } from './seed';
import { writeChat } from './long-chat-fixture';

// Track the browser's writes, independently of the sessions created by the fixture.
// The test daemon runs inert shells and otto-fake-codex, never a live provider.
let ctx: APIRequestContext;
let api: string, wsId: string, cwd: string, parent: string;
let runtimeId = '';
let writes: string[];
type ObservedWindow = typeof window & { eventSockets: WebSocket[] };

async function shell(title: string, meta = {}) {
  const r = await ctx.post(`${api}/workspaces/${wsId}/sessions`, {
    data: { kind: 'agent', provider: 'shell', title, cwd, meta: { origin: 'e2e', ...meta } },
  });
  expect(r.ok(), await r.text()).toBeTruthy();
  return (await r.json()).id as string;
}

test.beforeEach(async ({ page }, info) => {
  test.skip(!['desktop-browser', 'desktop-webkit'].includes(info.project.name), 'desktop keyboard and split layouts');
  const setup = await apiCtx();
  ctx = setup.ctx;
  api = setup.base + '/api/v1';
  cwd = tempDir('otto-identity-');
  const ws = await ctx.post(`${api}/workspaces`, { data: { name: 'Release checks', root_path: cwd } });
  expect(ws.ok(), await ws.text()).toBeTruthy();
  wsId = (await ws.json()).id;
  parent = await shell('Build plan');
  runtimeId = '';
  writes = [];
  await page.addInitScript(() => {
    const { eventSockets } = Object.assign(window, { eventSockets: [] as WebSocket[] });
    window.WebSocket = class extends WebSocket {
      constructor(...args: ConstructorParameters<typeof WebSocket>) {
        super(...args);
        if (new URL(this.url).pathname === '/ws/events') eventSockets.push(this);
      }
    };
  });
  page.on('request', req => {
    const path = new URL(req.url()).pathname;
    if (req.method() !== 'POST') return;
    if (/\/(?:runtime-)?sessions(?:\/open)?$/.test(path)
      || /\/(?:runtime-)?sessions\/[^/]+\/(?:restart|revive|resume|start|input|message)$/.test(path)) writes.push(path);
    if (path.endsWith('/prompt')) writes.push(`${path} ${req.postDataJSON().text}`);
  });
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.addInitScript(id => {
    if (sessionStorage.getItem('identity-init')) return;
    sessionStorage.setItem('identity-init', '1');
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_nav_all_ws', '0');
    localStorage.setItem('otto_view_mode', 'tabs');
  }, wsId);
});

test.afterEach(async () => {
  if (runtimeId) await ctx.post(`${api}/runtime-sessions/${runtimeId}/close`).catch(() => {});
  await ctx?.dispose();
});

const row = (page: Page, id: string) => page.getByTestId(`agents-row-${id}`);
const pane = (page: Page, id: string) => page.locator(`[data-pane-key][data-session="${id}"]`);
const tile = (page: Page, id: string) => page.locator(`.tile-slot[data-tile-id="${id}"]`);

async function reconnect(page: Page) {
  const open = () => page.evaluate(() => {
    const all = (window as ObservedWindow).eventSockets;
    return all.at(-1)?.readyState === WebSocket.OPEN ? all.length : 0;
  });
  await expect.poll(open).toBeGreaterThan(0);
  const n = await page.evaluate(() => {
    const all = (window as ObservedWindow).eventSockets;
    all.at(-1)!.close(4000, 'fixture');
    return all.length;
  });
  await expect.poll(open, { timeout: 15_000 }).toBeGreaterThan(n);
}

async function shots(page: Page, name: string) {
  if (!process.env.OTTO_E2E_SHOTS) return;
  for (const scheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    await expect(page.locator('html')).toHaveAttribute('data-scheme', scheme);
    await page.screenshot({
      path: `${process.env.OTTO_E2E_SHOTS}/${name}-${scheme}.png`, animations: 'disabled',
      // Shell prompts contain the machine name and local user.
      mask: [page.locator('.term-host:visible')], maskColor: 'Gray',
    });
  }
}

test('the session tab strip measures overflow after an empty tiled layout and a resize', async ({ page }) => {
  const ids = [parent];
  for (let i = 1; i <= 5; i++) ids.push(await shell(`Release notes verification session ${i}`));
  await page.addInitScript(({ ws, ids }) => {
    localStorage.setItem('otto_tabs_' + ws, JSON.stringify(ids));
  }, { ws: wsId, ids });
  await page.setViewportSize({ width: 1200, height: 900 });
  await page.goto(`/#/agents/${parent}`);
  const strip = page.getByRole('tablist', { name: 'Session tabs' });
  const more = page.getByRole('button', { name: 'All open tabs (6)' });
  await expect(strip.locator('[data-tab-id]')).toHaveCount(ids.length, { timeout: 30_000 });
  await expect(more).toBeVisible();
  await page.getByTestId('agents-view-tiles').click();
  await expect(strip.locator('[data-tab-id]')).toHaveCount(0);
  await expect(more).toBeHidden();
  await page.getByTestId('agents-view-one').click();
  await expect(more).toBeVisible();
  await page.setViewportSize({ width: 2300, height: 900 });
  await expect(more).toBeHidden();
  await page.setViewportSize({ width: 1200, height: 900 });
  await more.click();
  const title = 'Release notes verification session 5';
  await page.getByRole('menuitemcheckbox', { name: title }).click();
  await expect(strip.locator(`[data-tab-id="${ids[5]}"]`)).toBeInViewport();
  await expect(pane(page, ids[5])).toBeVisible();
  expect(writes).toEqual([]);
});

test('worker identity survives chat, terminal, layouts and reconnect and moves once to History', async ({ page }) => {
  // Anchor restoration must not resize the observed conversation column
  // synchronously during a delivery. WKWebView can drop the next resize.
  await page.addInitScript(() => {
    window.addEventListener('error', e => {
      if (e.message?.startsWith('ResizeObserver loop')) document.documentElement.dataset.resizeLoop = 'yes';
    });
  });
  const chat = writeChat(45);
  const id = await shell('Build check', { nested_provider: 'claude', parent_session_id: parent, e2e_transcript_path: chat.path });
  await page.goto(`/#/agents/${parent}`);
  await expect(pane(page, parent)).toBeVisible({ timeout: 30_000 });
  await page.getByTestId('agents-search').fill('build');
  await expect(page.getByTestId('agents-match-count')).toHaveText('2 of 2 sessions');
  await page.getByTestId('agents-search').press('Escape');
  await row(page, id).click({ modifiers: ['ControlOrMeta'] });
  const worker = pane(page, id);
  await expect(worker).toBeVisible();
  await expect(row(page, id)).toHaveClass(/selected/);
  await expect(pane(page, parent).getByTestId('pane-view')).toHaveCount(0);
  const view = worker.getByTestId('pane-view');
  // In a split the view switch comes with the pointer (it is in ⋯ too).
  await worker.locator('.pane-head').hover();
  await view.getByText('Chat').click();
  const list = worker.locator('.conv-list');
  await expect.poll(() => list.locator('article.turn').count(), { timeout: 20_000 }).toBeGreaterThan(15);
  const composer = worker.getByRole('textbox', { name: /^Message/ });
  await composer.fill('Unsent worker note');
  await list.evaluate(el => {
    el.dispatchEvent(new WheelEvent('wheel', { deltaY: -1600, bubbles: true }));
    el.scrollTop -= 1600;
    el.dispatchEvent(new Event('scroll'));
  });
  const anchor = await list.evaluate(el => {
    const y = el.getBoundingClientRect().top;
    return [...el.querySelectorAll('article.turn')].find(n => n.getBoundingClientRect().top >= y)?.getAttribute('data-turn-id');
  });
  expect(anchor).toBeTruthy();
  await worker.locator('.pane-head').hover();
  await view.getByText('Terminal').click();
  await expect(worker.locator('.term-host')).toBeVisible();
  await view.getByText('Chat').click();
  await expect(composer).toHaveValue('Unsent worker note');
  await expect(worker.locator(`[data-turn-id="${anchor}"]`)).toBeInViewport();
  await page.getByTestId('agents-view-tiles').click();
  await expect(tile(page, id)).toBeVisible();
  await expect(tile(page, parent)).toBeVisible();
  await expect(tile(page, id).getByRole('textbox', { name: /^Message/ })).toHaveValue('Unsent worker note');
  await expect(tile(page, id).locator(`[data-turn-id="${anchor}"]`)).toBeInViewport();
  await expect(page.locator('.tile-slot')).toHaveCount(2);
  await shots(page, 'tiled');
  await page.getByTestId('agents-view-one').click();
  await expect(worker).toBeVisible();
  await expect(pane(page, parent)).toBeVisible();
  await composer.focus();
  await reconnect(page);
  await expect(composer).toBeFocused();
  await expect(composer).toHaveValue('Unsent worker note');
  await expect(worker.locator(`[data-turn-id="${anchor}"]`)).toBeInViewport();
  await expect(row(page, id)).toHaveClass(/selected/);
  await shots(page, 'worker');
  const session = async () => (await ctx.get(`${api}/sessions/${id}`)).json();
  const before = await session();
  await worker.getByRole('button', { name: /^More…/ }).click();
  await page.getByRole('menuitem', { name: 'Open in Threads' }).click();
  await expect(page).toHaveURL(new RegExp(`#/threads/${id}$`));
  await expect(page.locator('.conv-list:visible')).toBeVisible();
  await expect(page.getByRole('textbox', { name: /^Message/ })).toHaveValue('Unsent worker note');
  await expect(page.locator(`.conv-list:visible [data-turn-id="${anchor}"]`)).toBeInViewport();
  await page.getByTestId('threads-thread-menu').click();
  await page.getByRole('menuitem', { name: 'Open in Terminal', exact: true }).click();
  await expect(page).toHaveURL(new RegExp(`#/agents/${id}$`));
  await expect(pane(page, parent)).toBeVisible();
  await expect(worker).toBeVisible();
  await expect(composer).toHaveValue('Unsent worker note');
  await expect(worker.locator(`[data-turn-id="${anchor}"]`)).toBeInViewport();
  expect(await session()).toMatchObject({ id, provider_session_id: before.provider_session_id, live: true, meta: { surface: 'agents', parent_session_id: parent } });
  // A second pane can show the same live worker. Counts and tabs stay unique.
  await page.keyboard.press('Meta+d');
  await expect(worker).toHaveCount(2);
  await expect(row(page, id)).toHaveCount(1);
  await expect(page.locator(`[data-tab-id="${id}"]`)).toHaveCount(1);
  await page.getByTestId('agents-search').fill('build');
  await expect(page.getByTestId('agents-match-count')).toHaveText('2 of 2 sessions');
  await page.getByTestId('agents-search').press('Escape');
  expect(writes).toEqual([]);
  const archived = await ctx.post(`${api}/sessions/${id}/archive`);
  expect(archived.ok(), await archived.text()).toBeTruthy();
  await expect(page.getByTestId('agents-list').getByTestId(`agents-row-${id}`)).toHaveCount(0);
  await page.getByTestId('archived-toggle').click();
  await expect(page.getByTestId('agents-history-list').getByTestId(`agents-row-${id}`)).toBeVisible();
  await expect(row(page, parent)).toBeVisible();
  await expect(page.locator('html')).not.toHaveAttribute('data-resize-loop', 'yes');
});

test('structured identity keeps one approval, queue and draft across Agents, Home, Threads and reconnect', async ({ page }) => {
  const r = await ctx.post(`${api}/workspaces/${wsId}/runtime-sessions`, {
    data: { provider: 'codex', cwd, title: 'Review change' },
  });
  expect(r.ok(), await r.text()).toBeTruthy();
  runtimeId = (await r.json()).id;
  const id = runtimeId;
  await page.goto(`/#/agents/${parent}`);
  await expect(pane(page, parent)).toBeVisible({ timeout: 30_000 });
  await row(page, id).click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Open beside' }).click();
  const embedded = page.getByTestId(`thread-pane-${id}`).filter({ visible: true });
  await expect(embedded).toBeVisible();
  await expect(embedded.getByTestId('pane-view')).toHaveCount(0);
  const thread = page.locator(`[data-testid="runtime-thread-${id}"]:visible`);
  const composer = thread.getByTestId('runtime-composer');
  const history = Array.from({ length: 10 }, (_, i) => `Review item ${i}`);
  for (const item of history) {
    await composer.fill(item);
    await composer.press('Enter');
    await expect(thread.getByText('echo: ' + item)).toBeVisible();
    await expect(thread.getByTestId('runtime-send')).toBeVisible();
  }
  await composer.fill('ask');
  await composer.press('Enter');
  const dock = thread.getByTestId('runtime-attention');
  await expect(dock).toHaveAttribute('data-kind', 'approval');
  const top = thread.getByText('echo: ' + history[0]);
  await expect(top).not.toBeInViewport();
  await thread.locator('.rt-scroll').evaluate(el => {
    el.dispatchEvent(new WheelEvent('wheel', { deltaY: -2000, bubbles: true }));
    el.scrollTop = 0;
    el.dispatchEvent(new Event('scroll'));
  });
  await expect(top).toBeInViewport();
  await page.evaluate(() => location.hash = '#/home');
  const attention = page.getByTestId(`home-row-thread:${id}`);
  await expect(attention).toBeVisible();
  await attention.click();
  await expect(page).toHaveURL(new RegExp(`#/threads/${id}`));
  await expect(top).toBeInViewport();
  await shots(page, 'thread');
  await dock.getByTestId('runtime-dock-accept').click();
  await expect(thread.getByTestId('runtime-send')).toBeVisible();
  await composer.fill('hang');
  await composer.press('Enter');
  await expect(thread.getByTestId('runtime-stop')).toBeVisible();
  await composer.fill('after the stop');
  await thread.getByRole('button', { name: 'Queue after turn' }).click();
  const queued = thread.getByTestId('runtime-queued');
  await expect(queued).toContainText('after the stop');
  await composer.fill('Unsent review');
  await page.evaluate(target => location.hash = '#/agents/' + target, id);
  await expect(embedded).toBeVisible();
  await expect(pane(page, parent)).toBeVisible();
  await expect(composer).toHaveValue('Unsent review');
  await expect(queued).toContainText('after the stop');
  await page.getByTestId('agents-view-tiles').click();
  await expect(page.locator('.tile-slot')).toHaveCount(2);
  await expect(tile(page, id)).toBeVisible();
  await expect(composer).toHaveValue('Unsent review');
  await page.getByTestId('agents-view-one').click();
  await expect(embedded).toBeVisible();
  await composer.focus();
  await reconnect(page);
  await expect(composer).toBeFocused();
  await expect(queued).toContainText('after the stop');
  await expect(composer).toHaveValue('Unsent review');
  await shots(page, 'queued');
  await expect.poll(async () => (await (await ctx.get(`${api}/runtime-sessions/${id}/draft`)).json()).draft?.text).toBe('Unsent review');
  await page.reload();
  await expect(embedded).toBeVisible({ timeout: 30_000 });
  await expect(pane(page, parent)).toBeVisible();
  await expect(composer).toHaveValue('Unsent review');
  await expect(queued).toContainText('after the stop');
  await composer.clear();
  await thread.getByTestId('runtime-stop').click();
  await expect(thread.getByText('echo: after the stop')).toBeVisible({ timeout: 20_000 });
  await expect(queued).toHaveCount(0);
  expect(writes).toEqual([...history, 'ask', 'hang', 'after the stop'].map(t => `/api/v1/runtime-sessions/${id}/prompt ${t}`));
});
