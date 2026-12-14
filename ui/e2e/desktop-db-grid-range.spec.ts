import { test, expect, type Page, type TestInfo } from '@playwright/test';
import { taskEvidence, taskTheme } from './task-evidence';
import { expectFullyInViewport } from './helpers';
import { holdResponse } from './controlled-transport';
import { apiCtx, seedWorkspace } from './seed';
import { mockDbRoutes, seedMockDbConnection, type MockOptions } from './db-mock';

// Grid keyboard and layout features over mocked engine routes (no Docker):
// range selection + ⌘C as TSV (C-193, C-187), type-to-edit (C-262), Tab
// across cells (C-188) and hidden columns remembered per table (C-189).
test.use({ serviceWorkers: 'block' });

async function openGrid(
  page: Page, statement: string, info: { project: { name: string } },
  options: MockOptions = {}, beforeQuery?: (connId: string) => Promise<void>,
): Promise<string> {
  test.skip(!['desktop-browser', 'desktop-webkit'].includes(info.project.name), 'desktop browsers');
  const { ctx, base } = await apiCtx();
  const workspaceId = await seedWorkspace(ctx, base);
  const name = `grid-range-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;
  const connId = await seedMockDbConnection(ctx, base, workspaceId, name);
  await ctx.dispose();
  await mockDbRoutes(page, connId, options);
  await page.addInitScript(id => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_rail_expanded', '0');
  }, workspaceId);
  await page.goto('/#/database');
  await page.locator('.conn-list .tr-title', { hasText: name }).dblclick();
  await beforeQuery?.(connId);
  await run(page, statement);
  return connId;
}

async function run(page: Page, statement: string): Promise<void> {
  const editor = page.locator('.qe-edit .cm-content');
  await expect(editor).toBeVisible();
  await editor.click();
  await page.keyboard.press('ControlOrMeta+A');
  await page.keyboard.insertText(statement);
  await page.locator('.btn.small.primary', { hasText: 'Run' }).first().click();
  await expect(page.locator('.grid tbody td[data-p]').first()).toBeVisible();
}

const cell = (page: Page, r: number, p: number) => page.locator(`.grid tbody td[data-r="${r}"][data-p="${p}"]`);

test('Shift+arrows select a range that ⌘C copies as TSV', async ({ page, context }, info) => {
  if (info.project.name === 'desktop-browser') {
    await context.grantPermissions(['clipboard-read', 'clipboard-write']);
  } else if (info.project.name === 'desktop-webkit') {
    // WebKit has no Playwright clipboard permission. Exercise the same
    // keyboard path and capture the actual text passed to writeText.
    await page.addInitScript(() => {
      let copied = '';
      Object.defineProperty(navigator, 'clipboard', { configurable: true, value: {
        writeText: async (value: string) => { copied = value; },
        readText: async () => copied,
      } });
    });
  }
  await openGrid(page, 'SELECT * FROM shop.orders LIMIT 6', info);
  await cell(page, 0, 1).click();
  for (let i = 0; i < 3; i++) await page.keyboard.press('Shift+ArrowDown');
  await page.keyboard.press('Shift+ArrowRight');
  await expect(page.locator('.grid tbody td[aria-selected="true"]')).toHaveCount(8);
  await page.keyboard.press('ControlOrMeta+C');
  await expect.poll(() => page.evaluate(() => navigator.clipboard.readText()))
    .toBe('14\tshipped\n27\tpending\n40\trefunded\n53\tcancelled');
  await page.keyboard.press('Escape');
  await expect(page.locator('.grid tbody td[aria-selected="true"]')).toHaveCount(0);
});

test('a printable key starts an edit and Tab commits and moves to the next cell', async ({ page }, info) => {
  await openGrid(page, 'SELECT * FROM shop.orders LIMIT 6', info);
  const input = page.locator('.grid .cell-input');
  // The key column is read-only: typing does nothing there.
  await cell(page, 0, 0).click();
  await page.keyboard.press('7');
  await expect(input).toHaveCount(0);
  await cell(page, 0, 1).click();
  await page.keyboard.press('7');
  await expect(input).toHaveValue('7');
  await input.press('Tab');
  await expect(page.locator('.grid tbody td[data-p="2"] .cell-input')).toBeVisible();
  await expect(page.locator('.grid .cell.dirty')).toHaveCount(1);
  await input.press('Escape');
  // Past the last column the next row's first editable cell opens (id is the key).
  await cell(page, 0, 11).click();
  await page.keyboard.press('x');
  await input.press('Tab');
  await expect(page.locator('.grid tbody tr', { has: page.locator('td[data-r="1"]') }).locator('td[data-p="1"] .cell-input')).toBeVisible();
  await expect(page.locator('.grid .cell.dirty')).toHaveCount(2);
  await input.press('Escape');
  await expect(page.getByTestId('pending-edits-bar')).toBeVisible();
});

test('a hidden column stays hidden when the table is opened again', async ({ page }, info) => {
  await verifyHiddenColumn(page, info, 'before reload');
});

test('a hidden column stays hidden while the reopened table waits for editability', async ({ page }, info) => {
  await verifyHiddenColumn(page, info, 'before hide');
});

test('a hidden column and its query survive a connection list refresh during reload', async ({ page }, info) => {
  await taskTheme(page);
  const statement = 'SELECT * FROM shop.orders LIMIT 5';
  const seen: string[] = [];
  const library = page.waitForResponse('**/workspaces/*/connections');
  const id = await openGrid(page, statement, info, { seen });
  const response = await library;
  const path = response.url();
  const workspace = new URL(path).pathname.split('/').at(-2);
  const rows = (await response.json()).filter((row: { id: string }) => row.id === id);
  expect(rows).toHaveLength(1);
  const target = new RegExp(`#/database/${id}$`);
  await expect(page).toHaveURL(target);
  const notes = page.locator('.grid thead th', { has: page.locator('.th-name', { hasText: /^notes$/ }) });
  await notes.click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Hide column' }).click();
  await expect(notes).toHaveCount(0);

  // Both replies contain the requested profile. The discarded first read
  // must not let an empty cache send the workbench back to Connections.
  let changed: (() => void) | undefined;
  await page.routeWebSocket('**/ws/events*', socket => {
    changed = () => socket.send(JSON.stringify({ type: 'connections_changed', workspace_id: workspace }));
  });
  const refresh = await holdResponse(page, { path, scope: 'refresh' });
  const initial = await holdResponse(page, { path, scope: 'initial read' });
  const sections = page.waitForResponse('**/workspaces/*/connection-sections');
  await page.reload();
  await initial.pending;
  await (await sections).finished();
  await expect.poll(() => !!changed).toBe(true);
  changed!();
  await refresh.pending;
  const first = page.waitForResponse(path);
  await initial.release(rows);
  await (await first).finished();
  await page.evaluate(() => new Promise<void>(done => requestAnimationFrame(() => requestAnimationFrame(() => done()))));
  await refresh.release(rows);
  await expect(page.locator('.qe-edit .cm-content')).toContainText(statement);
  await expect(page).toHaveURL(target);
  expect(seen).toHaveLength(1);
  await page.locator('.btn.small.primary', { hasText: 'Run' }).first().click();
  await expect(page.locator('.grid thead .th-name', { hasText: /^status$/ })).toBeVisible();
  await expect(cell(page, 0, 2)).toHaveClass(/editable/);
  await expect(notes).toHaveCount(0);
  expect(seen).toHaveLength(2);
  expect(seen[1]).toBe(seen[0]);
  await taskEvidence(page, 'hidden-after-list-refresh');
});

