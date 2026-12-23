import { expect, test, type Locator, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { mockDbRoutes, seedMockDbConnection } from './db-mock';
import { apiCtx, seedGitRepo, seedWorkspace } from './seed';
import { createProject, openProject, report, saveReport } from './securityReviewFixture';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block' });
test.setTimeout(90_000);
test.beforeEach(async ({ page }, info) => {
  test.skip(!['desktop-webkit', 'desktop-browser'].includes(info.project.name), 'desktop browsers');
  await taskTheme(page);
  page.on('pageerror', error => { throw error; });
});

async function boot(page: Page, workspace: string) {
  await page.addInitScript(id => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_rail_expanded', '0');
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_git_auto_fetch', JSON.stringify({ enabled: false }));
  }, workspace);
}

// Include the next painted frame. Log wall time, payload size and actual
// first/last visible row values separately from assertions on mounted rows.
async function sample(action: string, start: number, total: number, bytes: number, rows: Locator) {
  // Resize and late metadata both replace virtual cells. Resolve the locator
  // *after* painting, then sample the same live DOM synchronously.
  await rows.page().evaluate(() => new Promise<void>(resolve =>
    requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
  const read = () => rows.evaluateAll(items => {
    // The grid can replace its cells between finding them and measuring them.
    if (items.length && !items.some(item => item.isConnected)) return null;
    const visible = items.filter(item => {
      const box = item.getBoundingClientRect();
      if (!box.height || !box.width || box.top >= innerHeight || box.bottom <= 0) return false;
      const header = item.closest('.grid')?.querySelector('thead th');
      if (header && box.bottom <= header.getBoundingClientRect().bottom) return false;
      for (let p = item.parentElement; p; p = p.parentElement) {
        if (!/(auto|scroll|hidden)/.test(getComputedStyle(p).overflowY)) continue;
        const parent = p.getBoundingClientRect();
        if (box.top >= parent.bottom || box.bottom <= parent.top) return false;
      }
      return true;
    });
    const label = (el?: Element) => el?.textContent?.trim().replace(/\s+/g, ' ').slice(0, 50);
    return { mounted: items.length, visible: visible.length, first: label(visible[0]), last: label(visible.at(-1)) };
  });
  let result = await read();
  while (!result) result = await read();
  console.log('large-view', JSON.stringify({ action, total, bytes, ms: Math.round(performance.now() - start), ...result }));
  expect(result.visible).toBeGreaterThan(0);
  return result;
}

test('folder End reaches the final directory and Cancel aborts a delayed browse', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const ws = await seedWorkspace(ctx, base);
  await ctx.dispose();
  await boot(page, ws);
  const path = '/large-fixture';
  const total = 30_000;
  const entries = Array.from({ length: total }, (_, i) => {
    const name = 'Folder' + String(i).padStart(5, '0');
    return { name, path: path + '/' + name, is_dir: true, is_git_repo: false };
  });
  const body = JSON.stringify({ path, parent: '/', is_git_repo: false, entries });
  let release!: () => void;
  const held = new Promise<void>(resolve => { release = resolve; });
  let delay = false;
  await page.route('**/api/v1/fs/browse?*', async route => {
    if (delay) await held;
    await route.fulfill({ body, contentType: 'application/json' }).catch(() => {});
  });
  await page.goto('/#/agents');
  await page.getByTitle('New session', { exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'New session', exact: true });
  await dialog.getByTestId('ns-options').click();
  await dialog.locator('#ns-cwd').fill(path);
  const browse = dialog.getByRole('button', { name: 'Browse…' }).first();
  const picker = page.getByRole('dialog', { name: 'Choose working folder' });
  const grid = picker.getByRole('grid');
  await browse.click();
  await expect(grid).toHaveAttribute('aria-rowcount', String(total));
  // The cursor remains here while the virtual window moves underneath it.
  const preview = picker.locator('.selected-name');
  await grid.getByText('Folder00003', { exact: true }).hover();
  await expect(preview).toHaveText('Folder00003');
  const t = performance.now();
  await grid.press('End');
  await expect(grid.getByText('Folder29999', { exact: true })).toBeInViewport();
  const m = await sample('folder-end', t, total, Buffer.byteLength(body), picker.locator('.row-wrap'));
  expect(m.mounted).toBeLessThan(80);
  await taskEvidence(page, 'folder-end');
  await expect(preview).toHaveText('Folder29999');
  await grid.press('ArrowRight');
  await grid.press('Enter');
  await expect(dialog.locator('#ns-cwd')).toHaveValue(path + '/Folder29999');
  delay = true;
  try {
    // WebKit can defer 'requestfailed' until the mock route releases. Measure
    // rejection of the real fetch in the page while the response is still held.
    await page.evaluate(() => {
      const fetch = window.fetch.bind(window);
      window.fetch = async (input, init) => {
        try { return await fetch(input, init); }
        catch (error) {
          const url = input instanceof Request ? input.url : String(input);
          if (url.includes('/fs/browse?') && error instanceof DOMException && error.name === 'AbortError') {
            document.documentElement.dataset.browseAborted = 'yes';
          }
          throw error;
        }
      };
    });
    const request = page.waitForRequest('**/api/v1/fs/browse?*');
    await browse.click();
    await request;
    const since = performance.now();
    await picker.getByRole('button', { name: 'Cancel', exact: true }).click();
    await expect(page.locator('html')).toHaveAttribute('data-browse-aborted', 'yes');
    await expect(picker).toHaveCount(0);
    await expect(dialog.locator('#ns-cwd')).toHaveValue(path + '/Folder29999');
    console.log('large-view', JSON.stringify({ action: 'folder-cancel', ms: Math.round(performance.now() - since), aborted: true }));
  } finally { release(); }
});

test('the last multiline cell copies completely and a hidden column survives reopening', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const ws = await seedWorkspace(ctx, base);
  const name = 'Fixture orders ' + ws.slice(-8);
  const id = await seedMockDbConnection(ctx, base, ws, name);
  await ctx.dispose();
  await boot(page, ws);
  await mockDbRoutes(page, id, { objectDelay: 600 });
  await page.addInitScript(() => {
    Object.defineProperty(navigator, 'clipboard', { value: {
      writeText: async (text: string) => Object.assign(window, { copiedFixture: text }),
    } });
  });
  const total = 100_000;
  const final = 'A sample document with a line break.\n'.repeat(6000) + 'last paragraph 東京';
  const body = JSON.stringify({
    columns: [{ name: 'id', type_hint: 'INT' }, { name: 'status', type_hint: 'TEXT' }, { name: 'notes', type_hint: 'TEXT' }],
    rows: Array.from({ length: total }, (_, i) => [i + 1, 'Complete', i === total - 1 ? final : 'Order ' + (i + 1)]),
    stats: { duration_ms: 1, row_count: total }, truncated: false,
  });
  const stmt = 'SELECT * FROM shop.orders LIMIT 100000';
  const calls: string[] = [];
  await page.route(`**/connections/${id}/db/query`, route => {
    calls.push(route.request().postDataJSON().statement);
    return route.fulfill({ body, contentType: 'application/json' });
  });
  await page.goto('/#/database');
  await page.locator('.conn-list .tr-title', { hasText: name }).dblclick();
  const editor = page.locator('.qe-edit .cm-content');
  await editor.click();
  await page.keyboard.press('ControlOrMeta+A');
  await page.keyboard.insertText(stmt);
  const run = page.locator('.btn.small.primary', { hasText: 'Run' }).first();
  await run.click();
  const first = page.locator('.grid tbody td[data-r="0"][data-p="0"]');
  await first.click();
  const start = performance.now();
  await page.keyboard.press('ControlOrMeta+End');
  const last = page.locator('.grid tbody td[data-r="99999"][data-p="2"]');
  await expect(last).toBeInViewport();
  const rows = page.locator('.grid tbody td[data-p="0"]');
  const m = await sample('grid-end', start, total, Buffer.byteLength(body), rows);
  expect(m.mounted).toBeLessThan(150);
  expect(m.last).toBe('100000');
  const resize = performance.now();
  await page.setViewportSize({ width: 1024, height: 720 });
  await expect(last).toBeInViewport({ ratio: 0.9 });
  const resized = await sample('grid-resized', resize, total, Buffer.byteLength(body), rows);
  expect(resized.last).toBe('100000');
  await taskEvidence(page, 'grid-end');
  const before = performance.now();
  // Dispatch the shortcut directly to keep native clipboard access out.
  await page.locator('.grid-scroll').dispatchEvent('keydown', { key: 'c', code: 'KeyC', ctrlKey: true });
  await expect.poll(() => page.evaluate(() => (window as Window & { copiedFixture?: string }).copiedFixture === undefined)).toBe(false);
  expect(await page.evaluate(value => (window as Window & { copiedFixture?: string }).copiedFixture === value, final)).toBe(true);
  console.log('large-view', JSON.stringify({ action: 'copy-multiline', bytes: Buffer.byteLength(final), ms: Math.round(performance.now() - before) }));
  // Resizing after intentionally scrolling away must not drag the cursor back.
  const frame = page.locator('.grid-scroll');
  const scroll = performance.now();
  await frame.evaluate(el => { el.scrollTop = 0; });
  await expect(first).toBeInViewport();
  await expect(last).toHaveCount(0);
  await page.setViewportSize({ width: 1024, height: 690 });
  const manual = await sample('grid-scroll-away', scroll, total, Buffer.byteLength(body), rows);
  expect(manual.first).toBe('1');
  await expect(last).toHaveCount(0);
  const status = page.locator('.grid thead th').filter({ hasText: /status/ });
  await status.click({ button: 'right' });
  await page.getByRole('menuitem', { name: 'Hide column' }).click();
  await expect(status).toHaveCount(0);
  const savedColumns = () => page.evaluate(connection => {
    const layouts: [string, { hidden?: string[] }][] = JSON.parse(localStorage.getItem('otto.db.gridLayout') ?? '[]');
    return layouts.find(([key]) => key === 'table:' + connection + '\u0001shop.orders')?.[1].hidden;
  }, id);
  await expect.poll(savedColumns).toEqual(['status']);
  const reopened = performance.now();
  await page.reload();
  await expect(editor).toContainText(stmt);
  expect(await savedColumns()).toEqual(['status']);
  expect(calls).toHaveLength(1);
  await run.click();
  await expect(first).toBeVisible();
  await expect(status).toHaveCount(0);
  await expect(page.locator('.grid thead .th-name', { hasText: /^notes$/ })).toBeVisible();
  expect(calls).toHaveLength(2);
  await sample('grid-reopen', reopened, total, Buffer.byteLength(body), rows);
  await taskEvidence(page, 'grid-reopened');
});

