import { test, expect, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { expectFullyInViewport, openFloatingBar } from './helpers';

// Home: a headline that says how many things need you, one list with three views
// (Now / Catch up / Timeline; desktop-home-views.spec.ts), working / next / limits
// in a side column only when non-empty, the floating bar docked under it as the
// one primary — then a "Pinned" section: spaces 01–04 (Home's views) of up to 8
// live widgets on a 12-column grid, switched by tabs / ←→ / ⌘K with a 30 s
// cycle, per-widget resize (grid units) and zoom-to-fill.
//
// Layout is per device (localStorage), so every test starts from a clean
// storage; the boxes themselves talk to the isolated daemon (empty workspace →
// empty states), which is enough to prove wiring without fixtures.

test.describe.configure({ mode: 'serial' });

let wsId = '';

async function boot(page: Page, route = 'home'): Promise<void> {
  // The init script re-runs on every navigation (incl. reload), so the layout
  // reset is one-shot per tab — reload-persistence assertions stay meaningful.
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id as string);
    if (sessionStorage.getItem('otto_e2e_home_reset')) return;
    sessionStorage.setItem('otto_e2e_home_reset', '1');
    localStorage.removeItem('otto_home_views');
    localStorage.removeItem('otto_home_active');
    localStorage.removeItem('otto_bar_spaces');
    localStorage.removeItem('otto_home_rotate');
  }, wsId);
  await page.goto(`/#/${route}`);
  await expect(page.locator('.shell')).toBeVisible({ timeout: 15_000 });
}

/** The tabs of the Pinned spaces (Home's own view tabs are another list). */
const spaces = (page: Page) => page.getByRole('tablist', { name: 'Spaces' });
/** The active space's tab (its accessible name includes the visible number). */
const current = (page: Page) => spaces(page).getByRole('tab', { selected: true });
/** The headline has its answer: Today's sources were read. */
const HEADLINE = /^(Nothing needs you|\d+ things? needs? you)$/;

async function addView(page: Page, name: string): Promise<void> {
  await page.getByRole('button', { name: 'Add space' }).click();
  const input = page.locator('.cf-input');
  await input.fill(name);
  await page.getByRole('button', { name: 'Create' }).click();
}

test.beforeAll(async () => {
  const c = await apiCtx();
  wsId = await seedWorkspace(c.ctx, c.base);
});

test.beforeEach(async ({}, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser project only');
});