test('a hidden column survives immediate reload with editability still pending', async ({ page }, info) => {
  await verifyHiddenColumn(page, info, 'after reload');
});

test('a hidden column survives a pending resize save and reload', async ({ page }, info) => {
  await verifyHiddenColumn(page, info, 'pending resize');
});

async function verifyHiddenColumn(page: Page, info: TestInfo, timing: 'before hide' | 'before reload' | 'after reload' | 'pending resize') {
  const statement = 'SELECT * FROM shop.orders LIMIT 5';
  const seen: string[] = [];
  await taskTheme(page);
  const resizing = timing === 'pending resize';
  if (resizing) await page.clock.install();
  let held = false;
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  const holdProbe = (id: string) => page.route(`**/connections/${id}/db/object`, async route => {
    held = true;
    await gate;
    await route.fallback();
  }, { times: 1 });
  try {
    const connId = await test.step('Open orders on a fresh connection and run the query', async () =>
      openGrid(page, statement, info, { seen, queryDelay: timing === 'before reload' ? 120 : 0 }, async id => {
        if (timing === 'before reload' || timing === 'after reload') await holdProbe(id);
      }));
    const saved = () => page.evaluate(id => {
      type Layout = { hidden?: string[]; widths?: Record<string, number>; order?: string[] };
      const layouts: [string, Layout][] = JSON.parse(localStorage.getItem('otto.db.gridLayout') ?? '[]');
      return layouts.find(([key]) => key === 'table:' + id + '\u0001shop.orders')?.[1];
    }, connId);
    const notes = page.locator('.grid thead th', { has: page.locator('.th-name', { hasText: /^notes$/ }) });
    const status = page.locator('.grid thead th', { has: page.locator('.th-name', { hasText: /^status$/ }) });
    const width = () => status.evaluate(el => parseFloat((el as HTMLElement).style.width));
    const hidden = page.getByRole('button', { name: /^\d+ hidden columns?$/ });
    await expect(hidden).toHaveCount(0);
    let resizedWidth: number | undefined;
    if (resizing) {
      resizedWidth = await test.step('Drag the status column wider and leave its save pending', async () => {
        await expect(cell(page, 0, 2)).toHaveClass(/editable/);
        await page.clock.pauseAt(new Date(Date.now() + 1000));
        const initial = await width();
        const grip = status.locator('.th-resize');
        await grip.hover();
        const rect = await grip.boundingBox();
        if (!rect) throw new Error('Missing status resize handle');
        await page.mouse.down();
        await page.mouse.move(rect.x + rect.width / 2 + 72, rect.y + rect.height / 2, { steps: 4 });
        await page.mouse.up();
        const resized = await width();
        expect(resized).toBeGreaterThan(initial);
        expect((await saved())?.widths?.status).toBeUndefined();
        return resized;
      });
    } else if (timing === 'before hide') {
      await test.step('Let the first query become editable before hiding notes', async () => {
        await expect(cell(page, 0, 2)).toHaveClass(/editable/);
      });
    } else {
      await test.step('Confirm editability is still pending', async () => {
        await expect.poll(() => held).toBe(true);
        await expect(cell(page, 0, 2)).not.toHaveClass(/editable/);
      });
    }
    const menuFrameMs = 32;
    await test.step('Hide notes from the header menu', async () => {
      await expect(notes).toHaveCount(1);
      await notes.click({ button: 'right' });
      if (resizing) {
        // ContextMenu positions itself on a frame once its stylesheet is ready.
        await expect(page.locator('.ctx-menu')).toHaveCSS('position', 'fixed');
        await page.clock.runFor(menuFrameMs);
      }
      await page.getByRole('menuitem', { name: 'Hide column' }).click();
      await expect(notes).toHaveCount(0);
      await expect(hidden).toHaveText('1 hidden column');
    });
    await test.step('Verify notes persisted on this connection before reload', async () => {
      await expect.poll(async () => (await saved())?.hidden).toEqual(['notes']);
    });
    if (resizedWidth !== undefined) {
      await test.step('Check the pending width save merges with hidden columns at 300 ms', async () => {
        await page.clock.runFor(299 - menuFrameMs);
        const pending = await saved();
        expect(pending?.hidden).toEqual(['notes']);
        expect(pending?.widths?.status).toBeUndefined();
        await page.clock.runFor(1);
        expect(await saved()).toMatchObject({ hidden: ['notes'], widths: { status: resizedWidth } });
        await page.clock.resume();
      });
    } else if (timing === 'before reload') {
      await test.step('Release editability and verify it preserves the hidden column', async () => {
        release();
        await expect(cell(page, 0, 2)).toHaveClass(/editable/);
        await expect(notes).toHaveCount(0);
        expect((await saved())?.hidden).toEqual(['notes']);
      });
    }
    await test.step('Reload the same connection and wait for the query editor to mount', async () => {
      await page.reload();
      if (timing === 'after reload') release();
      await expect(page).toHaveURL(new RegExp(`#/database/${connId}$`));
      await expect(page.getByRole('tab', { name: 'Query', exact: true, selected: true })).toBeVisible();
      await expect(page.locator('.qe-edit .cm-content')).toBeVisible();
    });
    await test.step('Verify the restored query and stored layout before running again', async () => {
      await expect(page.locator('.qe-edit .cm-content')).toContainText(statement);
      expect(seen).toHaveLength(1);
      expect((await saved())?.hidden).toEqual(['notes']);
      if (resizing) expect((await saved())?.widths?.status).toBe(resizedWidth);
    });
    await test.step('Run the same query again and wait for the grid', async () => {
      // Without this gate both layout assertions can run after the second probe.
      if (timing === 'before hide') await holdProbe(connId);
      await page.locator('.btn.small.primary', { hasText: 'Run' }).first().click();
      await expect(status.locator('.th-name')).toBeVisible();
      await expect(page.locator('.grid tbody td[data-p]').first()).toBeVisible();
      expect(seen).toHaveLength(2);
      expect(seen[1]).toBe(seen[0]);
    });
    await test.step('Verify the restored layout before and after editability', async () => {
      if (timing === 'before hide') {
        await expect.poll(() => held).toBe(true);
        await expect(cell(page, 0, 2)).toHaveText('shipped');
        await expect(cell(page, 0, 2)).not.toHaveClass(/editable/);
      }
      await expect(notes).toHaveCount(0);
      if (timing === 'before hide') {
        await expect(hidden).toHaveText('1 hidden column');
        await taskEvidence(page, 'hidden-reopened-pending');
        release();
      }
      await expect(cell(page, 0, 2)).toHaveClass(/editable/);
      await expect(notes).toHaveCount(0);
      expect((await saved())?.hidden).toEqual(['notes']);
      if (resizing) {
        expect((await saved())?.widths?.status).toBe(resizedWidth);
        expect(await width()).toBe(resizedWidth);
      }
      await taskEvidence(page, resizing ? 'hidden-resized' : timing === 'after reload' ? 'hidden-immediate' : 'hidden-reopened');
    });
    await test.step('Restore from the hidden count without resetting widths or rerunning SQL', async () => {
      // Hiding saves synchronously. Wait for GridView's separate debounced
      // order, pins and widths so we compare two complete layouts.
      await expect.poll(async () => (await saved())?.order).toContain('notes');
      const before = await saved();
      await expect(hidden).toHaveAccessibleName('1 hidden column');
      await expect(hidden).toHaveAttribute('aria-haspopup', 'menu');
      await expectFullyInViewport(page, hidden, 'Hidden column count');
      await hidden.press('Enter');
      const chooser = page.getByRole('group', { name: 'Filter and options' });
      await expectFullyInViewport(page, chooser, 'Columns chooser');
      const column = (name: string) => chooser.getByRole('menuitemcheckbox', { name, exact: true });
      await expect(column('notes')).toHaveAttribute('aria-checked', 'false');
      if (resizing) {
        await expect(column('currency')).toHaveAttribute('aria-checked', 'true');
        await column('currency').click();
        await expect(hidden).toHaveText('2 hidden columns');
        await hidden.click();
        await expect(column('currency')).toHaveAttribute('aria-checked', 'false');
        await expect(column('notes')).toHaveAttribute('aria-checked', 'false');
        await taskEvidence(page, 'hidden-chooser');
      }
      await chooser.getByRole('menuitem', { name: 'Show all columns', exact: true }).click();
      await expect(hidden).toHaveCount(0);
      await expect(notes).toHaveCount(1);
      await expect.poll(saved).toEqual({ ...before, hidden: [] });
      if (resizing) expect(await width()).toBe(resizedWidth);
      expect(seen).toHaveLength(2);
    });
  } finally { release(); }
}

