import { test, expect, type APIRequestContext } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { expectFullyInViewport, selectSessions } from './helpers';

// ─────────────────────────────────────────────────────────────────────────────
// End ends the session; a tab × only closes its view (desktop-browser only).
//
// Regression: the tab × used to offer "Close tab (keeps running)" and, worse,
// skipped the dialog entirely when the client's cached `live` flag was stale —
// so a session silently stayed alive behind a closed tab. Now every close
// gesture (tab ×, sidebar ×) asks Archive / Delete (Cancel keeps the tab).
// A remembered Archive or Delete applies without asking for ONE tab (the
// user opted out of the question — confirming anyway made "Always delete" a
// lie); a remembered Delete archives first and deletes when its Undo toast
// runs out (S13-01: a stray ⌘W is never instantly irreversible), and a bulk close that ends more than one session always confirms
// once, naming the count. Both remembered choices also apply to working
// agents (archive is resumable; delete keeps its Undo window).
// ─────────────────────────────────────────────────────────────────────────────

let ctx: APIRequestContext;
let base = '';
let wsId = '';
const TITLES = ['Kaka', 'Nesta', 'Maldini', 'Gattuso'];
const idByTitle: Record<string, string> = {};

async function seedSessions(): Promise<void> {
  wsId = await seedWorkspace(ctx, base);
  for (const title of TITLES) {
    const r = await ctx.post(`${base}/api/v1/workspaces/${wsId}/sessions`, {
      data: { kind: 'agent', provider: 'shell', title, cwd: '/tmp', meta: { origin: 'e2e' } },
    });
    if (!r.ok()) throw new Error(`seed ${title} → ${r.status()} ${await r.text()}`);
    idByTitle[title] = (await r.json()).id as string;
  }
  // openTab's companion: the tab strip shows from the second tab on.
  const c = await ctx.post(`${base}/api/v1/workspaces/${wsId}/sessions`, {
    data: { kind: 'agent', provider: 'shell', title: 'Ancelotti', cwd: '/tmp', meta: { origin: 'e2e' } },
  });
  idByTitle.Ancelotti = (await c.json()).id as string;
}

async function isArchived(id: string): Promise<boolean> {
  const r = await ctx.get(`${base}/api/v1/sessions/${id}`);
  if (!r.ok()) return false;
  return ((await r.json()) as { archived?: boolean }).archived === true;
}

async function exists(id: string): Promise<boolean> {
  return (await ctx.get(`${base}/api/v1/sessions/${id}`)).ok();
}

test.beforeEach(async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser project only');
  const c = await apiCtx();
  ctx = c.ctx;
  base = c.base;
  await seedSessions();
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id as string);
    localStorage.setItem('otto_nav_all_ws', '0'); // Keep identically named sessions from earlier fixtures out.
    localStorage.removeItem('otto_close_tab_pref');
    localStorage.setItem('otto_agents_fold_nav', '1'); // the real Agents width: navigator on its rail
  }, wsId);
  await page.goto('/#/agents');
  await expect(page.getByText('Kaka').first()).toBeVisible({ timeout: 20_000 });
});

test.afterEach(async () => {
  await ctx?.dispose();
});

/** Open a session from the inbox and return its tab-bar tab. The strip shows
 *  from two tabs on, so a lone tab gets a companion (Ancelotti) beside it. */
async function openTab(page: import('@playwright/test').Page, title: string) {
  // By id: earlier tests in this worker leave rows with the same titles.
  const open = (t: string) => page.locator(`[data-testid="agents-row-${idByTitle[t]}"] .tr-main`).click();
  await open(title);
  await expect(page.locator(`[data-pane-key][data-session="${idByTitle[title]}"]`).first()).toBeVisible({ timeout: 10_000 });
  if ((await page.locator('.tab').count()) === 0) {
    await open('Ancelotti');
    await open(title);
  }
  const tab = page.locator('.tab', { hasText: title });
  await expect(tab).toBeVisible({ timeout: 10_000 });
  return tab;
}

/** × only closes a view: End is in the tab's menu, the pane header and the row's menu. */
async function endFromTab(page: import('@playwright/test').Page, tab: import('@playwright/test').Locator) {
  await tab.click({ button: 'right' });
  await page.locator('.ctx-menu').getByRole('menuitem', { name: /^End session…/ }).click();
}

