import { test, expect, type APIRequestContext, type Page, type Request } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';

// The Agents inbox (spec A1): every session in one list beside the canvas —
// status words, needs you first, multi-select → Tile, and the app navigator
// folded to its icon rail while Agents is open (one click expands it back).

let ctx: APIRequestContext;
let base = '';
let wsId = '';
const TITLES = ['Pirlo', 'Seedorf', 'Inzaghi'];
const ids: Record<string, string> = {};
const SHOTS = process.env.OTTO_E2E_SHOTS;

test.beforeEach(async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser project only');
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

test('one list with words; needs you first; the navigator folds to its rail and comes back', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/#/agents');
  await expect(rows(page)).toHaveCount(3, { timeout: 20_000 });
  // A status word on every row, never a bare dot.
  for (const t of TITLES) await expect(page.getByTestId(`agents-status-${ids[t]}`)).toHaveText(/\S/);
  // Folded: the expanded navigator is gone while Agents is open.
  await expect(page.locator('.navigator')).toHaveCount(0);
  // The picker already scopes the list to this workspace: no row repeats it (review 2, N1).
  await expect(rows(page).locator('.tr-proj')).toHaveCount(0);

  // A session that needs you rises to the top and says so (not the one on
  // screen: arrival opened the latest, and a raise you are watching is seen).
  await page.evaluate(async (id) => {
    const path = '/src/lib/stores/workspace.svelte.ts';
    const { ws } = await import(/* @vite-ignore */ path);
    ws.markNeedsYou(id);
  }, ids.Pirlo);
  await expect(rows(page).first()).toContainText('Pirlo');
  await expect(page.getByTestId(`agents-status-${ids.Pirlo}`)).toHaveText('Needs you');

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
  async function allWorkspaces() {
    await show.click();
    await page.getByRole('menuitemcheckbox', { name: 'All workspaces' }).click();
  }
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
  await page.getByTestId('agents-select-toggle').click();
  await page.getByLabel('Select Pirlo').check();
  await page.getByLabel('Select Seedorf').check();
  // The selection bar replaces the pane header: count · Archive · ⋯ (Tile, Delete…) · Done.
  const tools = page.getByTestId('agents-select-tools');
  const selectionCount = tools.getByText('2 sessions selected', { exact: true });
  await expect(selectionCount).toBeVisible();
  const count = (await selectionCount.boundingBox())!;
  const archive = (await page.getByTestId('agents-archive-selected').boundingBox())!;
  expect(count.x + count.width).toBeLessThanOrEqual(archive.x + 0.5);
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

  // The pane header: "Sessions N · ⋯"; ⋯ starts with Hide Sessions ⌘B.
  const inbox = page.getByTestId('agents-inbox');
  await expect(inbox.locator('.side-pane-head .sph-title')).toHaveText('Sessions');
  await expect(inbox.locator('.side-pane-head .sph-count')).toHaveText('3');
  await page.getByTestId('agents-inbox-more').click();
  // …then the pane's own: no-workspace session, Usage (the footer meter hides without numbers), workspaces.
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
  // (A focused terminal keeps ⌘B for itself: lib/keys.ts.)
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
  await page.goto('/#/agents');
  await expect(rows(page)).toHaveCount(3, { timeout: 20_000 });
  await page.waitForLoadState('networkidle');
  await page.waitForTimeout(3_000); // ui-guards: allow — the first visit's idle-time reads land
  await go('git');
  await expect(page.locator('.navigator')).toBeVisible({ timeout: 15_000 });
  await page.waitForLoadState('networkidle');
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
  const create = page.getByRole('button', { name: /^New session/ });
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
// thread makes its row say Approval (threadNav `threadClass`, one derivation).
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
    await expect(page.getByTestId(`agents-status-${asking}`)).toHaveText('Approval');
    await expect(page.getByTestId(`agents-status-${carded}`)).toHaveText('Approval');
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
test('working sessions stay in the one list, needs you first', async ({ page }) => {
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
  await expect(rows(page).first()).toContainText('Pirlo');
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
    await page.getByTestId('agents-sort-toggle').click();
    await page.getByRole('menuitemcheckbox', { name: 'All workspaces' }).click();
    const row = page.getByTestId(`agents-row-${id}`);
    await row.click();
    await expect(page.getByTestId(`thread-pane-${id}`)).toBeVisible();
    await expect(page.getByTestId('agents-current-ws')).toContainText('Second thread workspace');
    await expect.poll(() => page.evaluate(() => location.hash)).toBe(`#/agents/${id}`);
    await row.click({ modifiers: ['ControlOrMeta'] });
    await expect.poll(() => page.evaluate(() => location.hash)).toBe(`#/threads/${id}`);
  } finally {
    await ctx.post(`${base}/api/v1/runtime-sessions/${id}/close`);
  }
});
