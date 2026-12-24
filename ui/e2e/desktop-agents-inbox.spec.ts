import { test, expect, type APIRequestContext, type Page, type Locator, type Request } from '@playwright/test';
import AxeBuilder from '@axe-core/playwright';
import { expectFullyInViewport, selectSessions } from './helpers';
import { apiCtx, seedWorkspace } from './seed';

// The Agents inbox (spec A1): every session in one list beside the canvas —
// status words, rows that keep their place, multi-select → Tile, and the app navigator
// folded to its icon rail while Agents is open (one click expands it back).

let ctx: APIRequestContext;
let base = '';
let wsId = '';
const TITLES = ['Pirlo', 'Seedorf', 'Inzaghi'];
const ids: Record<string, string> = {};
const SHOTS = process.env.OTTO_E2E_SHOTS;

test.beforeEach(async ({ page }, info) => {
  const webkit = /^(session (overview|presets)|inbox keyboard) /.test(info.title);
  test.skip(info.project.name !== 'desktop-browser' && !(webkit && info.project.name === 'desktop-webkit'), 'desktop inbox');
  ({ ctx, base } = await apiCtx());
  wsId = await seedWorkspace(ctx, base);
  for (const title of TITLES) {
    const r = await ctx.post(`${base}/api/v1/workspaces/${wsId}/sessions`, {
      data: { kind: 'agent', provider: 'shell', title, cwd: '/tmp', meta: { origin: 'e2e' } },
    });
    if (!r.ok()) throw new Error(`seed ${title} → ${r.status()} ${await r.text()}`);
    ids[title] = (await r.json()).id as string;
  }
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id as string);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_nav_all_ws', '0');
    localStorage.setItem('otto_agents_fold_nav', '1');
    localStorage.setItem('otto_rail_expanded', '1');
  }, wsId);
});

test.afterEach(async () => {
  await ctx?.dispose();
});

/** Switch the scheme and wait until the app has applied it (a screenshot taken
 *  before html[data-scheme] flips shows light tokens under dark form controls). */
async function scheme(page: Page, s: 'light' | 'dark'): Promise<void> {
  await page.emulateMedia({ colorScheme: s });
  await expect(page.locator('html')).toHaveAttribute('data-scheme', s);
}

const rows = (page: Page) => page.locator(`[data-testid="agents-list"] .ai-row[data-workspace="${wsId}"]`);
/** The switch above the list: every workspace, or only this one. */
const showAll = (page: Page) => page.getByTestId('agents-scope').getByRole('button', { name: 'All workspaces', exact: true });
/** The current workspace's name: the switcher beside the switch says it. */
const currentWorkspace = async (page: Page) => ((await page.getByTestId('agents-current-ws').getAttribute('aria-label')) ?? '').replace(/^Current workspace: (.*)\. Switch workspace$/, '$1');
const showThis = (page: Page) => page.getByTestId('agents-scope').getByRole('button').last();

test('one list with words; a waiting row stays put; the navigator folds to its rail and comes back', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/#/agents');
  await expect(rows(page)).toHaveCount(3, { timeout: 20_000 });
  // A status word on every row, never a bare dot.
  for (const t of TITLES) await expect(page.getByTestId(`agents-status-${ids[t]}`)).toHaveText(/\S/);
  // Both panes stay mounted to preserve state. Only the rail is visible
  // and the hidden navigator must be outside the keyboard focus order.
  await expect(page.locator('.navigator')).toBeHidden();
  await expect(page.locator('.sidebar-slot:has(.navigator)')).toHaveAttribute('inert', '');
  await expect(page.locator('nav.rail')).toBeVisible();
  // The workspace's heading is above its rows with only this one shown, too.
  const name = await currentWorkspace(page);
  await expect(page.getByTestId('agents-list').getByRole('region', { name, exact: true }).locator('.tr-title')).toHaveCount(3);
  await expect(page.getByTestId(`agents-workspace-${wsId}`)).toBeInViewport();
  await expect(rows(page).locator('.tr-proj')).toHaveCount(0);

  // Newest first. A session that needs you says so and keeps its place (not the
  // one on screen: arrival opened the latest, and a raise you are watching is seen).
  await expect(rows(page).locator('.tr-title')).toHaveText(['Inzaghi', 'Seedorf', 'Pirlo']);
  await page.evaluate(async (id) => {
    const path = '/src/lib/stores/workspace.svelte.ts';
    const { ws } = await import(/* @vite-ignore */ path);
    ws.markNeedsYou(id);
  }, ids.Pirlo);
  await expect(page.getByTestId(`agents-status-${ids.Pirlo}`)).toHaveText('Needs you');
  await expect(rows(page).last()).toContainText('Pirlo');

  for (const s of ['light', 'dark'] as const) {
    await scheme(page, s);
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/agents-inbox-1440-${s}.png`, animations: 'disabled' });
  }

  // Leaving Agents brings the navigator back.
  await page.goto('/#/settings');
  await expect(page.locator('.navigator')).toBeVisible({ timeout: 15_000 });
});

test('All workspaces groups sessions by default and remembers the view', async ({ page }) => {
  const other = await seedWorkspace(ctx, base, 'Another inbox workspace');
  const created = await ctx.post(`${base}/api/v1/workspaces/${other}/sessions`, {
    data: { kind: 'agent', provider: 'shell', title: 'Other session', cwd: '/tmp', meta: { origin: 'e2e' } },
  });
  expect(created.ok(), await created.text()).toBeTruthy();
  const otherId = (await created.json()).id as string;

  await page.goto('/#/agents');
  await expect(rows(page)).toHaveCount(3, { timeout: 20_000 });
  const show = page.getByTestId('agents-sort-toggle');
  const allWorkspaces = () => showAll(page).click();
  async function groupBy(label: string) {
    await show.click();
    await page.getByRole('menuitemcheckbox', { name: `Group by ${label}` }).click();
  }

  await allWorkspaces();
  const current = page.getByTestId(`agents-workspace-${wsId}`);
  const another = page.getByRole('region', { name: 'Another inbox workspace', exact: true });
  await expect(page.getByTestId('agents-list').getByRole('region').first()).toHaveAccessibleName('Another inbox workspace');
  await expect(current).toHaveAccessibleName('E2E WS 3');
  const otherRow = page.getByTestId(`agents-row-${otherId}`);
  await expect(another.getByTestId(`agents-row-${otherId}`)).toBeVisible();
  await expect(rows(page).locator('.tr-proj')).toHaveCount(0);

  const fold = another.getByRole('button', { name: 'Another inbox workspace 1' });
  await fold.focus();
  await page.keyboard.press('Enter');
  await expect(fold).toHaveAttribute('aria-expanded', 'false');
  await expect(fold).toBeFocused();
  await expect(otherRow).toHaveCount(0);
  // A workspace is a tree node: → unfolds it, ← folds it again.
  await page.keyboard.press('ArrowRight');
  await expect(fold).toHaveAttribute('aria-expanded', 'true');
  await expect(another.getByTestId(`agents-row-${otherId}`)).toBeVisible();
  await page.keyboard.press('ArrowLeft');
  await expect(fold).toHaveAttribute('aria-expanded', 'false');
  await expect(otherRow).toHaveCount(0);

  await groupBy('None');
  await expect(otherRow.locator('.tr-proj')).toHaveText('Another inbox workspace');
  await expect(page.getByTestId('agents-list').getByRole('region')).toHaveCount(0);

  await page.reload();
  await expect(rows(page)).toHaveCount(3, { timeout: 20_000 });
  await allWorkspaces();
  await expect(otherRow.locator('.tr-proj')).toHaveText('Another inbox workspace');
  await groupBy('Status');
  await expect(page.getByTestId('agents-list').getByRole('region', { name: 'Idle', exact: true }).getByTestId(`agents-row-${otherId}`)).toBeVisible();
  await groupBy('Workspace');
  await expect(fold).toHaveAttribute('aria-expanded', 'false');
  await expect(otherRow).toHaveCount(0);
});

test('select mode: Tile lays the checked sessions out side by side', async ({ page }) => {
  await page.goto('/#/agents');
  await expect(rows(page)).toHaveCount(3, { timeout: 20_000 });
  await selectSessions(page);
  await page.getByLabel('Select Pirlo').check();
  await page.getByLabel('Select Seedorf').check();
  // The selection bar is the pane's first row meanwhile: count · Archive · ⋯ (Tile, Delete…) · Done.
  const tools = page.getByTestId('agents-select-tools');
  const selectionCount = tools.getByText('2 sessions selected', { exact: true });
  await expect(selectionCount).toBeVisible();
  const count = (await selectionCount.boundingBox())!;
  const archive = (await page.getByTestId('agents-archive-selected').boundingBox())!;
  expect(count.x + count.width).toBeLessThanOrEqual(archive.x + 0.5);
  expect(await selectionCount.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
  await expect(page.locator('[data-testid="agents-inbox"] .side-pane-head.selecting')).toBeVisible();
  if (SHOTS) for (const s of ['light', 'dark'] as const) { await scheme(page, s); await page.screenshot({ path: `${SHOTS}/agents-select-mode-1440-${s}.png`, animations: 'disabled' }); }
  await page.getByTestId('agents-select-more').click();
  await expect(page.getByRole('menuitem', { name: 'Delete…' })).toBeEnabled();
  await page.getByRole('menuitem', { name: 'Tile' }).click();
  await expect(page.locator(`[data-tile-id="${ids.Pirlo}"]`)).toBeVisible({ timeout: 15_000 });
  await expect(page.locator(`[data-tile-id="${ids.Seedorf}"]`)).toBeVisible();
  await expect(page.getByTestId('agents-select-tools')).toHaveCount(0);
});

test('a row opens its session; rename from the row menu; hide and show the list; arrow keys walk it', async ({ page }) => {
  await page.goto('/#/agents');
  await expect(rows(page)).toHaveCount(3, { timeout: 20_000 });
  await page.locator(`[data-testid="agents-row-${ids.Seedorf}"] .tr-main`).click();
  await expect(page.locator(`[data-pane-key][data-session="${ids.Seedorf}"]`).first()).toBeVisible({ timeout: 15_000 });
  await expect(page.locator(`[data-testid="agents-row-${ids.Seedorf}"]`)).toHaveClass(/selected/);

  await page.locator(`[data-testid="agents-row-${ids.Pirlo}"] .tr-main`).click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Rename…' }).click();
  await page.locator('.cf-input').fill('Pirlo il Maestro');
  await page.getByRole('button', { name: 'Rename' }).click();
  await expect(page.locator(`[data-testid="agents-row-${ids.Pirlo}"]`)).toContainText('Pirlo il Maestro');

  // No header row: the list starts with its search. The page's ⋯ has Hide Sessions ⌘B…
  const inbox = page.getByTestId('agents-inbox');
  await expect(inbox).toHaveAttribute('aria-label', 'Agents');
  await expect(inbox.locator('.side-pane-head')).toHaveCount(0);
  await expect(page.getByTestId(`agents-workspace-${wsId}`)).toContainText('3');
  await page.getByRole('button', { name: 'Agents actions' }).click();
  // …and the list's own: no-workspace session, Usage (the footer meter hides without numbers), workspaces.
  await expect(page.getByRole('menuitem', { name: 'Usage' })).toBeVisible();
  await page.getByRole('menuitem', { name: 'Hide Sessions' }).click();
  await expect(inbox).toBeHidden();
  await page.getByTestId('show-list-pane').click();
  await expect(inbox).toBeVisible();
  // ⌘B hides and shows it; the choice survives a reload.
  await page.locator(`[data-testid="agents-row-${ids.Pirlo}"] .tr-main`).focus();
  await page.keyboard.press('Meta+b');
  await expect(inbox).toBeHidden();
  await page.reload();
  await expect(page.getByTestId('show-list-pane')).toBeVisible({ timeout: 20_000 });
  await expect(page.getByTestId('agents-inbox')).toBeHidden();
  // The lazy terminal initially focuses when it mounts. Wait before blurring
  // it so it cannot reclaim ⌘B between blur and the keypress (lib/keys.ts).
  await expect(page.locator(`[data-pane-key][data-session="${ids.Seedorf}"] .xterm-helper-textarea`).first()).toBeAttached();
  await page.evaluate(() => (document.activeElement as HTMLElement | null)?.blur());
  await page.keyboard.press('Meta+b');
  await expect(page.getByTestId('agents-inbox')).toBeVisible();
  // ↑ ↓ Home End walk the rows (the shared listNav), Enter opens.
  const first = rows(page).first().locator('.tr-main');
  await expect(rows(page)).toHaveCount(3);
  await first.press('ArrowDown');
  await expect(rows(page).nth(1).locator('.tr-main')).toBeFocused();
  await page.keyboard.press('End');
  await expect(rows(page).last().locator('.tr-main')).toBeFocused();
  await page.keyboard.press('Home');
  await expect(first).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(first).toHaveAttribute('aria-current', 'true');
});

test('the rarely used dialogs load on demand from the pane ⋯', async ({ page }) => {
  await page.goto(`/#/agents/${ids.Seedorf}`);
  const pane = page.locator(`[data-pane-key][data-session="${ids.Seedorf}"]`).first();
  await expect(pane).toBeVisible({ timeout: 15_000 });
  for (const [group, item, dialog] of [
    ['Session settings', 'Additional directories…', 'Additional directories'],
    ['Share and hand over', 'Hand over to…', /Hand over/],
    ['Share and hand over', 'Start room…', 'Start a session room'],
    ['Attach', 'Attach issue…', /issue/i],
  ] as const) {
    await pane.locator('button[title="More…"]').click();
    await page.getByRole('menuitem', { name: group, exact: true }).click();
    await page.getByRole('menuitem', { name: item }).click();
    await expect(page.getByRole('dialog', { name: dialog })).toBeVisible({ timeout: 10_000 });
    await page.keyboard.press('Escape');
    await expect(page.getByRole('dialog')).toHaveCount(0);
  }
});