test('tab × only closes the view: nothing is asked and the session stays in the list', async ({ page }) => {
  const tab = await openTab(page, 'Kaka');
  await tab.locator('.tab-close').click();
  await expect(tab).toBeHidden({ timeout: 10_000 });
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await expect(page.getByTestId(`agents-row-${idByTitle.Kaka}`)).toBeVisible();
  expect(await exists(idByTitle.Kaka)).toBe(true);
  expect(await isArchived(idByTitle.Kaka)).toBe(false);
});

test('tab menu › End: Cancel keeps the session; Archive ends it and closes the tab', async ({ page }) => {
  const tab = await openTab(page, 'Kaka');
  await endFromTab(page, tab);
  const dialog = page.locator('.cf-msg');
  await expect(dialog).toContainText('stops “Kaka”');
  await page.getByRole('button', { name: 'Cancel' }).click();
  await expect(dialog).toBeHidden();
  await expect(tab).toBeVisible();
  expect(await isArchived(idByTitle.Kaka)).toBe(false);

  await endFromTab(page, tab);
  await page.getByRole('button', { name: 'Archive session' }).click();
  await expect(tab).toBeHidden({ timeout: 10_000 });
  await expect.poll(() => isArchived(idByTitle.Kaka), { timeout: 15_000 }).toBe(true);
  // Untouched neighbours.
  expect(await isArchived(idByTitle.Nesta)).toBe(false);
});

test('tab menu › End: Delete removes the session', async ({ page }) => {
  const tab = await openTab(page, 'Nesta');
  await endFromTab(page, tab);
  await page.getByRole('button', { name: 'Delete session' }).click();
  await expect(tab).toBeHidden({ timeout: 10_000 });
  await expect.poll(() => exists(idByTitle.Nesta), { timeout: 15_000 }).toBe(false);
});

test('remembered choice applies to later ends without a dialog (tab and list row menus)', async ({ page }) => {
  const tab = await openTab(page, 'Maldini');
  await endFromTab(page, tab);
  await page.locator('.cf-remember input[type=checkbox]').check();
  await page.getByRole('button', { name: 'Archive session' }).click();
  await expect(tab).toBeHidden({ timeout: 10_000 });
  await expect.poll(() => isArchived(idByTitle.Maldini), { timeout: 15_000 }).toBe(true);
  expect(await page.evaluate(() => localStorage.getItem('otto_close_tab_pref'))).toBe('archive');

  // The list row's End on another session: no dialog, archived straight away.
  const row = page.locator(`.ai-row[data-workspace="${wsId}"] .tr-main`, { hasText: 'Gattuso' }).first();
  await row.click({ button: 'right' });
  await page.locator('.ctx-menu').getByRole('menuitem', { name: /^End session…/ }).click();
  await expect(page.locator('.cf-msg')).toHaveCount(0);
  await expect.poll(() => isArchived(idByTitle.Gattuso), { timeout: 15_000 }).toBe(true);
});

test('archived list: multi-select deletes the checked sessions in one confirm', async ({ page }) => {
  // Archive two sessions via the API so the Archived list has ≥2 rows.
  for (const t of ['Kaka', 'Nesta']) {
    const r = await ctx.post(`${base}/api/v1/sessions/${idByTitle[t]}/archive`);
    if (!r.ok()) throw new Error(`archive ${t} → ${r.status()}`);
  }
  await page.reload();
  await expect(page.getByText('Maldini').first()).toBeVisible({ timeout: 20_000 });
  await page.getByTestId('archived-toggle').click();
  await selectSessions(page);
  await page.getByLabel('Select Kaka').check();
  await page.getByLabel('Select Nesta').check();
  // The count sits beside select-all; Delete carries no "(N)".
  await expect(page.getByTestId('agents-select-tools').locator('.sel-count')).toHaveText('2 sessions selected');
  // Delete is under the selection bar's ⋯ (Archive is its one button).
  await page.getByTestId('agents-select-more').click();
  const del = page.getByRole('menuitem', { name: 'Delete…' });
  await expect(del).toBeEnabled();
  await del.click();
  // The shared bulk-close confirm (shell/closeConfirm.ts, ux-design-3-03)
  // names the count and lists the checked sessions.
  const msg = page.locator('.cf-msg');
  await expect(msg).toContainText('Delete 2 sessions and their transcripts permanently? Usage may keep titles and times.');
  await expect(msg).toContainText('• Kaka');
  await expect(msg).toContainText('• Nesta');
  await expect(msg).not.toContainText('Maldini');
  await page.getByRole('dialog').getByRole('button', { name: 'Delete', exact: true }).click();
  await expect.poll(() => exists(idByTitle.Kaka), { timeout: 15_000 }).toBe(false);
  await expect.poll(() => exists(idByTitle.Nesta), { timeout: 15_000 }).toBe(false);
  expect(await exists(idByTitle.Maldini)).toBe(true);
});

