import { test, expect, type Locator } from '@playwright/test';
import { mkdirSync } from 'node:fs';
import { apiCtx, tempDir } from './seed';
import { expectFullyInViewport, openPage } from './helpers';

// A capped filterable menu (the shared ContextMenu's `maxVisible`) ends its
// list with a "Show all N · type to narrow" row. Pressing it (click or Enter)
// expands every row in place, inside the same menu: clamped into the window,
// scrolling on its own, every row reachable by scroll and by keyboard, the fixed
// actions still there. Reopening starts capped again. Exercised on the
// workspace switcher with more workspaces than fit the 800 px window.
// OTTO_E2E_SHOTS=<dir> keeps light/dark screenshots.

const SHOTS = process.env.OTTO_E2E_SHOTS;
const RUN = Math.random().toString(36).slice(2, 7);
const COUNT = 40; // 40 × 26 px rows overflow the 800 px viewport
const names = Array.from({ length: COUNT }, (_, i) => `ShowAll ${RUN} ${String(i).padStart(2, '0')}`);
test.describe.configure({ mode: 'serial' });

test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  for (const name of names) {
    const r = await ctx.post(`${base}/api/v1/workspaces`, { data: { name, root_path: tempDir('otto-e2e-showall-') } });
    expect(r.ok(), `create workspace → ${r.status()}`).toBeTruthy();
  }
  await ctx.dispose();
});

async function shoot(page: import('@playwright/test').Page, name: string): Promise<void> {
  if (!SHOTS) return;
  mkdirSync(SHOTS, { recursive: true });
  for (const scheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    await page.screenshot({ path: `${SHOTS}/switcher-${name}-${scheme}.png`, animations: 'disabled' });
  }
  await page.emulateMedia({ colorScheme: 'light' });
}

/** The focused element is a row of `menu` and lies inside the menu's box. */
async function focusedRowInView(menu: Locator): Promise<string> {
  return menu.evaluate((m) => {
    const a = document.activeElement as HTMLElement | null;
    if (!a || !m.contains(a)) return '';
    const r = a.getBoundingClientRect();
    const b = m.getBoundingClientRect();
    return r.top >= b.top - 1 && r.bottom <= b.bottom + 1 ? (a.querySelector('.ctx-label')?.textContent ?? '') : `OUT:${a.textContent}`;
  });
}

test('workspace switcher: Show all expands the capped list in place', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'the expanded Navigator is the desktop surface');
  test.setTimeout(120_000);
  await page.addInitScript(() => {
    localStorage.setItem('otto_rail_expanded', '1');
    localStorage.setItem('otto_agents_fold_nav', '0');
    localStorage.setItem('otto_theme', 'native');
  });
  await openPage(page, 'agents');
  const sw = page.getByTestId('nav-ws-switcher');
  await expect(sw).toBeVisible({ timeout: 15_000 });

  const menu = page.locator('.ctx-menu');
  const more = menu.locator('.ctx-more');
  await sw.click();
  await expect(menu).toBeVisible();

  // Capped: 12 workspace rows, then the "Show all N" row, then the fixed actions.
  await expect(more).toBeVisible();
  await expect(more.locator('.ctx-label')).toHaveText(/^Show all \d+$/);
  await expect(more).toContainText('type to narrow');
  const total = Number((await more.locator('.ctx-label').textContent())!.replace(/\D/g, ''));
  expect(total).toBeGreaterThanOrEqual(COUNT);
  await expect(menu.getByRole('menuitem', { name: 'Add workspace…' })).toBeVisible();
  await expectFullyInViewport(page, menu, 'capped switcher');
  await shoot(page, 'truncated');

  // A hidden workspace is already searchable.
  const search = menu.locator('.ctx-search-input');
  await search.fill(names[COUNT - 1]);
  await expect(menu.getByRole('menuitemcheckbox', { name: names[COUNT - 1] })).toBeVisible();
  await search.fill('');
  await expect(more).toBeVisible();

  // Keyboard: arrow down to the Show all row and press Enter.
  await search.focus();
  for (let i = 0; i < 40 && !(await more.evaluate((el) => el === document.activeElement)); i++) await page.keyboard.press('ArrowDown');
  await expect(more).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(more).toHaveCount(0);
  await expect(menu).toBeVisible(); // stayed open
  // Focus landed on the first row that was hidden.
  expect(await focusedRowInView(menu)).not.toBe('');

  // Clamped, scrolling inside itself.
  await expectFullyInViewport(page, menu, 'expanded switcher');
  expect(await menu.evaluate((m) => m.scrollHeight > m.clientHeight)).toBe(true);
  await expect(menu.locator('.ctx-item[role="menuitemcheckbox"]')).toHaveCount(total);
  await shoot(page, 'expanded');

  // Every seeded workspace is reachable by keyboard (each focused row scrolled
  // into view), and so are the fixed actions after the list.
  await page.keyboard.press('Home');
  const seen = new Set<string>();
  for (let i = 0; i < total + 10; i++) {
    const label = await focusedRowInView(menu);
    expect(label, 'focused row is inside the menu box').not.toMatch(/^OUT:/);
    seen.add(label);
    await page.keyboard.press('ArrowDown');
  }
  for (const n of names) expect(seen.has(n), `${n} reachable by keyboard`).toBe(true);
  expect(seen.has('Removed workspaces…')).toBe(true);

  // …and by scrolling.
  await menu.evaluate((m) => (m.scrollTop = 0));
  for (const n of names) {
    const row = menu.getByRole('menuitemcheckbox', { name: n });
    await row.scrollIntoViewIfNeeded();
    await expect(row).toBeInViewport();
  }
  await expectFullyInViewport(page, menu, 'expanded switcher after scrolling');

  // The filter still narrows across all rows; reopening starts capped again.
  await search.fill(names[7]);
  await expect(menu.getByRole('menuitemcheckbox')).toHaveCount(1);
  await page.keyboard.press('Escape');
  await expect(menu).toHaveCount(0);
  await sw.click();
  await expect(more).toBeVisible();
});
