import { test, expect, type Page } from '@playwright/test';
import { mkdirSync } from 'node:fs';
import { join } from 'node:path';
import { expectFullyInViewport } from './helpers';

// ─────────────────────────────────────────────────────────────────────────────
// Starting a thread and the Threads page frame (desktop-browser, MOCK mode —
// ui/src/lib/api/mock-runtime.ts; workspace wsp_otto, root and registered repo
// /Users/dev/otto):
//   1. the stage names the workspace's repo (not the home folder) and shows the
//      access chip BEFORE the first send; the created thread gets the folder
//      and access that were shown; another live thread in the same checkout
//      says so with "Use a new worktree";
//   2. the toolbar ⋯ on a thread: at most 9 entries, ONE terminal entry,
//      layout in View;
//   3. closing a parent with open children offers "End only this" /
//      "End all 3", and End all closes the children too;
//   4. at 1280 both panels open keep the conversation ~640 px wide.
// Screenshots (when OTTO_E2E_SHOTS is set) go to fix-T-STAGE/.
// ─────────────────────────────────────────────────────────────────────────────

type Hooks = {
  getStatus: (sid: string) => string | null;
  seed: (row: Record<string, unknown>) => string;
  say: (sid: string, texts: string[]) => void;
  creates: Record<string, unknown>[];
};

test.beforeEach(async ({ page }, ti) => {
  test.skip(ti.project.name !== 'desktop-browser', 'desktop-browser only');
  await page.addInitScript(() => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_workspace', 'wsp_otto');
    localStorage.removeItem('otto_threads_v1');
    localStorage.removeItem('otto_threads_chrome_v1');
  });
  await page.setViewportSize({ width: 1280, height: 800 });
});

async function shot(page: Page, name: string): Promise<void> {
  const dir = process.env.OTTO_E2E_SHOTS;
  if (!dir) return;
  mkdirSync(join(dir, 'fix-T-STAGE'), { recursive: true });
  for (const scheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    await page.screenshot({ path: join(dir, 'fix-T-STAGE', `${name}-${scheme}.png`), animations: 'disabled' });
  }
  await page.emulateMedia({ colorScheme: 'light' });
}

async function boot(page: Page, rows: Record<string, unknown>[] = []): Promise<void> {
  await page.goto('/');
  await page.waitForFunction(() => typeof (window as unknown as { __mockRuntime?: Hooks }).__mockRuntime?.seed === 'function');
  await page.evaluate((list) => {
    const m = (window as unknown as { __mockRuntime: Hooks }).__mockRuntime;
    for (const r of list) m.seed(r);
  }, rows);
}

/** Check the mock provider as well as the visible inbox, including in production builds. */
const statusOf = (page: Page, id: string): Promise<string | null> =>
  page.evaluate((sid) => (window as unknown as { __mockRuntime: Hooks }).__mockRuntime.getStatus(sid), id);

test('the stage names the repo and shows the access before the first send; the start matches', async ({ page }) => {
  await boot(page, [{ id: 'rt_busy', title: 'Refactor retries', provider: 'codex', status: 'working', cwd: '/Users/dev/otto/src', last_active_at: '2026-11-12T10:09:00Z' }]);
  await page.evaluate(() => { location.hash = '#/threads/new'; });
  const stage = page.getByTestId('new-thread-stage');
  await expect(stage).toBeVisible({ timeout: 15_000 });

  // The workspace's repo, by name, never "Home" / "What should we work on?".
  const project = stage.getByTestId('new-thread-project');
  await expect(project).toHaveText('otto');
  await expect(project).toHaveAttribute('title', /\/Users\/dev\/otto/);
  await expect(page.getByTestId('threads-breadcrumb')).not.toContainText('Home');

  // The access the first turn runs with, before sending: the saved default
  // (Settings › Providers skips permission prompts by default = Full access).
  await stage.getByTestId('picker-agent').click();
  await page.getByTestId('model-picker').getByTestId('model-picker-provider-claude').click();
  await page.keyboard.press('Escape');
  const chip = stage.getByTestId('runtime-access');
  await expect(chip).toContainText('Full access');
  // A repo: no caution.
  await expect(stage.getByTestId('new-thread-access-caution')).toHaveCount(0);

  // Another live thread works in this checkout: one muted line with a way out.
  const busy = stage.getByTestId('new-thread-same-checkout');
  await expect(busy).toContainText('Another thread is working in this checkout');
  await expect(busy.getByRole('button', { name: 'Use a new worktree' })).toBeVisible();
  // One attach control.
  await expect(stage.getByTestId('new-thread-attach')).toHaveCount(1);
  await expect(stage.getByTestId('new-thread-attach-image')).toHaveCount(0);
  await shot(page, 'stage-1280');

  // Pick Asks before acting and send: the thread starts where and how it said.
  await chip.click();
  await page.locator('.ctx-menu').getByRole('menuitemcheckbox', { name: 'Asks before acting' }).click();
  await expect(chip).toContainText('Asks before acting');
  await stage.getByTestId('new-thread-input').fill('Check the cache settings');
  await stage.getByTestId('new-thread-send-btn').click();
  await expect.poll(() => page.evaluate(() => (window as unknown as { __mockRuntime: Hooks }).__mockRuntime.creates.length)).toBe(1);
  const body = await page.evaluate(() => (window as unknown as { __mockRuntime: Hooks }).__mockRuntime.creates[0]);
  expect(body).toMatchObject({ provider: 'claude', cwd: '/Users/dev/otto', access_mode: 'approval-required' });
});