test('"Always delete" pref: split-pane header End deletes without asking again', async ({ page }) => {
  // Remember "Delete" through the tab's End dialog (the beforeEach init script
  // clears the pref on every load, so it must be set in-page).
  const tab = await openTab(page, 'Kaka');
  await endFromTab(page, tab);
  await page.locator('.cf-remember input[type=checkbox]').check();
  await page.getByRole('button', { name: 'Delete session' }).click();
  await expect(tab).toBeHidden({ timeout: 10_000 });
  await expect.poll(() => exists(idByTitle.Kaka), { timeout: 15_000 }).toBe(false);

  await openTab(page, 'Maldini');
  await openTab(page, 'Gattuso');
  // ⌘D splits the focused session into a second pane → each header has End.
  await page.keyboard.press('Meta+d');
  const hdrClose = page.getByRole('button', { name: 'End session (⌘W) — deletes the session and transcript' }).first();
  await expect(hdrClose).toBeVisible({ timeout: 10_000 });
  await hdrClose.click();
  // The remembered Delete applies directly — no second dialog.
  await expect(page.getByRole('dialog')).toHaveCount(0);
  // Exactly one of the two panes' sessions is gone; the other survives.
  await expect
    .poll(async () => (await exists(idByTitle.Gattuso)) !== (await exists(idByTitle.Maldini)), { timeout: 15_000 })
    .toBe(true);
});

test('"Always archive" pref: End other sessions still confirms once, naming the count', async ({ page }) => {
  for (const t of ['Kaka', 'Nesta', 'Maldini']) await openTab(page, t);
  // Remember "Archive" in-page (the init script clears it on every load).
  const first = page.locator('.tab', { hasText: 'Kaka' });
  await endFromTab(page, first);
  await page.locator('.cf-remember input[type=checkbox]').check();
  await page.getByRole('button', { name: 'Archive session' }).click();
  await expect(first).toBeHidden({ timeout: 10_000 });

  await openTab(page, 'Gattuso');
  const tab = page.locator('.tab', { hasText: 'Maldini' });
  await tab.click({ button: 'right' });
  await page.locator('.ctx-item', { hasText: 'End other sessions…' }).click();
  // Nesta, Gattuso and openTab's companion (Ancelotti, opened beside Kaka).
  await expect(page.locator('.cf-msg')).toContainText('archives 3 sessions');
  await page.getByRole('dialog').getByRole('button', { name: 'Archive 3 sessions' }).click();
  await expect.poll(() => isArchived(idByTitle.Nesta), { timeout: 15_000 }).toBe(true);
  await expect.poll(() => isArchived(idByTitle.Gattuso), { timeout: 15_000 }).toBe(true);
  expect(await isArchived(idByTitle.Maldini)).toBe(false);
});

test('agents list: select mode archives / deletes the checked sessions in bulk', async ({ page }) => {
  await selectSessions(page);
  await page.getByLabel('Select Kaka').check();
  await page.getByLabel('Select Nesta').check();
  await page.getByTestId('agents-archive-selected').click();
  await expect.poll(() => isArchived(idByTitle.Kaka), { timeout: 15_000 }).toBe(true);
  await expect.poll(() => isArchived(idByTitle.Nesta), { timeout: 15_000 }).toBe(true);
  expect(await isArchived(idByTitle.Maldini)).toBe(false);
  // Select mode exits after the batch.
  await expect(page.getByTestId('agents-select-tools')).toHaveCount(0);

  await selectSessions(page);
  await page.getByLabel('Select Maldini').check();
  await page.getByTestId('agents-select-more').click();
  await page.getByRole('menuitem', { name: 'Delete…' }).click();
  await expect(page.locator('.cf-msg')).toContainText('Delete 1 session');
  await page.getByRole('dialog').getByRole('button', { name: 'Delete', exact: true }).click();
  await expect.poll(() => exists(idByTitle.Maldini), { timeout: 15_000 }).toBe(false);
  expect(await exists(idByTitle.Gattuso)).toBe(true);
});