test('Home is the first sidebar entry and seeds a default view of live boxes', async ({ page }) => {
  await boot(page);
  // The sidebar (collapsed rail or expanded navigator) carries a Home entry
  // and it routes here.
  await page.goto('/#/agents');
  await page.locator('[data-nav-id="home"]').first().click();
  await expect(page).toHaveURL(/#\/home$/);
  const home = page.getByRole('region', { name: 'Home dashboard' });
  await expect(home).toBeVisible();
  // The seed places only widgets with data: the isolated daemon has no
  // clusters and no DB dashboards, and the inbox already lists the agents, so
  // a first Home pins nothing — one calm line, never a second primary.
  const boxes = home.locator('section.hbox');
  await expect.poll(() => page.evaluate(() => JSON.parse(localStorage.getItem('otto_home_views') ?? '[]')[0]?.boxes?.length)).toBe(0);
  await expect(boxes).toHaveCount(0);
  await expect(home.locator('.stage')).toContainText('This space is empty');
  await expect(home.locator('.btn.primary')).toHaveCount(0);
  // A single space: no cycling control; one numbered tab.
  await expect(spaces(page).getByRole('tab')).toHaveCount(1);
  await expect(current(page)).toHaveAccessibleName('01 Overview');
  await expect(current(page)).toContainText('01');
  await expect(page.getByRole('button', { name: /Auto-rotate/ })).toHaveCount(0);
  // Today: the headline is the answer, and a group with nothing in it is not
  // drawn (next / recent have nothing here). Pinned below is as wide as the page.
  const today = home.getByRole('region', { name: 'Today' });
  await expect(today.locator('.hello')).toHaveText(HEADLINE);
  await expect(today.locator('[data-card="next"], [data-card="recent"]')).toHaveCount(0);
  const pinned = (await home.locator('.view:not([hidden])').boundingBox())!;
  expect(pinned.width).toBeGreaterThanOrEqual((await today.boundingBox())!.width - 1);
  // The headline and the list agree, and a row that needs you says why in words.
  const needsRows = today.locator('[data-card="needs"] [data-state="needs"]');
  const nothing = (await today.locator('.hello').textContent()) === 'Nothing needs you';
  await expect(today.locator('[data-card="needs"]')).toHaveCount(nothing ? 0 : 1);
  if (!nothing) await expect(needsRows.first().locator('.hr-sub')).toHaveText(/\S/);
  // Notices (the fake CLIs' "re-login needed") are the bell's, not needs-you:
  // Home counts what the status bar counts (design review 2, H6/N4), and the
  // sidebar carries no second "Needs you" pill.
  await expect(today.locator('.main')).not.toContainText('Notice');
  await expect(page.getByTestId('statusbar-needs-you')).toHaveCount(0);
  await expect(today.locator('.line')).not.toContainText('need');
  await expect(page.locator('.needs-you-filter')).toHaveCount(0);
  // The composer is the floating bar, full (not the status-bar chip) on Home.
  await expect(page.getByTestId('floating-bar')).toHaveAttribute('data-presence', 'full');
  // Home's spaces are the floating bar's: space 01 takes the view's name.
  const barSpaces = () => page.evaluate(() => JSON.parse(localStorage.getItem('otto_bar_spaces') ?? '{}'));
  await expect.poll(async () => (await barSpaces()).spaces?.[0]?.name).toBe('Overview');
});

test('a first visit from another page keeps the Overview name and pins the widgets that have data', async ({ page }) => {
  let release!: () => void;
  let asked = false;
  const held = new Promise<void>((resolve) => { release = resolve; });
  await page.route('**/api/v1/k8s/clusters', async (route) => {
    asked = true;
    await held;
    await route.fulfill({ json: [{ id: 'first-visit', name: 'First visit cluster' }] });
  });
  await boot(page, 'usage');
  await expect(page.getByTestId('page-header')).toBeVisible();
  await page.evaluate(() => { location.hash = '#/home'; });
  // While the first look for widgets is on its way the space already has its
  // own name, not the floating bar's default for space 01.
  await expect.poll(() => asked).toBe(true);
  await expect(current(page)).toHaveAccessibleName('01 Overview');
  release();
  await expect(page.locator('section.hbox')).toHaveCount(1);
  await expect(page.locator('section.hbox')).toHaveAttribute('data-kind', 'k8s');
  await expect(current(page)).toHaveAccessibleName('01 Overview');
});

test('spaces: add (max 4), switch with tabs / keys, rename, delete, persist', async ({ page }) => {
  await boot(page);
  // The first visit seeds "Overview" once auth + workspace are in; adding a
  // space before that would make it the only one.
  await expect(current(page)).toHaveAccessibleName('01 Overview', { timeout: 15_000 });
  await addView(page, 'Second');
  await expect(spaces(page).getByRole('tab')).toHaveCount(2);
  await expect(current(page)).toHaveAccessibleName('02 Second');
  await expect(current(page)).toContainText('02');
  // A new space starts empty with the add-widget empty state (+ quick adds).
  await expect(page.locator('.stage')).toContainText('This space is empty');
  await expect(page.locator('.stage .view:not([hidden]) .quick-chip').first()).toBeVisible();
  // Keyboard wraps around.
  await page.locator('.stage').click({ position: { x: 5, y: 5 } });
  await page.keyboard.press('ArrowRight');
  await expect(current(page)).toHaveAccessibleName('01 Overview');
  await page.keyboard.press('ArrowLeft');
  await expect(current(page)).toHaveAccessibleName('02 Second');
  // Tabs.
  await page.getByRole('tab', { name: 'Overview' }).click();
  await expect(current(page)).toHaveAccessibleName('01 Overview');
  await page.getByRole('tab', { name: 'Second' }).click();
  await expect(current(page)).toHaveAccessibleName('02 Second');
  // The floating bar follows: its active space is Home's.
  expect(await page.evaluate(() => JSON.parse(localStorage.getItem('otto_bar_spaces') ?? '{}').active)).toBe(1);
  // …and the other way round: the bar's 01 brings Home back to space 01.
  await page.evaluate(() => {
    const raw = JSON.parse(localStorage.getItem('otto_bar_spaces') ?? '{}');
    raw.active = 0;
    const v = JSON.stringify(raw);
    localStorage.setItem('otto_bar_spaces', v);
    // What another window's write looks like here (the ⌥Space panel).
    window.dispatchEvent(new StorageEvent('storage', { key: 'otto_bar_spaces', newValue: v }));
  });
  await expect(current(page)).toHaveAccessibleName('01 Overview');
  await page.getByRole('tab', { name: 'Second' }).click();
  await expect(current(page)).toHaveAccessibleName('02 Second');
  // Rename via the space menu.
  await page.getByRole('button', { name: 'Space options' }).click();
  await page.getByRole('menuitem', { name: /Rename space/ }).click();
  await page.locator('.cf-input').fill('Ops');
  await page.getByRole('button', { name: 'Rename' }).click();
  await expect(current(page)).toHaveAccessibleName('02 Ops');
  // Cap at 4.
  await addView(page, 'Three');
  await addView(page, 'Four');
  await expect(spaces(page).getByRole('tab')).toHaveCount(4);
  await expect(page.getByRole('button', { name: 'Add space' })).toHaveCount(0);
  // Every space stays mounted: the off-screen ones are hidden + inert (their
  // boxes keep their data and pause), so a slide never remounts/re-fetches.
  const home = page.getByRole('region', { name: 'Home dashboard' });
  await expect(home.locator('.view')).toHaveCount(4);
  await expect(home.locator('.view:not([hidden])')).toHaveCount(1);
  await expect(home.locator('.view[hidden]').first()).toHaveAttribute('inert', '');
  // Auto-rotate control appears with >1 views, defaults OFF (moving content is
  // opt-in, WCAG 2.2.2), toggles and persists.
  const rot = page.getByRole('button', { name: /Auto-rotate/ });
  await expect(rot).toHaveAttribute('aria-pressed', 'false');
  await expect(page.locator('.progress i')).toHaveCount(0);
  await rot.click();
  await expect(rot).toHaveAttribute('aria-pressed', 'true');
  await expect(page.locator('.progress i')).toBeVisible();
  // Hovering the widgets pauses cycling (the countdown bar goes away).
  await home.locator('.view:not([hidden])').hover();
  await expect(page.locator('.progress i')).toHaveCount(0);
  await rot.click();
  await expect(rot).toHaveAttribute('aria-pressed', 'false');
  await expect(page.locator('.progress i')).toHaveCount(0);
  // Persistence across reload (no init-script reset this time).
  await page.reload();
  await expect(page.locator('.shell')).toBeVisible();
  await expect(spaces(page).getByRole('tab')).toHaveCount(4);
  await expect(current(page)).toHaveAccessibleName('04 Four');
  await expect(page.getByRole('button', { name: /Auto-rotate/ })).toHaveAttribute('aria-pressed', 'false');
  // Delete the current space.
  await page.getByRole('button', { name: 'Space options' }).click();
  await page.getByRole('menuitem', { name: /Delete space/ }).click();
  await page.getByRole('button', { name: 'Delete' }).click();
  await expect(spaces(page).getByRole('tab')).toHaveCount(3);
});

test('widgets: add from the picker (max 8), resize in grid units, zoom, remove', async ({ page }) => {
  await boot(page);
  const home = page.getByRole('region', { name: 'Home dashboard' });
  const boxes = home.locator('section.hbox');
  // A first Home pins nothing; a quick-add chip pins Agents.
  await expect(boxes).toHaveCount(0);
  await home.locator('.view:not([hidden]) .quick-chip', { hasText: 'Agents' }).click();
  await expect(boxes).toHaveCount(1);

  // Add box picker lists every kind for root and adds one.
  await page.getByRole('button', { name: 'Add widget' }).click();
  const sheet = page.getByRole('dialog');
  await expectFullyInViewport(page, sheet, 'add-widget sheet');
  await expect(sheet.locator('.kind')).toHaveCount(8);
  await sheet.locator('.kind', { hasText: 'Usage' }).click();
  await expect(boxes).toHaveCount(2);
  await expect(boxes.nth(1)).toHaveAttribute('data-kind', 'usage');
  await expect(boxes.nth(1)).toContainText(/spend|Usage engine is off|Usage unavailable/);

  // Cap: fill to 8 then the button disables.
  for (const k of ['Insights', 'Agents', 'Kubernetes', 'DB dashboard', 'Agents', 'Insights']) {
    await page.getByRole('button', { name: 'Add widget' }).click();
    await page.getByRole('dialog').locator('.kind', { hasText: k }).click();
  }
  await expect(boxes).toHaveCount(8);
  await expect(page.getByRole('button', { name: 'Add widget' })).toBeDisabled();

  // Resize with the keyboard on the corner handle: one grid unit per arrow.
  const first = boxes.nth(0);
  const before = await first.evaluate((el) => (el as HTMLElement).style.gridColumn);
  expect(before).toBe('span 4');
  const handle = first.getByRole('slider');
  await handle.focus();
  await page.keyboard.press('ArrowRight');
  await page.keyboard.press('ArrowRight');
  await page.keyboard.press('ArrowDown');
  await expect(first).toHaveAttribute('aria-label', 'Agents');
  expect(await first.evaluate((el) => (el as HTMLElement).style.gridColumn)).toBe('span 6');
  expect(await first.evaluate((el) => (el as HTMLElement).style.gridRow)).toBe('span 5');
  // Never below the minimum or above 12 columns.
  for (let i = 0; i < 20; i++) await page.keyboard.press('ArrowRight');
  expect(await first.evaluate((el) => (el as HTMLElement).style.gridColumn)).toBe('span 12');
  for (let i = 0; i < 20; i++) await page.keyboard.press('ArrowLeft');
  expect(await first.evaluate((el) => (el as HTMLElement).style.gridColumn)).toBe('span 3');

  // Pointer resize: drag the corner handle two columns to the right — from
  // mid-screen, never from under the docked floating bar.
  await handle.evaluate((el) => el.scrollIntoView({ block: 'center' }));
  const box = await first.boundingBox();
  const h = await handle.boundingBox();
  if (!box || !h) throw new Error('no box');
  const colPx = box.width / 3;
  await page.mouse.move(h.x + h.width / 2, h.y + h.height / 2);
  await page.mouse.down();
  await page.mouse.move(h.x + h.width / 2 + colPx * 2, h.y + h.height / 2, { steps: 6 });
  await page.mouse.up();
  expect(await first.evaluate((el) => (el as HTMLElement).style.gridColumn)).toBe('span 5');

  // Zoom fills the stage; Esc exits; the grid comes back intact.
  await first.getByRole('button', { name: 'Zoom in' }).click();
  const zoomed = home.locator('section.hbox.zoomed');
  await expect(zoomed).toHaveCount(1);
  await expect(zoomed).toHaveAttribute('data-kind', 'sessions');
  // The grid stays mounted (paused) under the zoom, but only the zoomed box shows.
  await expect(home.locator('section.hbox:visible')).toHaveCount(1);
  const stage = await home.locator('.stage').boundingBox();
  const z = await zoomed.boundingBox();
  if (!stage || !z) throw new Error('no stage');
  expect(z.width).toBeGreaterThan(stage.width - 40);
  expect(z.height).toBeGreaterThan(stage.height - 40);
  await page.keyboard.press('Escape');
  await expect(home.locator('section.hbox.zoomed')).toHaveCount(0);
  await expect(boxes).toHaveCount(8);

  // Zoom with the close button returns focus to the widget's zoom control.
  await first.getByRole('button', { name: 'Zoom in' }).click();
  await zoomed.getByRole('button', { name: 'Exit zoom' }).click();
  await expect(home.locator('section.hbox.zoomed')).toHaveCount(0);
  await expect(first.getByRole('button', { name: 'Zoom in' })).toBeFocused();

  // Remove via the box menu; the resize survives a reload.
  await boxes.nth(7).getByRole('button', { name: /widget options/ }).click();
  await page.getByRole('menuitem', { name: /Remove widget/ }).click();
  await expect(boxes).toHaveCount(7);
  await page.reload();
  await expect(page.locator('.shell')).toBeVisible();
  await expect(boxes).toHaveCount(7);
  expect(await boxes.nth(0).evaluate((el) => (el as HTMLElement).style.gridColumn)).toBe('span 5');
});

test('zooming a loaded widget reuses it: no second mount, no new request', async ({ page }) => {
  await boot(page);
  const home = page.getByRole('region', { name: 'Home dashboard' });
  let reports = 0;
  page.on('request', (r) => {
    if (r.url().includes('/insights/reports')) reports += 1;
  });
  await home.locator('.view:not([hidden]) .quick-chip', { hasText: 'Agents' }).click();
  await expect(home.locator('section.hbox[data-kind="sessions"]')).toBeVisible();
  // Today sits above the widgets and gets shorter once loaded: a click in that
  // moment lands beside the button.
  await expect(home.locator('.hello')).toHaveText(HEADLINE);
  await expect(home.getByRole('region', { name: 'Today', exact: true }).locator('.ls-loading')).toHaveCount(0);
  await home.getByRole('button', { name: 'Add widget' }).click();
  await page.getByRole('dialog').locator('.kind', { hasText: 'Insights' }).click();
  const box = home.locator('section.hbox[data-kind="insights"]');
  await expect.poll(() => reports).toBeGreaterThan(0);
  // Settled: the first load is done (empty state, a report, or its error).
  await expect(box.locator('.hb-body .skeleton-list')).toHaveCount(0);
  await expect(box.locator('.hb-body')).toContainText(/No reports yet|Insights|report/);
  const before = reports;
  // Tag the live body node: a remount would replace it.
  await box.locator('.hb-body > *').first().evaluate((el) => ((el as HTMLElement).dataset.e2eMark = 'kept'));
  await box.getByRole('button', { name: 'Zoom in' }).click();
  const zoomed = home.locator('section.hbox.zoomed');
  await expect(zoomed).toHaveAttribute('data-kind', 'insights');
  await expect(zoomed.locator('.hb-body > [data-e2e-mark="kept"]')).toHaveCount(1);
  await expect(home.locator('section.hbox')).toHaveCount(2); // Agents (covered) + Insights: no copy
  await expect(home.locator('section.hbox:visible')).toHaveCount(1);
  await expect(home.locator('section.hbox:not(.zoomed)')).toHaveAttribute('inert', '');
  await page.waitForTimeout(1500); // ui-guards: allow — proves an absence: a zoom must not fire a re-fetch
  expect(reports, 'zoom re-fetched the widget').toBe(before);
  await page.keyboard.press('Escape');
  await expect(home.locator('section.hbox.zoomed')).toHaveCount(0);
  await expect(box.locator('.hb-body > [data-e2e-mark="kept"]')).toHaveCount(1);
});

test('Go to Home is one ⌘K away and the page never overflows horizontally', async ({ page }) => {
  await boot(page, 'agents');
  // The bar loads lazily and focuses its input a tick after ⌘K: typing before
  // then lost the first letters (the 1-in-2 flake). Wait for the focus.
  await openFloatingBar(page);
  // Off Home the bar carries the space switch…
  await expect(page.getByRole('radiogroup', { name: /^Spaces/ })).toBeVisible();
  await page.keyboard.type('go to home');
  await page.keyboard.press('Enter');
  await expect(page.getByRole('region', { name: 'Home dashboard' })).toBeVisible();
  // …on Home, Pinned's own tabs do: one switch, not two (M13).
  await expect(page.getByRole('tablist', { name: 'Spaces' })).toBeVisible();
  await expect(page.getByRole('radiogroup', { name: /^Spaces/ })).toHaveCount(0);
  const over = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
  expect(over).toBeLessThanOrEqual(1);
});

// One place per session: a working session that needs you is under Needs you
// only, and the line's counts are the sections' (design review H6).
test('a working session that needs you shows once, under Needs you', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const r = await ctx.post(`${base}/api/v1/workspaces/${wsId}/sessions`, { data: { kind: 'agent', provider: 'shell', title: 'Clipboard fix', cwd: '/tmp', meta: { origin: 'e2e' } } });
  expect(r.ok(), await r.text()).toBeTruthy();
  const sid = (await r.json()).id as string;
  await ctx.dispose();
  // Forward real status updates, then raise a prompt via the same event
  // channel in Vite and production. Compiled previews have no source modules.
  let prompt!: () => void;
  await page.routeWebSocket(/\/ws\/events/, socket => {
    socket.connectToServer();
    prompt = () => socket.send(JSON.stringify({
      type: 'session_attention', session_id: sid, workspace_id: wsId, reason: 'prompt',
    }));
  });
  await boot(page);
  const c2 = await apiCtx();
  const input = await c2.ctx.post(`${c2.base}/api/v1/sessions/${sid}/input`, {
    data: { text: 'for n in $(seq 1 80); do date; sleep 0.3; done', submit: true },
  });
  expect(input.ok(), await input.text()).toBeTruthy();
  await c2.ctx.dispose();
  await expect(page.locator('[data-card="running"]').getByTestId(`home-row-session:${sid}`)).toBeVisible({ timeout: 20_000 });
  prompt();
  await expect(page.getByTestId(`home-row-session:${sid}`)).toHaveCount(1);
  await expect(page.locator('[data-card="needs"]').getByTestId(`home-row-session:${sid}`)).toBeVisible();
  await expect(page.locator('[data-card="running"]').getByTestId(`home-row-session:${sid}`)).toHaveCount(0);
});