test('saved report pages incrementally and locates the last group', async ({ page }) => {
  const total = 10_000;
  const { ctx, base } = await apiCtx();
  const name = 'Review fixture';
  const project = await createProject(ctx, base, name, total);
  const payload = report(total);
  const bytes = Buffer.byteLength(JSON.stringify(payload));
  await saveReport(ctx, project, payload);
  await ctx.dispose();
  await openProject(page, project, name);
  const panel = page.getByTestId('ide-security-page');
  const rows = panel.getByTestId('security-finding-group');
  await page.getByRole('button', { name: 'Security', exact: true }).click();
  await expect(rows).toHaveCount(100, { timeout: 30_000 });
  const t = performance.now();
  await panel.getByRole('button', { name: /Show more findings/ }).click();
  await expect(rows).toHaveCount(200);
  await sample('report-page', t, total, bytes, rows);
  const filtered = performance.now();
  await panel.getByRole('searchbox', { name: 'Search findings' }).fill('sample-10000');
  await expect(rows).toHaveCount(1);
  await expect(rows).toContainText('sample-10000');
  await sample('report-last', filtered, total, bytes, rows);
  await taskEvidence(page, 'report-last');
});

test('a large one-file diff opens in stages and scrolls through the last line', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const ws = await seedWorkspace(ctx, base);
  const { repoId, dir } = await seedGitRepo(ctx, base, ws);
  await ctx.dispose();
  await boot(page, ws);
  const total = 12_000;
  const path = 'daily.txt';
  const text = Array.from({ length: total }, (_, i) => 'Daily row ' + String(i + 1).padStart(5, '0')).join('\n') + '\n';
  writeFileSync(join(dir, path), text);
  execFileSync('git', ['-C', dir, 'add', path]);
  await page.goto(`/#/git/${repoId}/changes`);
  const panel = page.locator('.wp-diff');
  const rows = panel.locator('.diff-body .vrow');
  const load = panel.getByRole('button', { name: 'Load anyway' });
  await expect(panel.locator('.dfile-head')).toBeVisible();
  if (!await load.isVisible()) await panel.locator('.dfile-head').click();
  await expect(load.or(rows.first())).toBeVisible();
  if (await load.isVisible()) await load.click();
  await expect(rows.first()).toBeVisible();
  // Measuring the first virtual rows can adjust the scroll anchor after
  // the initial jump. Respect the rendered bottom before clicking the cap.
  const bottom = async () => panel.locator('.diff-body').evaluate(async body => {
    let p = body.parentElement;
    while (p && !(/(auto|scroll)/.test(getComputedStyle(p).overflowY) && p.scrollHeight > p.clientHeight + 1)) p = p.parentElement;
    if (!p) return false;
    p.scrollTop = p.scrollHeight;
    await new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    return p.scrollTop + p.clientHeight >= p.scrollHeight - 1;
  });
  const paging = performance.now();
  const more = panel.getByRole('button', { name: /Show [\d,]+ more lines/ });
  await expect.poll(async () => await bottom() && await more.isVisible()).toBe(true);
  await expect(more).toBeInViewport();
  await more.click({ timeout: 5000 });
  const end = panel.getByText('Daily row 12000', { exact: false }).last();
  await expect.poll(async () => await bottom() && await end.isVisible()).toBe(true);
  await expect(end).toBeInViewport();
  const m = await sample('diff-last', paging, total, Buffer.byteLength(text), rows);
  expect(m.mounted).toBeLessThan(300);
  await taskEvidence(page, 'diff-last');
});