test('per-session usage is read only when someone looks (perf A7a)', async ({ page }) => {
  const usageReads: string[] = [];
  page.on('request', (r) => {
    if (/\/api\/v1\/sessions\/[^/]+\/usage/.test(new URL(r.url()).pathname)) usageReads.push(r.url());
  });
  await page.goto(`/#/agents/${ids.Seedorf}`);
  await expect(page.locator(`[data-pane-key][data-session="${ids.Seedorf}"]`).first()).toBeVisible({ timeout: 15_000 });
  // Switching sessions (each focus used to read) reads nothing.
  for (const t of ['Pirlo', 'Inzaghi', 'Seedorf']) {
    await page.locator(`[data-testid="agents-row-${ids[t]}"] .tr-main`).click();
    await expect(page.locator(`[data-pane-key][data-session="${ids[t]}"]`).first()).toBeVisible({ timeout: 15_000 });
  }
  await page.waitForLoadState('networkidle');
  expect(usageReads).toEqual([]);
  // Looking at the details (⋯) reads once.
  await page.locator(`[data-pane-key][data-session="${ids.Seedorf}"]`).first().locator('button[title="More…"]').click();
  await expect.poll(() => usageReads.length).toBe(1);
});

test('a revisit reads no more than 0.4.0 did: Agents → Git → Agents is ≤ 3 requests (perf p2)', async ({ page }) => {
  // The inbox's stores (threads, MCP asks, the usage meter, the task roll-up)
  // are read on the first visit and kept by events after; a revisit asks for
  // none of them again (the review measured 6 here, 0.4.0 3).
  const go = (to: string) => page.evaluate(async (m) => {
    const path = '/src/lib/router.svelte.ts';
    const { router } = await import(/* @vite-ignore */ path);
    router.go(m);
  }, to);
  // The specs beside this one share the daemon, and their events make this page
  // read too. The window counts what the arrival asks for: it hears none of them.
  let quiet = false;
  await page.routeWebSocket('**/ws/events*', (socket) => {
    const server = socket.connectToServer();
    server.onMessage((m) => { if (!quiet || !/"type":"(?!ping|pong|hello)/.test(String(m))) socket.send(m); });
  });
  await page.goto('/#/agents');
  await expect(rows(page)).toHaveCount(3, { timeout: 20_000 });
  await page.waitForLoadState('networkidle');
  await page.waitForTimeout(3_000); // ui-guards: allow — the first visit's idle-time reads land
  await go('git');
  await expect(page.locator('.navigator')).toBeVisible({ timeout: 15_000 });
  await page.waitForLoadState('networkidle');
  quiet = true;
  const seen: string[] = [];
  const onReq = (r: Request): void => {
    const u = new URL(r.url());
    if (u.pathname.startsWith('/api/v1/')) seen.push(`${r.method()} ${u.pathname}${u.search}`);
  };
  page.on('request', onReq);
  await go('agents');
  await expect(rows(page)).toHaveCount(3, { timeout: 20_000 });
  await page.waitForTimeout(6_000); // ui-guards: allow — a fixed window counts everything the arrival fires
  page.off('request', onReq);
  // eslint-disable-next-line no-console
  console.log(`[agents-revisit] ${seen.length} requests:\n  ${seen.join('\n  ')}`);
  expect(seen.length, seen.join('\n')).toBeLessThanOrEqual(3);
});

test('Terminal ⇄ Chat: an agent pane shows its conversation and remembers the choice (A2)', async ({ page }) => {
  const r = await ctx.post(`${base}/api/v1/workspaces/${wsId}/sessions`, {
    data: {
      kind: 'agent', provider: 'shell', title: 'Shevchenko', cwd: '/tmp',
      meta: { origin: 'e2e', nested_provider: 'claude', e2e_transcript_path: `${process.cwd()}/../crates/otto-transcript/fixtures/claude/01-basic-tools.jsonl` },
    },
  });
  const id = (await r.json()).id as string;
  await page.goto(`/#/agents/${id}`);
  const pane = page.locator(`[data-pane-key][data-session="${id}"]`).first();
  await expect(pane.locator('.term-host')).toBeVisible({ timeout: 30_000 });
  await pane.getByTestId('pane-view').getByRole('button', { name: 'Chat' }).click();
  await expect(pane.locator('.pane-body[data-view="chat"]')).toBeVisible();
  await expect(pane.locator('.term-host')).toHaveCount(0);
  // Never a blank pane: the conversation (or its own empty line) shows.
  await expect(pane.locator('.conv[data-loaded="true"]')).toBeVisible({ timeout: 15_000 });
  await expect(pane.locator('.conv')).toContainText(/\S/);
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/agents-pane-chat-1440-light.png`, animations: 'disabled' });
  await page.reload();
  await expect(page.locator(`[data-pane-key][data-session="${id}"] .pane-body[data-view="chat"]`).first()).toBeVisible({ timeout: 20_000 });
  await page.locator(`[data-pane-key][data-session="${id}"]`).first().getByTestId('pane-view').getByRole('button', { name: 'Terminal' }).click();
  await expect(page.locator(`[data-pane-key][data-session="${id}"] .term-host`).first()).toBeVisible({ timeout: 20_000 });
  // A plain shell has no chat.
  await page.goto(`/#/agents/${ids.Pirlo}`);
  await expect(page.locator(`[data-pane-key][data-session="${ids.Pirlo}"] .term-host`).first()).toBeVisible({ timeout: 30_000 });
  await expect(page.locator(`[data-pane-key][data-session="${ids.Pirlo}"]`).first().getByTestId('pane-view')).toHaveCount(0);
});

test('the chat Preview is a Detail pane: one action, ⋯, Esc closes, a sheet without room (AG-3)', async ({ page }) => {
  const r = await ctx.post(`${base}/api/v1/workspaces/${wsId}/sessions`, {
    data: {
      kind: 'agent', provider: 'shell', title: 'Ancelotti', cwd: '/tmp',
      meta: { origin: 'e2e', nested_provider: 'claude', e2e_transcript_path: `${process.cwd()}/../crates/otto-transcript/fixtures/claude/01-basic-tools.jsonl` },
    },
  });
  const id = (await r.json()).id as string;
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(`/#/agents/${id}`);
  const pane = page.locator(`[data-pane-key][data-session="${id}"]`).first();
  await expect(pane.locator('.term-host')).toBeVisible({ timeout: 30_000 });
  await pane.getByTestId('pane-view').getByRole('button', { name: 'Chat' }).click();
  await expect(pane.locator('.conv[data-loaded="true"]')).toBeVisible({ timeout: 15_000 });
  await pane.locator('.cf-diff').first().click();
  // Inline beside the chat (the shared DetailPane): its title, Full view, ⋯, Close.
  const preview = page.locator('aside[data-testid="chat-preview"]');
  await expect(preview).toBeVisible({ timeout: 15_000 });
  await expect(preview.locator('.dp-title')).toHaveText(/changed files?/);
  await expect(preview.getByRole('button', { name: 'Full view' })).toBeVisible();
  await preview.getByRole('button', { name: /actions$/ }).click();
  await expect(page.getByRole('menuitemcheckbox', { name: 'Wrap long lines' })).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(pane.locator('.conv-main > .pane-divider, .conv-main [role="separator"]').first()).toBeVisible();
  if (SHOTS) for (const s of ['light', 'dark'] as const) { await scheme(page, s); await page.screenshot({ path: `${SHOTS}/agents-preview-1440-${s}.png`, animations: 'disabled' }); }
  await preview.getByTestId('chat-preview-close').click();
  await expect(preview).toHaveCount(0);
  // Not enough room beside the chat (a narrow window): a right sheet over it.
  await page.setViewportSize({ width: 1100, height: 800 });
  await pane.locator('.cf-diff').first().click();
  const sheet = page.getByRole('dialog', { name: /changed files?/ });
  await expect(sheet).toBeVisible({ timeout: 15_000 });
  await page.keyboard.press('Escape');
  await expect(sheet).toHaveCount(0);
});

test('New session is a stage: tiles, Terminal | Thread, a first message, Start; the rest behind Options (A4)', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.route('**/api/v1/meta', async (route) => {
    const response = await route.fetch();
    await route.fulfill({ response, json: { ...await response.json(), default_provider: 'claude' } });
  });
  await page.goto('/#/agents');
  await expect(rows(page)).toHaveCount(3, { timeout: 20_000 });
  await page.keyboard.press('Meta+t');
  const dialog = page.getByRole('dialog', { name: 'New session' });
  await expect(dialog.getByTestId('ns-kind')).toBeVisible({ timeout: 10_000 });
  // Tiles only for providers this machine can start; the rest behind one row.
  const tiles = dialog.locator('.provider-card .card-main');
  for (const t of await tiles.all()) await expect(t).toBeEnabled();
  const badge = dialog.locator('.default-badge');
  await expect(badge).toBeVisible();
  expect(await badge.evaluate((el) => {
    const card = el.closest('.provider-card')!.getBoundingClientRect();
    const b = el.getBoundingClientRect();
    return b.left >= card.left && b.right <= card.right && b.top >= card.top && b.bottom <= card.bottom;
  }), 'default badge fits inside the provider card').toBe(true);
  // Sized to its content: no band of empty sheet above the footer.
  const optsBottom = (await dialog.getByTestId('ns-options').boundingBox())!;
  const footTop = (await dialog.locator('footer').boundingBox())!.y;
  expect(footTop - (optsBottom.y + optsBottom.height)).toBeLessThan(80);
  // The working folder is visible. Editing controls stay behind Options.
  await expect(dialog.locator('#ns-title')).toHaveCount(0);
  await expect(dialog.getByRole('radio', { name: 'No workspace' })).toHaveCount(0);
  for (const s of ['light', 'dark'] as const) {
    await scheme(page, s);
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/agents-new-session-1440-${s}.png`, animations: 'disabled' });
  }
  // Dark is really dark: the tiles and Cancel sit on dark surfaces with light text.
  await scheme(page, 'dark');
  const lum = (c: string) => { const [r, g, b] = c.match(/\d+/g)!.map(Number); return (r + g + b) / 3; };
  // Polled: the surfaces ease into the new scheme (150 ms transitions).
  for (const [sel, el] of [['tile', dialog.locator('.provider-card').first()], ['Cancel', dialog.getByRole('button', { name: 'Cancel' })]] as const) {
    const read = () => el.evaluate((n) => { const s = getComputedStyle(n); return { bg: s.backgroundColor, fg: s.color }; });
    await expect.poll(async () => lum((await read()).fg), { message: `${sel} text is light in dark` }).toBeGreaterThan(180);
    await expect.poll(async () => { const c = await read(); return c.bg.startsWith('rgba(0, 0, 0, 0)') ? 0 : lum(c.bg); }, { message: `${sel} surface is dark in dark` }).toBeLessThan(90);
  }
  await scheme(page, 'light');
  // A changed option shows as a chip once Options folds.
  await dialog.getByTestId('ns-options').click();
  await dialog.locator('#ns-title').fill('Kaladze');
  await dialog.getByTestId('ns-options').click();
  await expect(dialog.locator('.opt-chip', { hasText: 'Title: Kaladze' })).toBeVisible();
  // Enter on the shell tile starts it.
  await dialog.locator('.provider-card', { hasText: 'shell' }).locator('.card-main').click();
  await page.keyboard.press('Enter');
  await expect(dialog).toHaveCount(0, { timeout: 10_000 });
  await expect(page.locator('[data-testid^="agents-row-"]', { hasText: 'Kaladze' })).toBeVisible({ timeout: 15_000 });
});

test('the Side panel opens on the page’s Session tab (the details card); nothing loads while it is closed (A5)', async ({ page }) => {
  const cardChunks: string[] = [];
  page.on('request', (r) => { if (r.url().includes('ThreadDetailsCard')) cardChunks.push(r.url()); });
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(`/#/agents/${ids.Seedorf}`);
  await expect(page.locator(`[data-pane-key][data-session="${ids.Seedorf}"]`).first()).toBeVisible({ timeout: 15_000 });
  await page.waitForLoadState('networkidle');
  expect(cardChunks).toEqual([]);
  await page.keyboard.press('Meta+j');
  // A page tab the Agents page registers (as the Vault does), not a card the shell hard-wires.
  await expect(page.locator('#side-panel-content')).toHaveAttribute('aria-label', /^Session ·/);
  const card = page.getByTestId('agents-details-card');
  await expect(card).toBeVisible({ timeout: 15_000 });
  await expect(card).toContainText('tmp');
  for (const s of ['light', 'dark'] as const) {
    await scheme(page, s);
    if (SHOTS) await page.screenshot({ path: `${SHOTS}/agents-details-card-1440-${s}.png`, animations: 'disabled' });
  }
});

test('Thread from the stage starts the chosen provider as a chat pane here (R2, A2)', async ({ page }) => {
  await page.goto('/#/agents');
  await expect(rows(page)).toHaveCount(3, { timeout: 20_000 });
  // One for the page; each workspace heading also has its own "New session in …".
  const create = page.getByRole('button', { name: 'New session', exact: true });
  await expect(create).toHaveCount(1);
  await create.click();
  const dialog = page.getByRole('dialog', { name: 'New session' });
  await dialog.getByTestId('ns-kind').getByRole('radio', { name: 'Thread' }).click();
  await dialog.locator('.provider-card', { hasText: 'codex' }).locator('.card-main').click();
  await dialog.locator('#ns-prompt').fill('hello there');
  await dialog.getByRole('button', { name: 'Start thread' }).click();
  const pane = page.locator('[data-testid^="thread-pane-"]');
  await expect(pane).toBeVisible({ timeout: 20_000 });
  await expect(pane.getByText('echo: hello there')).toBeVisible({ timeout: 30_000 });
  const started = (await (await ctx.get(`${base}/api/v1/workspaces/${wsId}/runtime-sessions`)).json()) as { id: string; provider: string }[];
  expect(started.map((r) => r.provider)).toContain('codex');
  for (const r of started) await ctx.post(`${base}/api/v1/runtime-sessions/${r.id}/close`).catch(() => {});
});

// Threads that need you are needs-you here exactly as on Threads: a pending
// approval survives "Only what needs you", and an Otto MCP approval card on a
// thread makes its row say what it wants (threadNav `threadClass`, one derivation).
test('a thread waiting on an approval or an MCP card needs you, and "Only what needs you" keeps it', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const mk = async (title: string): Promise<string> => {
    const t = await ctx.post(`${base}/api/v1/workspaces/${wsId}/runtime-sessions`, { data: { provider: 'codex', cwd: '/tmp', title } });
    expect(t.ok(), await t.text()).toBeTruthy();
    return (await t.json()).id as string;
  };
  const asking = await mk('Gattuso asks');
  const carded = await mk('Nesta card');
  await page.route('**/api/v1/mcp/approvals?status=pending*', (r) => r.fulfill({ json: [{
    id: 'apr_e2e', workspace_id: wsId, kind: 'tool_call', server_id: null, server_name: 'otto', tool: 'otto.create_pr',
    title: 'otto MCP server → create_pr', detail: 'Opens a pull request.', args_redacted_json: '{}', risk_label: 'dangerous',
    status: 'pending', requested_by: 'u1', requested_by_kind: 'mcp_server', requested_by_session_id: carded,
    decided_by: null, decision_note: null, created_at: '2026-11-23T10:00:00Z', decided_at: null, consumed_at: null, expires_at: null,
  }] }));
  try {
    const p = await ctx.post(`${base}/api/v1/runtime-sessions/${asking}/prompt`, { data: { text: 'ask' } });
    expect(p.ok(), await p.text()).toBeTruthy();
    await page.goto('/#/agents');
    await expect(page.getByTestId(`agents-status-${asking}`)).toHaveText('Needs you');
    await expect(page.getByTestId(`agents-row-${asking}`).locator('.tr-detail')).toHaveText('wants to run make clean');
    await expect(page.getByTestId(`agents-status-${carded}`)).toHaveText('Needs you');
    await expect(page.getByTestId(`agents-row-${carded}`).locator('.tr-detail')).toHaveText('wants to create pr');
    await page.getByTestId(`agents-row-${carded}`).click();
    await expect(page.getByTestId(`thread-pane-${carded}`).getByTestId('pane-status')).toHaveText('Approval');
    await page.getByTestId('agents-sort-toggle').click();
    await page.getByRole('menuitemcheckbox', { name: 'Only what needs you' }).click();
    await expect(page.getByTestId(`agents-row-${asking}`)).toBeVisible();
    await expect(page.getByTestId(`agents-row-${carded}`)).toBeVisible();
    await expect(rows(page)).toHaveCount(2);
  } finally {
    for (const id of [asking, carded]) await ctx.post(`${base}/api/v1/runtime-sessions/${id}/close`).catch(() => {});
  }
});

// With every session working the live sessions ARE the list: no "Working"
// fold with its own scroll under an empty list (design review B1).
test('working sessions stay in the one list, and by recent activity the waiting one leads', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/#/agents');
  await expect(rows(page)).toHaveCount(3, { timeout: 20_000 });
  await page.evaluate(async (ids) => {
    const path = '/src/lib/stores/workspace.svelte.ts';
    const { ws } = await import(/* @vite-ignore */ path);
    for (const id of ids) ws.statusMap[id] = 'working';
  }, Object.values(ids));
  for (const t of TITLES) await expect(page.getByTestId(`agents-status-${ids[t]}`)).toHaveText(/^Working/);
  await expect(rows(page)).toHaveCount(3);
  await expect(page.getByTestId('agents-working-toggle')).toHaveCount(0);
  await page.evaluate(async (id) => {
    const path = '/src/lib/stores/workspace.svelte.ts';
    const { ws } = await import(/* @vite-ignore */ path);
    ws.markNeedsYou(id);
  }, ids.Pirlo);
  await expect(page.getByTestId(`agents-status-${ids.Pirlo}`)).toHaveText('Needs you');
  await expect(rows(page).last()).toContainText('Pirlo');
  // "Recent activity" is the order that follows status; a reload keeps the choice.
  await page.getByTestId('agents-sort-toggle').click();
  await page.getByRole('menuitemcheckbox', { name: 'Sort: Recent activity' }).click();
  await expect(rows(page).first()).toContainText('Pirlo');
  await page.reload();
  await expect(rows(page)).toHaveCount(3, { timeout: 20_000 });
  await expect(page.getByTestId('agents-sort-toggle')).toHaveAttribute('title', /Recent activity$/);
});

test('rows keep their place while an agent works and waits, in both scopes', async ({ page }) => {
  const other = await seedWorkspace(ctx, base, 'Second row workspace');
  for (const [workspace, title] of [[other, 'Other session'], ['scratch', 'Scratch shell']] as const) {
    const r = await ctx.post(`${base}/api/v1/workspaces/${workspace}/sessions`, {
      data: { kind: 'agent', provider: 'shell', title, cwd: '/tmp', meta: { origin: 'e2e' } },
    });
    expect(r.ok(), await r.text()).toBeTruthy();
    ids[title] = (await r.json()).id as string;
  }
  // Only this test's events reach the page: a shell's own never race them.
  const sockets: { send(frame: string): void }[] = [];
  await page.routeWebSocket('**/ws/events*', socket => { sockets.push(socket); });
  const send = (id: string, event: Record<string, string>) => {
    for (const socket of sockets) socket.send(JSON.stringify({ session_id: id, workspace_id: wsId, ...event }));
  };
  const place = () => page.locator('[data-testid="agents-list"] .ai-row').evaluateAll(els => els.map(el =>
    [el.querySelector<HTMLElement>('[data-testid^="agents-row-"]')!.dataset.testid, Math.round(el.getBoundingClientRect().top)]));
  const order = () => rows(page).locator('.tr-title').allInnerTexts();
  try {
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto(`/#/agents/${ids.Inzaghi}`);
    await expect(rows(page)).toHaveCount(3, { timeout: 20_000 });
    await expect.poll(() => sockets.length).toBeGreaterThan(0);
    const name = await currentWorkspace(page);
    // The oldest session: any order by status or activity would lift it.
    const target = page.getByTestId(`agents-row-${ids.Pirlo}`);
    const status = page.getByTestId(`agents-status-${ids.Pirlo}`);
    const needs = page.getByTestId('agents-count-needs');
    const working = page.getByTestId('agents-count-working');
    const pane = page.locator(`[data-pane-key][data-session="${ids.Inzaghi}"]`).first().getByTestId('pane-workspace');
    const seen: string[][] = [];

    for (const all of [false, true]) {
      await (all ? showAll(page) : showThis(page)).click();
      await expect(all ? showAll(page) : showThis(page)).toHaveAttribute('aria-pressed', 'true');
      if (all) await expect(page.getByTestId(`agents-row-${ids['Other session']}`)).toBeAttached();
      else await expect(page.getByTestId(`agents-row-${ids['Other session']}`)).toHaveCount(0);
      send(ids.Pirlo, { type: 'session_attention', reason: 'prompt_closed' });
      send(ids.Pirlo, { type: 'session_status', status: 'idle' });
      await expect(status).toHaveText('Idle');
      await expect(needs).toHaveText('0 needs you');
      await expect(working).toHaveText('0 working');
      await target.scrollIntoViewIfNeeded();
      const before = await place();

      send(ids.Pirlo, { type: 'session_status', status: 'working' });
      await expect(status).toHaveText(/^Working/);
      await expect(working).toHaveText('1 working');
      expect(await place()).toEqual(before);
      // The working row's workspace is on screen in both scopes: its heading.
      const where = page.getByTestId(`agents-workspace-${wsId}`);
      await expect(where).toBeInViewport();
      await expect(where).toContainText(name);
      // The pane says it in both scopes.
      await expect(pane).toHaveText(new RegExp(`${name}$`));
      const scratch = page.getByTestId('agents-list').getByRole('region', { name: 'No workspace', exact: true });
      await expect(scratch.getByTestId(`agents-row-${ids['Scratch shell']}`)).toBeVisible();
      await expect(page.getByTestId('agents-list').getByRole('region').last()).toHaveAccessibleName('No workspace');

      send(ids.Pirlo, { type: 'session_status', status: 'idle' });
      send(ids.Pirlo, { type: 'session_attention', reason: 'prompt_open' });
      await expect(status).toHaveText('Needs you');
      await expect(needs).toHaveText('1 needs you');
      await expect(working).toHaveText('0 working');
      expect(await place()).toEqual(before);
      seen.push(await order());
      if (SHOTS) for (const s of ['light', 'dark'] as const) { await scheme(page, s); await page.screenshot({ path: `${SHOTS}/agents-rows-${all ? 'all' : 'one'}-1440-${s}.png`, animations: 'disabled' }); }

      // A count filters the list, and a second press brings every row back in place.
      await needs.click();
      await expect(needs).toHaveAttribute('aria-pressed', 'true');
      await expect(page.locator('[data-testid="agents-list"] .ai-row')).toHaveCount(1);
      await working.click();
      await expect(needs).toHaveAttribute('aria-pressed', 'false');
      await expect(page.locator('[data-testid="agents-list"] .ai-row')).toHaveCount(0);
      await expect(page.getByTestId('agents-match-count')).toHaveText(/^Only working · 0 of \d+ sessions$/);
      await working.click();
      await target.scrollIntoViewIfNeeded();
      await expect.poll(place).toEqual(before);
    }
    expect(seen[1]).toEqual(seen[0]);
    expect(seen[0]).toEqual(['Inzaghi', 'Seedorf', 'Pirlo']);
  } finally {
    await ctx.delete(`${base}/api/v1/sessions/${ids['Scratch shell']}`);
  }
});

test('in Manual order a thread keeps its place when it works', async ({ page }) => {
  const threads: string[] = [];
  for (const title of ['Older chat', 'Newer chat']) {
    const t = await ctx.post(`${base}/api/v1/workspaces/${wsId}/runtime-sessions`, { data: { provider: 'codex', cwd: '/tmp', title } });
    expect(t.ok(), await t.text()).toBeTruthy();
    threads.push((await t.json()).id as string);
  }
  const titles = () => rows(page).locator('.tr-title').allInnerTexts();
  const manual = ['Inzaghi', 'Seedorf', 'Pirlo', 'Newer chat', 'Older chat'];
  try {
    await page.goto(`/#/agents/${ids.Inzaghi}`);
    await expect(rows(page)).toHaveCount(5, { timeout: 20_000 });
    await page.getByTestId('agents-sort-toggle').click();
    await page.getByRole('menuitemcheckbox', { name: /^Sort: Manual order/ }).click();
    await expect.poll(titles).toEqual(manual);

    const active = async () => ((await (await ctx.get(`${base}/api/v1/workspaces/${wsId}/runtime-sessions`)).json()) as { id: string; last_active_at: string }[])
      .sort((a, b) => (a.last_active_at < b.last_active_at ? 1 : -1))[0].id;
    const p = await ctx.post(`${base}/api/v1/runtime-sessions/${threads[0]}/prompt`, { data: { text: 'hello' } });
    expect(p.ok(), await p.text()).toBeTruthy();
    await expect.poll(active).toBe(threads[0]);
    await page.reload();
    await expect(rows(page)).toHaveCount(5, { timeout: 20_000 });
    expect(await titles()).toEqual(manual);
  } finally {
    for (const id of threads) await ctx.post(`${base}/api/v1/runtime-sessions/${id}/close`).catch(() => {});
  }
});

test('a waiting Telegram session is counted, and its count shows it', async ({ page }) => {
  const r = await ctx.post(`${base}/api/v1/workspaces/${wsId}/sessions`, {
    data: { kind: 'agent', provider: 'shell', title: 'Telegram ticket', cwd: '/tmp', meta: { origin: 'e2e', source: 'channel', channel: 'telegram' } },
  });
  expect(r.ok(), await r.text()).toBeTruthy();
  const ticket = (await r.json()).id as string;
  const sockets: { send(frame: string): void }[] = [];
  await page.routeWebSocket('**/ws/events*', socket => { sockets.push(socket); });
  await page.goto(`/#/agents/${ids.Inzaghi}`);
  await expect(rows(page)).toHaveCount(3, { timeout: 20_000 });
  await expect(page.getByRole('region', { name: 'Telegram' })).toBeVisible();
  await expect.poll(() => sockets.length).toBeGreaterThan(0);
  const needs = page.getByTestId('agents-count-needs');
  await expect(needs).toHaveText('0 needs you');
  for (const socket of sockets) socket.send(JSON.stringify({ type: 'session_attention', session_id: ticket, workspace_id: wsId, reason: 'prompt_open' }));
  await expect(needs).toHaveText('1 needs you');
  // Its folded section opens while the filter is on: the row is what was counted.
  await needs.click();
  await expect(page.getByTestId(`agents-row-${ticket}`)).toBeVisible();
  await expect(page.getByTestId('agents-match-count')).toHaveText('Only what needs you · 1 of 4 sessions');
  await expect(page.getByText('No sessions match')).toHaveCount(0);
  await needs.click();
  await expect(page.getByTestId(`agents-row-${ticket}`)).toHaveCount(0);
  await expect(rows(page)).toHaveCount(3);
});

test('a very narrow pane and a worker from another workspace still name their workspace', async ({ page }) => {
  const other = await seedWorkspace(ctx, base, 'Worker workspace');
  const workers: string[] = [];
  for (const workspace of [wsId, other]) {
    const r = await ctx.post(`${base}/api/v1/workspaces/${workspace}/sessions`, {
      data: { kind: 'agent', provider: 'shell', title: 'Worker', cwd: '/tmp', meta: { origin: 'e2e', parent_session_id: ids.Pirlo } },
    });
    expect(r.ok(), await r.text()).toBeTruthy();
    workers.push((await r.json()).id as string);
  }
  await page.goto(`/#/agents/${ids.Inzaghi}`);
  await expect(rows(page)).toHaveCount(4, { timeout: 20_000 });
  const name = await currentWorkspace(page);
  const pane = page.locator(`[data-pane-key][data-session="${ids.Inzaghi}"]`).first();
  const title = pane.locator('.pane-title');
  await expect(pane.getByTestId('pane-workspace')).toHaveText(name);
  await showAll(page).click();
  await expect(pane.getByTestId('pane-workspace')).toBeVisible();
  await pane.evaluate(el => { el.style.flex = 'none'; el.style.width = '190px'; });
  await expect(pane.getByTestId('pane-workspace')).toBeHidden();
  await expect(title).toHaveAttribute('title', new RegExp(`Workspace: ${name}`));

  // Nested rows name a workspace only when it is not their parent's.
  await page.getByTestId('agents-sort-toggle').click();
  await page.getByRole('menuitemcheckbox', { name: 'Group by None' }).click();
  await expect(page.getByTestId(`agents-row-${workers[1]}`)).toContainText('Worker workspace');
  await expect(page.getByTestId(`agents-row-${workers[1]}`)).toHaveClass(/child/);
  await expect(page.getByTestId(`agents-row-${workers[0]}`)).toHaveClass(/child/);
  await expect(page.getByTestId(`agents-row-${workers[0]}`)).not.toContainText(name);
  if (SHOTS) for (const s of ['light', 'dark'] as const) { await scheme(page, s); await page.getByTestId('agents-inbox').screenshot({ path: `${SHOTS}/agents-worker-workspace-${s}.png`, animations: 'disabled' }); }
});

test('a live prompt stays visible on the selected agent and clears when dismissed', async ({ page }) => {
  await page.goto('/#/agents');
  const id = ids.Pirlo;
  const status = page.getByTestId(`agents-status-${id}`);
  await expect(status).toHaveText('Idle', { timeout: 20_000 });
  const attention = (reason: string) => page.evaluate(async ({ id, reason, wsId }) => {
    const path = '/src/lib/stores/workspace.svelte.ts';
    const { ws } = await import(/* @vite-ignore */ path);
    ws.applyEvent({ type: 'session_attention', session_id: id, workspace_id: wsId, reason });
  }, { id, reason, wsId });
  await attention('prompt_open');
  await expect(status).toHaveText('Needs you');
  await page.getByTestId(`agents-row-${id}`).click();
  const paneStatus = page.getByTestId('pane-status');
  await expect(paneStatus).toHaveText('Needs you');
  await expect(status).toHaveText('Needs you');
  await attention('prompt_closed');
  await expect(paneStatus).toHaveText('Idle');
  await expect(status).toHaveText('Idle');
});

test('a resumable session never says Idle in the list while its pane says Suspended', async ({ page }) => {
  const id = ids.Pirlo;
  const sockets: { send(frame: string): void }[] = [];
  await page.routeWebSocket('**/ws/events*', socket => { sockets.push(socket); });
  await page.goto(`/#/agents/${id}`);
  const pane = page.getByTestId('pane-status');
  await expect(pane).toHaveText('Idle');
  await expect.poll(() => sockets.length).toBeGreaterThan(0);
  for (const socket of sockets) socket.send(JSON.stringify({ type: 'session_status', session_id: id, workspace_id: wsId, status: 'reconnectable' }));
  await expect(pane).toHaveText('Suspended');
  await expect(page.getByTestId(`agents-status-${id}`)).toHaveText('Suspended');
});

test('a failed history read pauses until Retry, then shows the archived sessions', async ({ page }) => {
  const archived = { id: 'archived-1', workspace_id: wsId, title: 'Earlier work', archived: true, kind: 'agent', provider: 'shell', status: 'exited', created_at: '2026-01-01', last_active_at: '2026-01-01', meta: {} };
  let reads = 0;
  await page.route(`**/api/v1/workspaces/${wsId}/sessions?archived=true*`, route => {
    if (new URL(route.request().url()).searchParams.get('limit') === '1') return route.fulfill({ json: [archived] });
    if (++reads === 1) return route.fulfill({ status: 400, json: { error: 'Cannot load history' } });
    return route.fulfill({ json: [archived] });
  });
  await page.goto('/#/agents');
  await page.getByTestId('archived-toggle').click();
  const history = page.getByTestId('agents-history-list');
  const retry = history.getByRole('button', { name: 'Retry' });
  await expect(retry).toBeVisible();
  expect(reads).toBe(1);
  await retry.click();
  await expect(history).toContainText(archived.title);
  expect(reads).toBe(2);
});

test('a thread in another workspace opens as an Agents pane, with a shortcut to Threads', async ({ page }) => {
  const other = await seedWorkspace(ctx, base, 'Second thread workspace');
  const created = await ctx.post(`${base}/api/v1/workspaces/${other}/runtime-sessions`, {
    data: { provider: 'codex', cwd: '/tmp', title: 'Another chat' },
  });
  expect(created.ok(), await created.text()).toBeTruthy();
  const id = (await created.json()).id as string;
  try {
    await page.goto('/#/agents');
    await showAll(page).click();
    const row = page.getByTestId(`agents-row-${id}`);
    await row.click();
    await expect(page.getByTestId(`thread-pane-${id}`)).toBeVisible();
    await expect(page.getByTestId('agents-current-ws')).toHaveAccessibleName(/Second thread workspace/);
    await expect.poll(() => page.evaluate(() => location.hash)).toBe(`#/agents/${id}`);
    await row.click({ modifiers: ['ControlOrMeta'] });
    await expect.poll(() => page.evaluate(() => location.hash)).toBe(`#/threads/${id}`);
  } finally {
    await ctx.post(`${base}/api/v1/runtime-sessions/${id}/close`);
  }
});

async function seedWorker() {
  const created = await ctx.post(`${base}/api/v1/workspaces/${wsId}/sessions`, {
    data: { kind: 'agent', provider: 'shell', title: 'Pirlo worker', cwd: '/tmp', meta: { origin: 'e2e', parent_session_id: ids.Pirlo } },
  });
  expect(created.ok(), await created.text()).toBeTruthy();
  return (await created.json()).id as string;
}

test('search reports the number of matches and Enter follows the visible delegation order', async ({ page }) => {
  const worker = await seedWorker();
  await page.goto(`/#/agents/${ids.Seedorf}`);
  await expect(rows(page)).toHaveCount(4, { timeout: 20_000 });
  const search = page.getByTestId('agents-search');
  const count = page.getByTestId('agents-match-count');
  await search.fill('pirlo');
  await expect(count).toHaveText('2 of 4 sessions');
  await expect(rows(page).first().getByTestId(`agents-row-${ids.Pirlo}`)).toBeVisible();
  for (const s of ['light', 'dark'] as const) {
    await scheme(page, s);
    if (SHOTS) await page.getByTestId('agents-inbox').screenshot({ path: `${SHOTS}/agents-search-${s}.png`, animations: 'disabled' });
  }
  await search.press('Enter');
  await expect(page.getByTestId(`agents-row-${ids.Pirlo}`)).toHaveClass(/selected/);
  await search.fill('worker');
  await expect(count).toHaveText('1 of 4 sessions');
  await search.press('Enter');
  await expect(page.getByTestId(`agents-row-${worker}`)).toHaveClass(/selected/);
  await search.fill('x'.repeat(300));
  await expect(count).toHaveText('0 of 4 sessions');
  await search.press('Escape');
  await expect(count).toHaveCount(0);
  await expect(rows(page)).toHaveCount(4);
});

async function verifyDialog(page: Page, modal: Locator, name: string, target: Locator) {
  const original = page.viewportSize()!;
  for (const width of [1280, 390]) {
    await page.setViewportSize({ width, height: 800 });
    await expect(modal).toBeVisible();
    await target.scrollIntoViewIfNeeded();
    await expect.poll(() => modal.evaluate(el => {
      const r = el.getBoundingClientRect();
      return r.left >= -1 && r.right <= innerWidth + 1 && r.top >= -1 && r.bottom <= innerHeight + 1 &&
        el.scrollWidth <= el.clientWidth + 1 && document.documentElement.scrollWidth <= innerWidth + 1;
    })).toBe(true);
    await expect(target).toBeInViewport({ ratio: 0.95 });
    for (const theme of ['light', 'dark'] as const) {
      await scheme(page, theme);
      await modal.evaluate(el => Promise.all(el.getAnimations({ subtree: true })
        .filter(a => a.effect?.getComputedTiming().iterations === 1)
        .map(a => a.finished.catch(() => undefined))));
      expect(await page.locator('.toast.error').allTextContents()).toEqual([]);
      if (name.endsWith('rtl')) await expect(modal).toHaveCSS('direction', 'rtl');
      const { violations } = await new AxeBuilder({ page }).include('.sheet[role="dialog"]')
        .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa']).analyze();
      const blocking = violations.filter(v => v.impact === 'serious' || v.impact === 'critical');
      expect.soft(blocking.map(v => [v.id, v.nodes.map(n => [n.target, n.failureSummary])]), name + ' ' + width + ' ' + theme).toEqual([]);
      if (SHOTS) await modal.screenshot({ path: `${SHOTS}/${test.info().project.name}-${name}-${width}-${theme}.png`, animations: 'disabled' });
    }
  }
  await page.setViewportSize(original);
}

test('session overview exposes waiting workers even when the inbox search hides them', async ({ page }) => {
  const workers: string[] = [];
  for (let i = 1; i <= 17; i++) {
    const created = await ctx.post(`${base}/api/v1/workspaces/${wsId}/sessions`, {
      data: { kind: 'agent', provider: 'shell', title: `Build check ${i}`, cwd: '/tmp', meta: { origin: 'e2e', parent_session_id: ids.Pirlo } },
    });
    expect(created.ok()).toBe(true);
    workers.push((await created.json()).id as string);
  }
  await page.goto(`/#/agents/${ids.Seedorf}`);
  await expect(rows(page)).toHaveCount(20, { timeout: 20_000 });
  await page.evaluate(async (waiting) => {
    const path = '/src/lib/stores/workspace.svelte.ts';
    const { ws } = await import(/* @vite-ignore */ path);
    for (const id of waiting) ws.markNeedsYou(id);
  }, [workers[2], workers[11]]);
  await page.getByTestId('agents-search').fill('seedorf');
  await expect(rows(page)).toHaveCount(1);
  await page.getByRole('button', { name: 'Agents actions' }).click();
  await page.getByRole('menuitem', { name: 'Session overview…' }).click();
  const modal = page.getByRole('dialog', { name: 'Session overview' });
  await expect(modal).toContainText('20 sessions');
  await modal.getByRole('button', { name: 'Needs review (2)' }).click();
  const waiting = modal.getByRole('button', { name: /Build check/ });
  await expect(waiting).toHaveCount(2);
  await expect(waiting.first()).toContainText('Delegated by Pirlo');
  await verifyDialog(page, modal, 'overview', waiting.first());
  const target = waiting.filter({ hasText: 'Build check 12' });
  await target.focus();
  await expect(target).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(modal).toHaveCount(0);
  await page.getByTestId('agents-search').clear();
  await expect(page.getByTestId(`agents-row-${workers[11]}`)).toHaveClass(/selected/);
  await expect(rows(page)).toHaveCount(20);
});

test('session overview distinguishes last-known status, missing usage and a real zero', async ({ page }) => {
  let calls = 0;
  await page.route('**/sessions/usage?days=30', route => {
    if (++calls === 1) return route.fulfill({ status: 400, json: { error: 'Unavailable' } });
    return route.fulfill({ json: { available: true, days: 30, sessions: [
      { session_id: ids.Pirlo, workspace_id: wsId, cost_usd: 0, events: 1 },
      { session_id: ids.Inzaghi, workspace_id: wsId, cost_usd: 0, events: 0 },
    ] } });
  });
  await page.goto('/#/agents');
  await expect(rows(page)).toHaveCount(3);
  await page.getByRole('button', { name: 'Agents actions' }).click();
  await page.getByRole('menuitem', { name: 'Session overview…' }).click();
  const modal = page.getByRole('dialog', { name: 'Session overview' });
  await expect(modal).toContainText('Couldn’t load usage');
  await modal.getByRole('button', { name: 'Retry', exact: true }).click();
  await expect(modal).toContainText('Last 30 days');
  await expect(modal.getByText('$0.00', { exact: true })).toHaveCount(1);
  expect(calls).toBe(2);
  await page.evaluate(async () => {
    const path = '/src/lib/stores/workspace.svelte.ts';
    const { ws } = await import(/* @vite-ignore */ path);
    ws.sessionsError = 'Offline';
  });
  await expect(modal).toContainText('Updates are delayed for 3 sessions');
  await expect(modal.getByText('Last known · Refresh to confirm')).toHaveCount(3);
  await verifyDialog(page, modal, 'overview-stale', modal.getByText('Last known · Refresh to confirm').first());
  await page.keyboard.press('Escape');
  await expect(modal).toHaveCount(0);
});

test('session presets survive reload and apply explicitly without starting anything or storing the draft', async ({ page }) => {
  await page.goto('/#/agents');
  const openOptions = async () => {
    await expect(rows(page)).toHaveCount(3);
    await page.keyboard.press('Meta+t');
    const modal = page.getByRole('dialog', { name: 'New session' });
    await modal.getByTestId('ns-options').click();
    return modal;
  };
  const modal = await openOptions();
  await modal.getByRole('radio', { name: /shell/i }).click();
  await modal.locator('#ns-title').fill('private draft');
  await modal.getByRole('button', { name: 'Save as preset…' }).click();
  const save = page.getByRole('dialog', { name: 'Save session preset' });
  await save.locator('.cf-input').fill('Local work');
  await save.getByRole('button', { name: 'Save', exact: true }).click();
  await expect(modal.locator('#ns-preset')).toHaveValue('Local work');
  const raw = await page.evaluate(() => Object.entries(localStorage).find(([k]) => k.startsWith('otto.launch.presets.v1.'))?.[1]);
  expect(JSON.parse(raw ?? '[]')).toEqual([{ name: 'Local work', provider: 'shell', model: '', effort: null }]);
  await page.reload();
  await openOptions();
  await modal.getByRole('radio', { name: /claude/i }).click();
  await modal.locator('#ns-title').fill('Another draft');
  await modal.locator('#ns-preset').selectOption('Local work');
  await expect(modal.getByRole('radio', { name: /claude/i })).toHaveAttribute('aria-checked', 'true');
  const apply = modal.getByRole('button', { name: 'Apply preset' });
  await verifyDialog(page, modal, 'preset', apply);
  await modal.locator('#ns-preset').focus();
  // WebKit on macOS uses Option-Tab for all keyboard targets, including buttons.
  await page.keyboard.press(test.info().project.name === 'desktop-webkit' ? 'Alt+Tab' : 'Tab');
  await expect(apply).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(modal.getByRole('radio', { name: /shell/i })).toHaveAttribute('aria-checked', 'true');
  await expect(modal.locator('#ns-title')).toHaveValue('Another draft');
  await expect(rows(page)).toHaveCount(3);
  await page.setViewportSize({ width: 390, height: 640 });
  await modal.getByRole('button', { name: 'Preset actions' }).click();
  const remove = page.getByRole('menuitem', { name: 'Remove preset' });
  await expectFullyInViewport(page, remove);
  await remove.click();
  await page.getByRole('dialog', { name: 'Remove Local work' }).getByRole('button', { name: 'Remove', exact: true }).click();
  await expect(modal.locator('#ns-preset')).toBeDisabled();
});

test('session presets preview only the intended allowance and block missing choices', async ({ page }) => {
  await page.route('**/api/v1/usage/limits*', route => {
    const stamp = new Date(Date.now() - 90_000).toISOString();
    const account = (key: string, left: number) => ({
      key, provider: 'claude', label: key, source: key === 'default' ? 'default' : 'account',
      account_id: key === 'default' ? null : key, status: 'ok', reason: null, plan: null,
      limit_reached: null, credits: null, taken_at: stamp,
      windows: [{ id: 'secondary', name: 'Weekly', window_minutes: 10080, left_percent: left,
        used_percent: 100 - left, resets_at: null, reset_since_snapshot: false }],
    });
    return route.fulfill({ json: { generated_at: stamp, stale_after_secs: 1800,
      accounts: [account('other', 75), account('default', 40)] } });
  });
  await page.goto('/#/agents');
  await expect(rows(page)).toHaveCount(3);
  await page.evaluate(async workspace => {
    const path = '/src/lib/stores/auth.svelte.ts';
    const { auth } = await import(/* @vite-ignore */ path);
    const preset = { provider: 'claude', model: '', effort: null };
    localStorage.setItem('otto.launch.presets.v1.' + JSON.stringify([auth.me.id, workspace, 'terminal']),
      JSON.stringify([{ ...preset, name: 'Review' }, { ...preset, name: 'Legacy', model: 'archived-'.repeat(24) }]));
  }, wsId);
  await page.keyboard.press('Meta+t');
  const modal = page.getByRole('dialog', { name: 'New session' });
  await modal.getByTestId('ns-options').click();
  const presets = modal.locator('#ns-preset');
  await presets.selectOption('Review');
  await expect(modal).toContainText('Weekly 40% left');
  await expect(modal.getByRole('group', { name: 'Preset preview' })).toBeInViewport({ ratio: 0.95 });
  await expect(modal).not.toContainText('75% left');
  const apply = modal.getByRole('button', { name: 'Apply preset' });
  await verifyDialog(page, modal, 'preset-allowance', apply);
  await presets.selectOption('Legacy');
  await expect(modal).toContainText('Model missing');
  await expect(apply).toBeDisabled();
  await page.evaluate(async () => {
    const path = '/src/lib/stores/ui.svelte.ts';
    const { ui } = await import(/* @vite-ignore */ path);
    ui.setDirection('rtl');
  });
  await verifyDialog(page, modal, 'preset-missing-rtl', modal.getByText(/Model missing/));
  await expect(rows(page)).toHaveCount(3);
});

async function captureInbox(page: Page, label: string) {
  if (!SHOTS) return;
  for (const mode of ['light', 'dark'] as const) {
    await scheme(page, mode);
    await page.getByTestId('agents-inbox').screenshot({ path: `${SHOTS}/${label}-${mode}.png`, animations: 'disabled' });
  }
}

test('inbox keyboard keeps composition and selection in the search field', async ({ page }) => {
  const worker = await seedWorker();
  await page.goto(`/#/agents/${ids.Seedorf}`);
  await expect(rows(page)).toHaveCount(4);
  const search = page.getByTestId('agents-search');
  const tools = page.getByTestId('agents-select-tools');
  const target = page.getByTestId(`agents-row-${worker}`).locator('.tr-main');
  await selectSessions(page, true);
  await search.fill('worker');
  await expect(page.getByTestId('agents-match-count')).toHaveText('1 of 4 sessions');
  for (const init of [{ key: 'ArrowDown', isComposing: true }, { key: 'Enter', isComposing: true },
    { key: 'Enter', keyCode: 229 }, { key: 'Escape', isComposing: true }]) {
    await search.dispatchEvent('keydown', { ...init, bubbles: true, cancelable: true });
    await expect(search).toBeFocused();
    await expect(search).toHaveValue('worker');
    await expect(tools).toBeVisible();
    await expect(page.getByLabel('Select Pirlo worker')).not.toBeChecked();
  }
  await search.press('ArrowDown');
  await expect(target).toBeFocused();
  await target.press('Enter');
  await expect(page.getByLabel('Select Pirlo worker')).toBeChecked();
  await target.press('Escape');
  await expect(tools).toHaveCount(0);
  await expect(target).toBeFocused();
  await target.press('Meta+f');
  await expect(search).toBeFocused();
  await search.press('Escape');
  await expect(search).toHaveValue('');
  await expect(search).toBeFocused();
  await expect(rows(page)).toHaveCount(4);
  await expect(page.getByTestId(`agents-row-${ids.Seedorf}`)).toHaveClass(/selected/);
  await expect(page.getByRole('search', { name: 'Find in page' })).toHaveCount(0);
});

test('inbox keyboard retry only targets checked, visible sessions after a failed batch', async ({ page }) => {
  const worker = await seedWorker();
  const targets: string[] = [];
  await page.route('**/sessions/*/archive', route => {
    targets.push(new URL(route.request().url()).pathname.split('/').at(-2)!);
    return route.fulfill({ status: 503, json: { message: 'Temporarily unavailable' } });
  });
  await page.goto(`/#/agents/${ids.Seedorf}`);
  await expect(rows(page)).toHaveCount(4);
  const search = page.getByTestId('agents-search');
  await selectSessions(page, true);
  await page.getByLabel('Select Pirlo worker').check();
  await page.getByLabel('Select Inzaghi').check();
  const archive = page.getByTestId('agents-archive-selected');
  await archive.press('Enter');
  const retry = page.getByTestId('agents-bulk-retry-bar');
  await expect(retry).toContainText('2 sessions');
  expect(targets.slice().sort()).toEqual([worker, ids.Inzaghi].sort());
  await search.fill('Inzaghi');
  await expect(rows(page)).toHaveCount(1);
  await expect(page.getByTestId('agents-select-tools')).toContainText('1 session selected');
  await expect(retry).toContainText('Couldn’t archive 1 session.');
  await captureInbox(page, 'retry');
  await retry.getByRole('button', { name: 'Retry' }).press('Enter');
  await expect(archive).toBeEnabled();
  await expect.poll(() => targets.length).toBeGreaterThan(2);
  expect(targets.slice(2)).toEqual([ids.Inzaghi]);
  await expect(retry).toContainText('1 session');
  await search.clear();
  await expect(page.getByLabel('Select Pirlo worker')).not.toBeChecked();
  await page.getByLabel('Select Inzaghi').uncheck();
  await expect(retry).toHaveCount(0);
  await expect(archive).toBeDisabled();
});

test.describe('delayed terminal import', () => {
  // Hold the actual lazy chunk with page.route. A controlling service worker
  // can otherwise fetch the same chunk before the test sees the request.
  // WebKit can include the held import in the load event. Navigate only
  // to DOM readiness and wait for the real rows before releasing it.
  test.use({ serviceWorkers: 'block' });

  test('a late terminal mount preserves keyboard navigation until Enter opens a session', async ({ page }) => {
    let release!: () => void;
    const ready = new Promise<void>((resolve) => { release = resolve; });
    // Hold the lazy import (dev server or preview) until focus is on the list.
    await page.route(/\/Terminal(?:\.svelte|-[\w-]+\.js)(?:\?.*)?$/, async (route) => {
      await ready;
      await route.continue();
    });
    const second = rows(page).nth(1).locator('.tr-main');
    try {
      await page.goto(`/#/agents/${ids.Inzaghi}`, { waitUntil: 'domcontentloaded' });
      await expect(rows(page)).toHaveCount(3, { timeout: 20_000 });
      await rows(page).first().locator('.tr-main').press('ArrowDown');
      await expect(second).toBeFocused();
      await expect(page.locator('.xterm-helper-textarea')).toHaveCount(0);
    } finally {
      release();
    }
    await expect(page.locator('.xterm-helper-textarea').first()).toBeAttached();
    await expect(second).toBeFocused();
    await page.keyboard.press('Enter');
    await expect(second).toHaveAttribute('aria-current', 'true');
    await expect(page.locator('.xterm-helper-textarea:focus')).toHaveCount(1);
  });

  for (const focus of ['search', 'selection'] as const) {
    test(`inbox keyboard retains ${focus} while a delayed terminal mounts`, async ({ page }) => {
      let release!: () => void;
      const ready = new Promise<void>(resolve => { release = resolve; });
      let intercepted = false;
      await page.route(/\/Terminal(?:\.svelte|-[\w-]+\.js)(?:\?.*)?$/, async route => {
        intercepted = true;
        await ready;
        await route.continue();
      });
      const search = page.getByTestId('agents-search');
      const caller = focus === 'search' ? search : page.getByTestId('agents-archive-selected');
      try {
        await page.goto(`/#/agents/${ids.Seedorf}`, { waitUntil: 'domcontentloaded' });
        await expect(rows(page)).toHaveCount(3);
        await expect.poll(() => intercepted).toBe(true);
        await search.fill('Pir');
        if (focus === 'selection') {
          await selectSessions(page, true);
          await page.getByLabel('Select Pirlo').check();
          await caller.focus();
        }
        await expect(caller).toBeFocused();
        await expect(page.locator('.xterm-helper-textarea')).toHaveCount(0);
      } finally {
        release();
      }
      await expect(page.locator('.xterm-helper-textarea').first()).toBeAttached();
      await expect(caller).toBeFocused();
      if (focus === 'selection') {
        await page.keyboard.press('Escape');
        await expect(search).toBeFocused();
      }
      await page.keyboard.insertText('lo');
      await expect(search).toHaveValue('Pirlo');
      await page.keyboard.press('Enter');
      await expect(page.getByTestId(`agents-row-${ids.Pirlo}`)).toHaveClass(/selected/);
      await expect(page.locator('.xterm-helper-textarea:focus')).toHaveCount(1);
      await page.keyboard.press('Meta+f');
      await expect(page.getByRole('textbox', { name: 'Find in terminal' })).toBeFocused();
      await page.keyboard.press('Escape');
      await expect(page.locator('.xterm-helper-textarea:focus')).toHaveCount(1);
    });
  }
});

test('inbox keyboard requires a fresh choice when a waiting worker leaves the filter during confirmation', async ({ page }) => {
  const worker = await seedWorker();
  const sockets: { send(frame: string): void }[] = [];
  await page.routeWebSocket('**/ws/events*', socket => { sockets.push(socket); });
  const prompt = (id: string, reason: 'prompt_open' | 'prompt_closed') => {
    for (const socket of sockets) socket.send(JSON.stringify({ type: 'session_attention', session_id: id, workspace_id: wsId, reason }));
  };
  const targets: string[] = [];
  await page.route('**/api/v1/sessions/*', route => {
    if (route.request().method() !== 'DELETE') return route.continue();
    targets.push(new URL(route.request().url()).pathname.split('/').at(-1)!);
    return route.fulfill({ status: 503, json: { message: 'Request recorded' } });
  });
  await page.goto(`/#/agents/${ids.Seedorf}`);
  await expect(rows(page)).toHaveCount(4);
  await expect.poll(() => sockets.length).toBeGreaterThan(0);
  prompt(worker, 'prompt_open');
  prompt(ids.Inzaghi, 'prompt_open');
  await page.getByTestId('agents-sort-toggle').press('Enter');
  await page.getByRole('menuitemcheckbox', { name: 'Only what needs you' }).press('Enter');
  const count = page.getByTestId('agents-match-count');
  await expect(count).toHaveText('Only what needs you · 2 of 4 sessions');
  await selectSessions(page, true);
  await page.getByTestId('agents-select-tools').getByRole('checkbox', { name: 'Select all' }).check();
  const more = page.getByTestId('agents-select-more');
  const openDelete = async () => {
    await more.press('Enter');
    await page.getByRole('menuitem', { name: 'Delete…' }).press('Enter');
    await expect(page.getByRole('dialog')).toBeVisible();
  };
  await openDelete();
  await expect(page.getByRole('dialog')).toContainText('Pirlo worker');
  prompt(worker, 'prompt_closed');
  await expect(count).toHaveText('Only what needs you · 1 of 4 sessions');
  const confirm = page.getByRole('dialog').getByRole('button', { name: 'Delete', exact: true });
  await confirm.press('Enter');
  await expect(page.getByRole('dialog')).toHaveCount(0);
  await expect(page.getByText('Selection changed', { exact: true }).first()).toBeVisible();
  expect(targets).toEqual([]);
  await expect(page.getByTestId('agents-select-tools')).toContainText('1 session selected');
  await openDelete();
  await expect(page.getByRole('dialog')).not.toContainText('Pirlo worker');
  await expect(page.getByRole('dialog')).toContainText('Inzaghi');
  await confirm.press('Enter');
  await expect(page.getByTestId('agents-bulk-retry-bar')).toContainText('1 session');
  expect(targets).toEqual([ids.Inzaghi]);
});

test('inbox keyboard returns to the worker after menu cancellation and narrow Back', async ({ page, browserName }) => {
  const worker = await seedWorker();
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto('/#/agents');
  const search = page.getByTestId('agents-search');
  const parent = page.getByTestId(`agents-row-${ids.Pirlo}`).locator('.tr-main');
  const target = page.getByTestId(`agents-row-${worker}`).locator('.tr-main');
  await expect(rows(page)).toHaveCount(4);
  await search.fill('Pirlo');
  await search.press('ArrowDown');
  await expect(parent).toBeFocused();
  await page.keyboard.press('ArrowDown');
  await expect(target).toBeFocused();
  await page.keyboard.press('ArrowUp');
  await expect(parent).toBeFocused();
  await page.keyboard.press('End');
  await expect(target).toBeFocused();
  await captureInbox(page, 'phone');
  await page.keyboard.press('Shift+F10');
  // The menu opens on its first row, as the Threads list's does: Select.
  const menu = page.locator('.ctx-menu');
  const rename = menu.getByRole('menuitem', { name: 'Rename…' });
  await expect(menu.getByRole('menuitem').first()).toHaveText(/^\s*Select\s*$/);
  await expect(menu.getByRole('menuitem').first()).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(target).toBeFocused();
  await page.keyboard.press('Shift+F10');
  await expect(menu.getByRole('menuitem').first()).toBeFocused();
  for (let i = 0; i < 3; i++) await page.keyboard.press('ArrowDown');
  await expect(rename).toBeFocused();
  await page.keyboard.press('Enter');
  const input = page.getByRole('dialog').getByRole('textbox');
  await expect(input).toBeFocused();
  const tab = browserName === 'webkit' && process.platform === 'darwin' ? 'Alt+Tab' : 'Tab';
  await page.keyboard.press(tab);
  await expect(page.getByRole('dialog').getByRole('button', { name: 'Cancel' })).toBeFocused();
  await page.keyboard.press('Shift+' + tab);
  await expect(input).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(target).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(page.locator('.pane-title')).toHaveText('Pirlo worker');
  await page.getByTestId('agents-back-to-list').press('Enter');
  await expect(target).toBeFocused();
  await expect(search).toHaveValue('Pirlo');
  await expectFullyInViewport(page, target);
});

test('inbox keyboard follows visible groups and scrolls to both ends of a long list', async ({ page }) => {
  const worker = await seedWorker();
  await seedWorkspace(ctx, base, 'Second keyboard workspace');
  const sockets: { send(frame: string): void }[] = [];
  await page.routeWebSocket('**/ws/events*', socket => { sockets.push(socket); });
  // Fill the scrollable region without starting extra shells. Activations below
  // target only the real parent and worker in the isolated test daemon.
  await page.route(`**/workspaces/${wsId}/sessions?*`, async route => {
    if (new URL(route.request().url()).searchParams.get('archived') !== 'false') return route.continue();
    const response = await route.fetch();
    const sessions = await response.json();
    const extras = Array.from({ length: 30 }, (_, i) => ({ ...sessions[0], meta: {}, id: 'filler-' + i, title: 'Queue ' + i }));
    await route.fulfill({ response, json: [...sessions, ...extras] });
  });
  await page.goto(`/#/agents/${ids.Seedorf}`);
  await expect(rows(page)).toHaveCount(34);
  const search = page.getByTestId('agents-search');
  const list = page.getByTestId('agents-list');
  await search.press('ArrowDown');
  const first = rows(page).first().locator('.tr-main');
  const last = rows(page).last().locator('.tr-main');
  await expect(first).toBeFocused();
  await expect(last).not.toBeInViewport();
  await page.keyboard.press('End');
  await expect(last).toBeFocused();
  await expect(last).toBeInViewport({ ratio: 0.95 });
  await page.keyboard.press('Home');
  await expect(first).toBeFocused();
  await expect(first).toBeInViewport({ ratio: 0.95 });
  const toggle = async (name: string) => {
    await page.getByTestId('agents-sort-toggle').press('Enter');
    await page.getByRole('menuitemcheckbox', { name, exact: true }).press('Enter');
  };
  await showAll(page).press('Enter');
  const fold = page.getByTestId(`agents-workspace-${wsId}`);
  await fold.press('ArrowLeft');
  await expect(rows(page)).toHaveCount(0);
  await expect.poll(() => sockets.length).toBeGreaterThan(0);
  for (const socket of sockets) socket.send(JSON.stringify({
    type: 'session_attention', session_id: worker, workspace_id: wsId, reason: 'prompt_open',
  }));
  await toggle('Only what needs you');
  await expect(rows(page)).toHaveCount(1);
  await toggle('Group by Status');
  const target = page.getByTestId(`agents-row-${worker}`).locator('.tr-main');
  await expect(list.getByRole('region', { name: 'Needs you' })).toContainText('Pirlo worker');
  await search.fill('Pirlo worker');
  await expect(page.getByTestId('agents-match-count')).toHaveText(/^Only what needs you · 1 of \d+ sessions$/);
  await search.press('ArrowDown');
  await expect(target).toBeFocused();
  await captureInbox(page, 'grouped');
  await search.press('Enter');
  await expect(target).toHaveAttribute('aria-current', 'true');
});

test('session presets compare providers and apply supervised access only after a deliberate choice', async ({ page }) => {
  const starts: Record<string, unknown>[] = [];
  await page.route('**/api/v1/workspaces/*/runtime-sessions', route => {
    if (route.request().method() !== 'POST') return route.continue();
    starts.push(route.request().postDataJSON());
    // Observe the exact request and leave the draft open. Never launch an agent.
    return route.fulfill({ status: 409, json: { code: 'conflict', message: 'Fixture stopped before launch' } });
  });
  await page.route('**/api/v1/usage/limits*', route => route.fulfill({ json: {
    generated_at: new Date().toISOString(), stale_after_secs: 1800, accounts: [],
  } }));
  await page.goto('/#/agents');
  await expect(rows(page)).toHaveCount(3);
  await page.keyboard.press('Meta+t');
  const modal = page.getByRole('dialog', { name: 'New session' });
  await modal.getByTestId('ns-kind').getByRole('radio', { name: 'Thread' }).click();
  await modal.getByRole('radio', { name: /codex/i }).click();
  await modal.getByTestId('ns-options').click();
  const supervised = modal.getByRole('checkbox', { name: 'Request supervised access' });
  await expect(supervised).not.toBeChecked();
  await supervised.check();
  await modal.getByRole('button', { name: 'Save as preset…' }).click();
  const save = page.getByRole('dialog', { name: 'Save session preset' });
  await save.locator('.cf-input').fill('Check with me');
  await save.getByRole('button', { name: 'Save', exact: true }).click();
  const presets = modal.locator('#ns-preset');
  await expect(presets).toHaveValue('Check with me');
  await supervised.uncheck();
  await modal.getByRole('radio', { name: /claude/i }).click();
  await modal.getByRole('button', { name: 'Preset actions' }).click();
  await page.getByRole('menuitem', { name: 'Rename preset' }).click();
  const rename = page.getByRole('dialog', { name: 'Rename session preset' });
  await rename.locator('.cf-input').fill('Second review');
  await rename.getByRole('button', { name: 'Rename', exact: true }).click();
  await expect(presets).toHaveValue('Second review');
  const preview = modal.getByRole('group', { name: 'Preset preview' });
  await expect(preview).toContainText('Inherit server permissions');
  await expect(preview).toContainText('Asks before acting');
  await expect(preview).toContainText('Allowance unknown');
  await expect(preview).toContainText('Cost unknown');
  await expect(modal).toContainText('Different provider family');
  await expect(supervised).not.toBeChecked();
  await expect(modal.getByRole('radio', { name: /claude/i })).toHaveAttribute('aria-checked', 'true');
  await verifyDialog(page, modal, 'preset-supervised', preview);
  await modal.getByRole('button', { name: 'Apply preset' }).press('Enter');
  await expect(supervised).toBeChecked();
  await expect(modal.getByRole('radio', { name: /codex/i })).toHaveAttribute('aria-checked', 'true');
  expect(starts).toEqual([]);
  const start = modal.getByRole('button', { name: 'Start thread', exact: true });
  await start.click();
  await expect.poll(() => starts.length).toBe(1);
  expect(starts[0]).toMatchObject({ provider: 'codex', access_mode: 'approval-required' });
  await supervised.uncheck();
  await start.click();
  await expect.poll(() => starts.length).toBe(2);
  expect(starts[1]).not.toHaveProperty('access_mode');
});

test('session presets can turn off browser tools and never turn them on', async ({ page }) => {
  await page.goto('/#/agents');
  await expect(rows(page)).toHaveCount(3);
  await page.keyboard.press('Meta+t');
  const modal = page.getByRole('dialog', { name: 'New session' });
  await modal.getByRole('radio', { name: /claude/i }).click();
  await modal.getByTestId('ns-options').click();
  const browser = modal.getByRole('checkbox', { name: /Browser tools/ });
  const save = async (name: string) => {
    await modal.getByRole('button', { name: 'Save as preset…' }).click();
    const dialog = page.getByRole('dialog', { name: 'Save session preset' });
    await dialog.locator('.cf-input').fill(name);
    await dialog.getByRole('button', { name: 'Save', exact: true }).click();
    await expect(modal.locator('#ns-preset')).toHaveValue(name);
  };
  await browser.uncheck();
  await save('No browser');
  await modal.locator('#ns-preset').selectOption('');
  await browser.check();
  await save('Current tools');
  await modal.locator('#ns-preset').selectOption('No browser');
  await expect(browser).toBeChecked();
  const preview = modal.getByRole('group', { name: 'Preset preview' });
  await expect(preview).toContainText('Browser tools on');
  await expect(preview).toContainText('Browser tools off');
  const apply = modal.getByRole('button', { name: 'Apply preset' });
  await apply.click();
  await expect(browser).not.toBeChecked();
  await modal.locator('#ns-preset').selectOption('Current tools');
  await apply.click();
  await expect(browser).not.toBeChecked();
  const raw = await page.evaluate(() => Object.entries(localStorage).find(([k]) => k.startsWith('otto.launch.presets.v1.'))?.[1]);
  expect(JSON.parse(raw ?? '[]').map((p: Record<string, unknown>) => p.restriction)).toEqual(['browser-off', undefined]);
});