test('Today says nothing waits only once its sources have answered', async ({ page }) => {
  let release!: () => void;
  const held = new Promise<void>((r) => (release = r));
  await page.route(/\/api\/v1\/mcp\/approvals\?status=pending/, async (route) => {
    await held;
    await route.fulfill({ json: [] });
  });
  await boot(page);
  const needs = page.locator('[data-card="needs"]');
  await expect(needs).toBeVisible();
  const headline = page.locator('.today .hello');
  await expect(headline).not.toHaveText('Nothing needs you');
  await expect(headline).toHaveText(/^(Checking what needs you|\d+ things? needs? you)$/);
  release();
  await expect(headline).toHaveText(HEADLINE);
});

test('busy Home filters existing requests without fetching again', async ({ page }) => {
  let reads = 0;
  await page.route(/\/api\/v1\/mcp\/approvals\?status=pending/, route => {
    reads++;
    return route.fulfill({ json: Array.from({ length: 9 }, (_, n) => ({
      id: `request-${n}`, title: `Review task ${n}`, server_name: 'Accounts', status: 'pending',
      requested_by: 'someone', created_at: new Date().toISOString(), workspace_id: wsId,
    })) });
  });
  await boot(page);
  const input = page.getByRole('searchbox', { name: 'Filter Needs you and Working' });
  await expect(input).toBeVisible();
  const before = reads;
  await input.fill('Accounts task 8');
  await expect(page.getByTestId('home-row-approval:request-8')).toBeVisible();
  await expect(page.getByTestId('home-row-approval:request-0')).toHaveCount(0);
  await input.fill('absent request');
  await expect(page.getByText('No matching requests.')).toBeVisible();
  await input.press('Tab');
  await page.locator('.work-filter').getByRole('button', { name: 'Clear' }).press('Enter');
  await expect(input).toBeFocused();
  await expect(page.getByTestId('home-row-approval:request-0')).toBeVisible();
  expect(reads).toBe(before);

  // Agents can add its own history entry for the active session. Return via
  // the Home button to exercise the same path with or without a session.
  await input.fill('Accounts task');
  const needs = page.locator('[data-card="needs"]');
  await needs.getByRole('button', { name: '4 more' }).click();
  await expect(page.getByTestId('home-row-approval:request-8')).toBeVisible();
  await page.goto('/#/agents');
  await expect(input).toHaveCount(0);
  await page.locator('[data-nav-id="home"]').first().click();
  await expect(input).toHaveValue('Accounts task');
  await expect(needs.getByRole('button', { name: 'Show less' })).toBeVisible();
  await expect(page.getByTestId('home-row-approval:request-8')).toBeVisible();
});
