// A growing text box (`textarea.grow`) and the mouse. In a column form
// (`.field`) a hand drag used to write an inline height the layout ignored: the
// utility `.grow` gave it a flex basis of 0. Real pointer drags on the corner,
// in Chromium and in WebKit (Otto's own engine).
import { expect, test, type Locator, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';

const height = async (l: Locator) => (await l.boundingBox())!.height;
const width = async (l: Locator) => (await l.boundingBox())!.width;

/** Drag the resize corner by `dy`, the way a hand does. */
async function drag(page: Page, box: Locator, dy: number): Promise<void> {
  await box.scrollIntoViewIfNeeded();
  const b = (await box.boundingBox())!;
  const x = b.x + b.width - 5;
  const y = b.y + b.height - 5;
  await page.mouse.move(x, y);
  await page.mouse.down();
  await page.mouse.move(x, y + dy / 2, { steps: 5 });
  await page.mouse.move(x, y + dy, { steps: 5 });
  await page.mouse.up();
}

let workspace = '';

test.beforeEach(async ({ page }) => {
  const { ctx, base } = await apiCtx();
  workspace = await seedWorkspace(ctx, base);
  await ctx.dispose();
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_rail_expanded', '0');
  }, workspace);
  await page.setViewportSize({ width: 1280, height: 900 });
});

test('a connection string box grows with its text, then follows a drag both ways', async ({ page }) => {
  // One saved row, so the header's kind menu is there whatever other specs left
  // on the shared daemon (an empty library opens the form directly).
  await page.route('**/workspaces/*/connections', (route) => route.request().method() === 'GET'
    ? route.fulfill({ json: [{ id: 'resize-example', workspace_id: workspace, name: 'Resize example', kind: 'mysql',
      params: { host: 'resize.invalid' }, environment: 'dev', read_only: true, section_id: null }] })
    : route.fallback());
  await page.goto('/#/connections');
  await expect(page.locator('.conn-row', { hasText: 'Resize example' })).toBeVisible();
  await page.getByRole('button', { name: /New connection/ }).first().click();
  await page.getByRole('menuitem', { name: /^Database…/ }).click();
  const dialog = page.getByRole('dialog');
  await dialog.getByRole('button', { name: 'MongoDB', exact: true }).click();
  const box = dialog.getByLabel('Connection string', { exact: false }).and(page.locator('textarea.grow'));
  await expect(box).toBeVisible();

  const empty = await height(box);
  // One line that wraps: this field drops line breaks.
  await box.fill(`mongodb://${Array.from({ length: 16 }, (_, i) => `replica-${i}.example.com:27017`).join(',')}/orders`);
  const grown = await height(box);
  expect(grown).toBeGreaterThan(empty + 20);

  // The dialog is centred, so it moves as the box grows. Chromium adds the
  // pointer's travel, WebKit keeps the corner under the pointer (a bit more).
  await drag(page, box, 120);
  const bigger = await height(box);
  expect(bigger - grown).toBeGreaterThanOrEqual(110);
  expect(bigger - grown).toBeLessThanOrEqual(200);
  // Smaller than it opened, too: the row floor ends with the first drag.
  await drag(page, box, -(bigger - empty + 25));
  expect(await height(box)).toBeLessThan(empty - 10);
});

test('a drag passes the row cap but not the window, and a row keeps its width', async ({ page }) => {
  await page.goto('/#/connections');
  await expect(page.getByRole('button', { name: /New connection/ }).first()).toBeVisible();
  // The three row shapes in use: a plain row (Personal Agents rooms), a row
  // whose component sets flex: 1 (a workflow step's message), and a wrapping
  // one with its own basis (a Flow check's note).
  await page.evaluate(() => {
    const host = document.createElement('div');
    host.id = 'grow-rows';
    host.style.cssText = 'position:fixed;inset:10px auto auto 10px;width:600px;z-index:99999;background:var(--bg);display:grid;gap:8px';
    const row = (id: string, wrap: string, own: string) => `<div style="display:flex;gap:8px;align-items:flex-end;${wrap}">
      <textarea class="grow input ${id}" data-testid="${id}" style="--min-rows: 2; --max-rows: 4"></textarea>
      <button class="btn" style="width:90px">Send</button></div><style>${own}</style>`;
    host.innerHTML = row('row-plain', '', '')
      + row('row-one', '', 'textarea.row-one { flex: 1; }')
      + row('row-wrap', 'flex-wrap:wrap', 'textarea.row-wrap.grow { flex: 1 1 200px; }');
    document.body.append(host);
  });
  for (const id of ['row-wrap', 'row-one', 'row-plain']) {
    const box = page.getByTestId(id);
    expect(await width(box), id).toBeCloseTo(600 - 90 - 8, 0);
    const before = await height(box);
    await drag(page, box, 150); // past the four-row cap
    expect(Math.abs((await height(box)) - (before + 150)), id).toBeLessThanOrEqual(6);
    expect(await width(box), `${id} after the drag`).toBeCloseTo(600 - 90 - 8, 0);
    await box.evaluate((el: HTMLElement) => { el.style.height = '3000px'; });
    expect(await height(box), id).toBeLessThanOrEqual(900 * 0.8 + 1);
    await box.evaluate((el: HTMLElement) => { el.style.height = ''; });
  }
});