/** wsp_otto with a second repository, whose list arrives when `release` runs. */
async function twoRepos(page: Page): Promise<() => Promise<void>> {
  await page.addInitScript(() => {
    let fetcher = window.fetch, open = (): void => {};
    const released = new Promise<void>((r) => { open = r; });
    const list = '/workspaces/wsp_otto/repos';
    Object.assign(window, { __releaseRepos: () => open() });
    // The mock puts its own fetch here: add the repository, then hold the list.
    Object.defineProperty(window, 'fetch', {
      configurable: true,
      get: () => fetcher,
      set: (mock: typeof fetch) => {
        const added = mock(`/api/v1${list}`, { method: 'POST', body: JSON.stringify({ path: '/Users/dev/otto/orders-api' }) });
        fetcher = async (input, init) => {
          if (String(input instanceof Request ? input.url : input).endsWith(list)) await Promise.all([added, released]);
          return mock(input, init);
        };
      },
    });
  });
  return () => page.evaluate(() => (window as unknown as { __releaseRepos: () => void }).__releaseRepos());
}
const ORDERS = { id: 'rt_orders', workspace_id: 'wsp_otto', title: 'Round amounts', provider: 'claude', cwd: '/Users/dev/otto/orders-api' };
/** An agent prints in its thread, the newest one from now on. */
const works = (page: Page, row: { id: string } & Record<string, unknown>): Promise<void> =>
  page.evaluate((r) => {
    const m = (window as unknown as { __mockRuntime: Hooks }).__mockRuntime;
    m.seed(r);
    m.say(r.id, ['Done.']);
  }, row);

test('the folder of a new thread follows the last thread only until the page has loaded', async ({ page }) => {
  const release = await twoRepos(page);
  await boot(page, [ORDERS]);
  await page.evaluate(() => { location.hash = '#/threads/new'; });
  const folder = page.getByTestId('new-thread-stage').getByTestId('new-thread-project');
  await expect(folder).toHaveText('otto', { timeout: 15_000 });
  await release();
  await expect(folder).toHaveText('orders-api');
  // From here on an agent that prints elsewhere moves nothing.
  await works(page, { ...ORDERS, id: 'rt_root', title: 'Refactor retries', cwd: '/Users/dev/otto', last_active_at: '2099-01-01T00:00:00Z' });
  await page.waitForTimeout(500); // ui-guards: allow (proves that nothing moves)
  await expect(folder).toHaveText('orders-api');
});

