import { test, expect } from '@playwright/test';
import { apiCtx, seedWorkspace, seedDockerConnection } from './seed';
import { expectFullyInViewport, openPage, pickDbMenuItem } from './helpers';

// ─────────────────────────────────────────────────────────────────────────────
// DB Explorer — query-workspace real estate + object search.
//
//   • ⌘B hides the tables pane and restores it ("Show Tables" in the page
//     header while it is hidden, so it is never unrecoverable),
//   • the editor keeps a per-tab height instead of one shared value,
//   • the search scope picker exists and a scoped catalog lookup finds a table
//     inside a schema that was never expanded — the exact case the old
//     client-side filter could not do,
//   • the tree's option row stays inside the viewport.
//
// Desktop-browser only; skips when the Docker MySQL is down (matching the other
// db-* specs — see docs: the dev stack runs MySQL on 13306).
// ─────────────────────────────────────────────────────────────────────────────

let workspaceId = '';
let mysqlConn: string | null = null;

test.describe.configure({ mode: 'serial' });

test.beforeAll(async () => {
  test.setTimeout(120_000);
  const { ctx, base } = await apiCtx();
  workspaceId = await seedWorkspace(ctx, base);
  try {
    mysqlConn = await seedDockerConnection(ctx, base, workspaceId, 'mysql');
  } catch {
    mysqlConn = null;
  }
  await ctx.dispose().catch(() => {});
});

test.beforeEach(async ({ page }) => {
  test.skip(!mysqlConn, 'Docker MySQL (127.0.0.1:13306) is not up');
  await page.addInitScript(
    ({ wsId }) => {
      localStorage.setItem('otto_workspace', wsId);
      localStorage.setItem('otto_rail_expanded', '0');
      // Both are sticky preferences — start from a known state.
      localStorage.setItem('otto.pane.database.list.hidden', '0');
      localStorage.setItem('db.showCounts', '0');
    },
    { wsId: workspaceId },
  );
});

async function openWorkbench(page: import('@playwright/test').Page): Promise<void> {
  await openPage(page, 'database');
  await page.locator(`.conn-row[data-connection-id="${mysqlConn}"] .tr-title`).dblclick();
  await expect(page.locator('.schema-tree')).toBeVisible({ timeout: 30_000 });
}

test('⌘B hides the tables pane and Show Tables in the header brings it back', async ({ page }) => {
  await openWorkbench(page);
  const side = page.getByTestId('db-side');
  await expect(side).toBeVisible();
  const header = page.getByTestId('page-header');
  const show = header.getByRole('button', { name: 'Show Tables', exact: true });
  // Open, the pane's own views are the way in; its ⋯ hides it (⌘B).
  await expect(show).toHaveCount(0);

  // ⌘B works with the query editor focused too (the shell's chord).
  await page.locator('.qe-edit .cm-content').click();
  await page.keyboard.press('Meta+b');
  await expect(side).toBeHidden();
  // "Show Tables" stays reachable, so a hidden pane can always be brought back.
  await expectFullyInViewport(page, show, 'show-tables toggle');

  // Restoring works from the header button as well as the chord.
  await show.click();
  await expect(page.locator('.schema-tree')).toBeVisible();
  await expect(show).toHaveCount(0);
  // The pane's ⋯ hides it too (Hide Tables · ⌘B), and the choice survives a reload.
  await page.getByTestId('db-side-more').click();
  await page.getByRole('menuitem', { name: /^Hide Tables/ }).click();
  await expect(side).toBeHidden();
  await page.reload();
  await expect(show).toBeVisible({ timeout: 30_000 });
  await show.click();
  await expect(page.locator('.schema-tree')).toBeVisible();
});

test('the editor keeps its own height per query tab', async ({ page }) => {
  await openWorkbench(page);
  const editor = page.locator('.qe-edit');
  await expect(editor).toBeVisible();
  // The results, and the splitter above them, appear with the first run.
  await expect(page.locator('.qe-splitter')).toBeHidden();
  await editor.locator('.cm-content').click();
  await page.keyboard.insertText('SELECT 1');
  await page.keyboard.press('ControlOrMeta+Enter');
  await expect(page.locator('.qe-splitter')).toBeVisible();
  const first = (await editor.boundingBox())!.height;

  // Drag the splitter up to shrink this tab's editor.
  const splitter = page.locator('.qe-splitter');
  const sb = (await splitter.boundingBox())!;
  await page.mouse.move(sb.x + sb.width / 2, sb.y + sb.height / 2);
  await page.mouse.down();
  await page.mouse.move(sb.x + sb.width / 2, sb.y - 120, { steps: 8 });
  await page.mouse.up();
  const shrunk = (await editor.boundingBox())!.height;
  expect(shrunk).toBeLessThan(first);

  // A new tab must NOT inherit this tab's hand-set height as its own state:
  // switching back has to restore what we dragged to.
  await page.keyboard.press('Alt+Meta+t');
  await page.keyboard.press('Alt+Meta+ArrowLeft');
  await expect.poll(async () => (await editor.boundingBox())!.height).toBeCloseTo(shrunk, -1);
});

test('scoped search finds a table without expanding its schema', async ({ page }) => {
  await openWorkbench(page);

  // Scope lives in the search box's options menu (no second row).
  await page.getByTestId('schema-tree-options').click();
  await page.getByRole('menuitemcheckbox', { name: 'Search all schemas' }).click();

  // `shopdb` is the seeded Docker database; nothing has been expanded yet, so
  // this can only succeed via the server-side catalog lookup.
  await page.locator('.tree-search-input').fill('order');
  await expect(page.locator('.hit').first()).toBeVisible({ timeout: 20_000 });
  const hits = page.locator('.hit');
  expect(await hits.count()).toBeGreaterThan(0);
  await expect(hits.first()).toContainText(/order/i);
  // Every hit is labelled with its schema so same-named tables are tellable apart.
  await expect(page.locator('.hit-schema').first()).not.toBeEmpty();

  // Clearing returns the browsable tree.
  await page.getByRole('button', { name: 'Clear filter', exact: true }).click();
  await expect(page.locator('.hit')).toHaveCount(0);
});

test('the tree options menu stays inside the viewport', async ({ page }) => {
  await openWorkbench(page);
  await page.getByTestId('schema-tree-options').click();
  const menu = page.locator('.ctx-menu');
  await expect(menu).toBeVisible();
  await expectFullyInViewport(page, menu, 'schema tree options menu');
});

test('api: search-objects is scoped, capped and honest about cost', async () => {
  test.skip(!mysqlConn, 'Docker MySQL is not up');
  const { ctx, base } = await apiCtx();
  const url = `${base}/api/v1/connections/${mysqlConn}/db/search-objects`;

  const all = await (await ctx.post(url, { data: { q: 'a', scope: 'all' } })).json();
  expect(all.supported).toBe(true);
  expect(Array.isArray(all.hits)).toBe(true);
  // System catalogs must never leak into results.
  for (const h of all.hits) {
    expect(['information_schema', 'performance_schema', 'mysql', 'sys']).not.toContain(h.schema);
    expect(h.path).toContain(`db:${h.schema}`);
  }

  // A blank needle returns nothing rather than dumping the whole catalog.
  const blank = await (await ctx.post(url, { data: { q: '  ', scope: 'all' } })).json();
  expect(blank.hits).toHaveLength(0);

  // The cap is honored and reports itself.
  const capped = await (await ctx.post(url, { data: { q: 'a', scope: 'all', limit: 1 } })).json();
  expect(capped.hits.length).toBeLessThanOrEqual(1);
  await ctx.dispose();
});