test('late orders metadata cannot hide the same column on customers in the same query tab', async ({ page }, info) => {
  const orders = 'SELECT * FROM shop.orders LIMIT 5';
  const customers = 'SELECT * FROM shop.customers LIMIT 5';
  const seen: string[] = [];
  let release!: () => void;
  let held = false;
  const gate = new Promise<void>(resolve => { release = resolve; });
  try {
    await taskTheme(page);
    const connId = await openGrid(page, orders, info, { seen }, async id => {
      await page.route(`**/connections/${id}/db/object`, async route => {
        if (!held && route.request().postDataJSON().path === 'db:shop/table:orders') {
          held = true;
          await gate;
        }
        await route.fallback();
      });
    });
    const hidden = (table: string) => page.evaluate(({ connId, table }) => {
      const layouts: [string, { hidden?: string[] }][] = JSON.parse(localStorage.getItem('otto.db.gridLayout') ?? '[]');
      return layouts.find(([k]) => k === 'table:' + connId + '\u0001shop.' + table)?.[1].hidden ?? [];
    }, { connId, table });
    const header = (name: string) => page.locator('.grid thead').getByText(name, { exact: true });
    const count = page.getByRole('button', { name: '1 hidden column', exact: true });
    await expect.poll(() => held).toBe(true);
    // Both tables have created_at. A tab-only key would hide it on both.
    await header('created_at').click({ button: 'right' });
    await page.getByRole('menuitem', { name: 'Hide column', exact: true }).click();
    await expect(count).toBeVisible();
    expect(await hidden('orders')).toEqual(['created_at']);
    await run(page, customers);
    const checkCustomers = async () => {
      await expect(header('email')).toBeVisible();
      await expect(header('created_at')).toBeVisible();
      await expect(count).toHaveCount(0);
      await expect(cell(page, 0, 1)).toHaveClass(/editable/);
      expect(await hidden('customers')).toEqual([]);
      expect(await hidden('orders')).toEqual(['created_at']);
    };
    await checkCustomers();
    const delivered = page.waitForResponse(r => r.url().endsWith('/db/object') && r.request().postDataJSON().path === 'db:shop/table:orders');
    release();
    expect(await (await delivered).finished()).toBeNull();
    await checkCustomers();
    await taskEvidence(page, 'customers-after-orders');
    await page.reload();
    await expect(page.locator('.qe-edit .cm-content')).toContainText(customers);
    expect(seen).toHaveLength(2);
    await run(page, orders);
    await expect(header('status')).toBeVisible();
    await expect(header('created_at')).toHaveCount(0);
    await expect(count).toBeVisible();
    expect(seen).toHaveLength(3);
    expect(seen[2]).toBe(seen[0]);
  } finally { release(); }
});