test('typed text and its folder stay while threads arrive and other agents print', async ({ page }) => {
  const release = await twoRepos(page);
  await boot(page, [ORDERS]);
  await page.evaluate(() => { location.hash = '#/threads/new'; });
  const stage = page.getByTestId('new-thread-stage');
  const input = stage.getByTestId('new-thread-input');
  const folder = stage.getByTestId('new-thread-project');
  await expect(folder).toHaveText('otto', { timeout: 15_000 });
  await input.fill('Rank exact matches first');
  await release();
  await page.waitForTimeout(500); // ui-guards: allow (proves that nothing moves)
  await works(page, ORDERS);
  await page.waitForTimeout(500); // ui-guards: allow (proves that nothing moves)
  await expect(folder).toHaveText('otto');
  await expect(input).toHaveValue('Rank exact matches first');

  // A folder the person picks has its own text; the first one is kept.
  const pick = async (name: RegExp): Promise<void> => {
    await folder.click();
    await page.locator('.ctx-menu').getByRole('menuitemcheckbox', { name }).click();
  };
  await pick(/^orders-api/);
  await expect(folder).toHaveText('orders-api');
  await expect(input).toHaveValue('');
  await pick(/^otto/);
  await expect(input).toHaveValue('Rank exact matches first');
  await stage.getByTestId('new-thread-send-btn').click();
  await expect.poll(() => page.evaluate(() => (window as unknown as { __mockRuntime: Hooks }).__mockRuntime.creates.length)).toBe(1);
  const body = await page.evaluate(() => (window as unknown as { __mockRuntime: Hooks }).__mockRuntime.creates[0]);
  expect(body).toMatchObject({ cwd: '/Users/dev/otto' });
});

test('the toolbar ⋯ holds at most 9 entries and one terminal entry', async ({ page }) => {
  await boot(page, [{ id: 'rt_menu', title: 'Fix invoice rounding', provider: 'claude', last_active_at: '2026-11-12T10:09:00Z' }]);
  await page.evaluate(() => { location.hash = '#/threads/rt_menu'; });
  await expect(page.getByTestId('runtime-thread-rt_menu')).toBeVisible({ timeout: 15_000 });
  await page.getByTestId('threads-thread-menu').click();
  const menu = page.locator('.ctx-menu').first();
  await expectFullyInViewport(page, menu, 'toolbar ⋯');
  const names = await menu.locator('[role^="menuitem"]').allInnerTexts();
  expect(names.length, names.join(' | ')).toBeLessThanOrEqual(9);
  expect(names.filter((n) => /terminal/i.test(n))).toHaveLength(1);
  for (const gone of [/^Pin thread/, /^Open beside/, /^Move to History/, /^Single thread/, /^Split/, /^Grid/]) {
    expect(names.some((n) => gone.test(n)), String(gone)).toBe(false);
  }
  // The exits say what they do, in words a touch screen shows too.
  await expect(menu.getByRole('menuitem', { name: /End thread…/ })).toContainText('to History');
  await expect(menu.getByRole('menuitem', { name: /Delete thread…/ })).toContainText('for good');
  await menu.getByRole('menuitem', { name: 'Open…', exact: true }).click();
  const places = page.locator('.ctx-submenu');
  for (const name of ['Open in IDE', 'Start another in same folder', 'Continue on phone…']) {
    await expect(places.getByRole('menuitem', { name, exact: true })).toBeVisible();
  }
  await menu.getByRole('menuitem', { name: 'View', exact: true }).click();
  await expect(page.locator('.ctx-submenu').getByRole('menuitemcheckbox', { name: 'Split' })).toBeVisible();
  await expect(page.locator('.ctx-submenu').getByRole('menuitem', { name: 'Customize view' })).toBeVisible();
  await shot(page, 'more-menu-1280');
});

test('closing a parent with open children offers to close them too', async ({ page }) => {
  const kid = (id: string, title: string) => ({ id, title, provider: 'codex', status: 'working', parent_id: 'rt_parent', last_active_at: '2026-11-12T10:08:00Z', meta: { child_of: { id: 'rt_parent', by: 'agent' } } });
  await boot(page, [
    { id: 'rt_parent', title: 'Fix the build', provider: 'claude', last_active_at: '2026-11-12T10:09:00Z' },
    kid('rt_kid1', 'slow 40'),
    kid('rt_kid2', 'check linker'),
  ]);
  await page.evaluate(() => { location.hash = '#/threads/rt_parent'; });
  await expect(page.getByTestId('runtime-thread-rt_parent')).toBeVisible({ timeout: 15_000 });
  await page.getByTestId('threads-thread-menu').click();
  await page.locator('.ctx-menu').first().getByRole('menuitem', { name: /End thread…/ }).click();
  const dlg = page.getByRole('dialog');
  await expect(dlg).toContainText('2 threads opened from it keep running.');
  await expect(dlg.getByRole('button', { name: 'End only this' })).toBeVisible();
  await expect(dlg.getByRole('button', { name: 'End all 3' })).toBeVisible();
  await shot(page, 'close-with-children');
  await dlg.getByRole('button', { name: 'End all 3' }).click();
  for (const id of ['rt_parent', 'rt_kid1', 'rt_kid2']) {
    await expect.poll(() => statusOf(page, id)).toBe('closed');
    await expect(page.getByTestId(`thread-row-${id}`)).toBeHidden();
  }
});