test('archived list: bulk toolbar stays inside the sidebar with many long titles', async ({ page }) => {
  // Enough long-titled archived rows to overflow the sidebar width + height.
  const ids: string[] = [];
  for (let i = 0; i < 30; i++) {
    const r = await ctx.post(`${base}/api/v1/workspaces/${wsId}/sessions`, {
      data: { kind: 'agent', provider: 'shell', title: `Insights: daily report number ${i} with a long title`, cwd: '/tmp', meta: { origin: 'e2e' } },
    });
    ids.push((await r.json()).id as string);
  }
  for (const id of ids) await ctx.post(`${base}/api/v1/sessions/${id}/archive`);
  await page.reload();
  await expect(page.getByText('Kaka').first()).toBeVisible({ timeout: 20_000 });
  await page.getByTestId('archived-toggle').click();
  await selectSessions(page);
  // Select the 30 archived rows (the live rows stay unchecked).
  for (const box of await page.getByTestId('agents-history-list').getByRole('checkbox').all()) await box.check();
  const count = page.getByTestId('agents-select-tools').locator('.sel-count');
  await expect(count).toHaveText('30 sessions selected');
  await expectFullyInViewport(page, count, 'selected count');
  const more = page.getByTestId('agents-select-more');
  await expectFullyInViewport(page, more, 'selection ⋯ button');
  await more.click();
  await expect(page.getByRole('menuitem', { name: 'Delete…' })).toBeEnabled();
  await page.keyboard.press('Escape');
  // No horizontal overflow inside the session list.
  const nav = page.getByTestId('agents-inbox');
  const overflow = await nav.evaluate((el) => {
    const right = el.getBoundingClientRect().right;
    const bad: string[] = [];
    // The rail's own resize handle deliberately straddles the edge — skip it.
    el.querySelectorAll('.side-pane-body *').forEach((n) => {
      const r = n.getBoundingClientRect();
      if (r.width > 0 && r.right > right + 1) bad.push(`${n.tagName.toLowerCase()}.${(n as HTMLElement).className.toString().split(' ').join('.')} right=${Math.round(r.right)} nav=${Math.round(right)}`);
    });
    return { scroll: el.scrollWidth, client: el.clientWidth, bad: bad.slice(0, 8) };
  });
  expect(overflow, JSON.stringify(overflow)).toMatchObject({ bad: [] });
  await page.screenshot({ path: 'test-results/archived-bulk-toolbar.png', clip: { x: 0, y: 0, width: 320, height: 700 } });
});

// Regression (user report): with Settings → Appearance → "Always delete", an
// explicit Delete (tab menu, pane ⋯, sidebar row) still popped "Delete
// session?". The user opted out of the question — every single-session
// Delete must honour it. Set it the way the user does: in Settings.
test('"Always delete" set in Settings: Delete from the tab menu, pane ⋯ and sidebar never asks', async ({ page }) => {
  await page.goto('/#/settings/appearance');
  await page.getByRole('radio', { name: /Always delete/ }).check();
  await page.goto('/#/agents');
  await expect(page.getByText('Kaka').first()).toBeVisible({ timeout: 20_000 });

  // 1. Tab context menu → Delete.
  const kaka = await openTab(page, 'Kaka');
  await kaka.click({ button: 'right' });
  await page.locator('.ctx-menu').getByRole('menuitem', { name: 'Delete…', exact: true }).click();
  await expect.poll(() => exists(idByTitle.Kaka), { timeout: 15_000 }).toBe(false);
  await expect(page.getByRole('dialog')).toHaveCount(0);

  // 2. The session pane's ⋯ menu → Manage session → Delete.
  await openTab(page, 'Nesta');
  await page.locator('button[title="More…"]').first().click();
  await page.getByRole('menuitem', { name: 'Manage session' }).click();
  await page.locator('.ctx-menu').getByRole('menuitem', { name: 'Delete…', exact: true }).click();
  await expect.poll(() => exists(idByTitle.Nesta), { timeout: 15_000 }).toBe(false);
  await expect(page.getByRole('dialog')).toHaveCount(0);

  // 3. Sidebar row → Delete.
  await page.locator(`.ai-row[data-workspace="${wsId}"] .tr-main`, { hasText: 'Maldini' }).first().click({ button: 'right' });
  await page.locator('.ctx-menu').getByRole('menuitem', { name: 'Delete…', exact: true }).click();
  await expect.poll(() => exists(idByTitle.Maldini), { timeout: 15_000 }).toBe(false);
  await expect(page.getByRole('dialog')).toHaveCount(0);

  // Untouched neighbour.
  expect(await exists(idByTitle.Gattuso)).toBe(true);
});