test('late editability metadata keeps the focused cell named and reachable from the grid', async ({ page }, info) => {
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  try {
    await openGrid(page, 'SELECT * FROM shop.orders LIMIT 5', info, {}, async connId => {
      await page.route(`**/connections/${connId}/db/object`, async route => {
        await gate;
        await route.fallback();
      });
    });
    const grid = page.getByRole('group', { name: /^Results grid/ });
    const status = cell(page, 0, 2);
    await cell(page, 0, 1).click();
    await page.keyboard.press('ArrowRight');
    await expect(grid).toBeFocused();
    await expect(status).toHaveAccessibleName('status: shipped');
    const id = await status.getAttribute('id');
    expect(id).toBeTruthy();
    await expect(grid).toHaveAttribute('aria-activedescendant', id!);
    await expect(status).not.toHaveClass(/editable/);

    release();
    await expect(status).toHaveClass(/editable/);
    await expect(grid).toBeFocused();
    await expect(grid).toHaveAttribute('aria-activedescendant', id!);
    await expect(status).toHaveId(id!);
    await expect(status).toHaveAccessibleName('status: shipped');
    await page.keyboard.press('ArrowRight');
    await expect(cell(page, 0, 3)).toHaveId(id!);
    await expect(status).not.toHaveId(id!);
  } finally {
    release();
  }
});