test('at 1280 both panels open leave the conversation about 600 px', async ({ page }) => {
  await boot(page, [{ id: 'rt_wide', title: 'Long model thread', provider: 'claude', last_active_at: '2026-11-12T10:09:00Z' }]);
  await page.evaluate(() => { location.hash = '#/threads/rt_wide'; });
  await expect(page.getByTestId('runtime-thread-rt_wide')).toBeVisible({ timeout: 15_000 });
  const toggle = page.getByTestId('open-side-panel');
  if ((await toggle.getAttribute('aria-expanded')) !== 'true') await toggle.click();
  await expect(page.getByTestId('threads-inspector')).toBeVisible();
  await expect(page.getByTestId('threads-sidebar')).toBeVisible();
  const center = await page.locator('.th-center-col').boundingBox();
  expect(center?.width ?? 0).toBeGreaterThanOrEqual(590);
  // The details toggle names what it holds (the panel glyph is the Side panel's).
  await expect(page.getByTestId('open-side-panel')).toHaveAttribute('aria-label', 'Side panel');
  await expect(page.getByTestId('threads-tab-changes')).toContainText('Changes');
  await shot(page, 'both-panels-1280');
});

test('keyboard start sends the selected login, model, effort and mixed-direction draft', async ({ page }) => {
  await boot(page);
  await page.evaluate(() => {
    const mock = window.fetch.bind(window);
    window.fetch = (input, init) => {
      const path = new URL(input instanceof Request ? input.url : String(input), location.href).pathname;
      if (path.endsWith('/auth/provider-accounts')) return Promise.resolve(Response.json([
        { id: 'work', provider: 'codex', label: 'Work' }, { id: 'home', provider: 'codex', label: 'Personal' },
      ]));
      if (path.endsWith('/work/models')) return Promise.resolve(Response.json([
        { id: 'astra', label: 'Astra', supported_efforts: ['high', 'persistent'] },
      ]));
      return mock(input, init);
    };
    location.hash = '#/threads/new';
  });
  const input = page.getByTestId('new-thread-input');
  const agent = page.getByTestId('picker-agent');
  const menu = page.getByTestId('model-picker');
  await agent.press('Enter');
  await menu.getByTestId('model-picker-provider-codex').press('Enter');
  await page.keyboard.press('Escape');
  await expect(agent).toBeFocused();
  const login = page.getByTestId('picker-account');
  await login.press('Enter');
  await page.getByRole('menuitemcheckbox', { name: 'Work', exact: true }).press('Enter');
  await expect(login).toHaveAccessibleName(/Work/);
  await agent.press('Enter');
  await menu.getByRole('option', { name: /^Astra/ }).press('Enter');
  const effort = menu.getByRole('button', { name: 'Persistent', exact: true });
  await effort.press('Enter');
  await expect(effort).toHaveAttribute('aria-pressed', 'true');
  await page.keyboard.press('Escape');
  await expect(agent).toBeFocused();
  const text = 'בדיקה 🔎 مراجعة index.ts';
  await input.focus();
  await page.keyboard.insertText(text);
  await page.keyboard.press('Enter');
  await expect.poll(() => page.evaluate(() => (window as unknown as { __mockRuntime: Hooks }).__mockRuntime.creates)).toMatchObject([
    { provider: 'codex', account_id: 'work', model: 'astra', effort: 'persistent', cwd: '/Users/dev/otto' },
  ]);
  await expect.poll(() => page.evaluate(() => (window as unknown as { __mockRuntime: { prompts: unknown[] } }).__mockRuntime.prompts))
    .toMatchObject([{ text, effort: 'persistent' }]);
});