test('default preference: an explicit Delete still asks, and Cancel keeps the session', async ({ page }) => {
  const tab = await openTab(page, 'Gattuso');
  await tab.click({ button: 'right' });
  await page.locator('.ctx-menu').getByRole('menuitem', { name: 'Delete…', exact: true }).click();
  const dlg = page.getByRole('dialog', { name: 'Delete session' });
  await expect(dlg).toContainText('Delete “Gattuso”');
  await dlg.getByRole('button', { name: 'Cancel' }).click();
  await expect(dlg).toBeHidden();
  expect(await exists(idByTitle.Gattuso)).toBe(true);
});

test('"Always delete" set in Settings: working agents delete and close without confirmation', async ({ page }, info) => {
  const captureSchemes = async (state: string) => {
    for (const scheme of ['light', 'dark'] as const) {
      await page.emulateMedia({ colorScheme: scheme });
      await expect(page.locator('html')).toHaveAttribute('data-scheme', scheme);
      const name = `always-delete-${state}-${scheme}.png`;
      const path = info.outputPath(name);
      await page.screenshot({ path });
      await info.attach(name, { path, contentType: 'image/png' });
    }
  };
  // Keep real isolated-daemon deletion/archive behavior, but present the
  // harmless shell fixtures as working agents. Quiet events prevent shell
  // status updates from overwriting this deterministic mid-turn fixture.
  await page.routeWebSocket('**/ws/events*', () => {});
  // Both list reads: the workspace list AND the by-id read of open tabs
  // (`GET /sessions?ids=…`), which a refresh merges over the workspace rows.
  await page.route((url) => url.pathname === `/api/v1/workspaces/${wsId}/sessions` || url.pathname === '/api/v1/sessions', async (route) => {
    if (route.request().method() !== 'GET') return route.continue();
    const response = await route.fetch();
    const rows = await response.json();
    await route.fulfill({
      response,
      json: rows.map((row: Record<string, unknown>) => row.archived ? row : { ...row, provider: 'claude', status: 'working' }),
    });
  });
  await page.addInitScript(() => {
    localStorage.setItem('otto_theme', 'native');
    localStorage.setItem('otto_scheme', 'auto');
  });
  await page.reload();
  await page.goto('/#/settings/appearance');
  await page.getByRole('radio', { name: /Always delete/ }).check();
  await captureSchemes('setting');
  await page.goto('/#/agents');

  const row = page.locator(`[data-testid="agents-row-${idByTitle.Kaka}"] .tr-main`);
  await expect(page.locator(`[data-testid="agents-row-${idByTitle.Kaka}"][data-state="working"]`)).toBeVisible();
  await row.click({ button: 'right' });
  await page.locator('.ctx-menu').getByRole('menuitem', { name: 'Delete…', exact: true }).click();
  await expect.poll(() => exists(idByTitle.Kaka), { timeout: 15_000 }).toBe(false);
  await expect(page.getByRole('dialog')).toHaveCount(0);

  // Working (the tab strip carries no status dot; its inbox row says it).
  await expect(page.locator(`[data-testid="agents-row-${idByTitle.Nesta}"][data-state="working"]`)).toBeVisible();
  const tab = await openTab(page, 'Nesta');
  await endFromTab(page, tab);
  await expect(tab).toBeHidden();
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await expect.poll(() => isArchived(idByTitle.Nesta)).toBe(true);
  const undo = page.getByRole('button', { name: 'Undo', exact: true });
  await expect(undo).toBeVisible();
  await undo.hover(); // Keep the Undo window open while capturing both schemes.
  await captureSchemes('working-close-undo');
  await undo.click();
  await expect.poll(() => isArchived(idByTitle.Nesta)).toBe(false);
  expect(await exists(idByTitle.Nesta)).toBe(true);
  expect(await exists(idByTitle.Maldini)).toBe(true);
});
