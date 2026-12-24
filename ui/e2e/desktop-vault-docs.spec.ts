import { expect, test } from '@playwright/test';
import { readFileSync, existsSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { apiCtx, seedWorkspace, seedVaultDir } from './seed';
import { expectNoHorizontalOverflow, openPage } from './helpers';

// Vault v3 (the docs home) — desktop vertical, against the ISOLATED daemon and
// a REAL on-disk markdown bundle: register → tree → open note (reading view,
// wikilinks, tags) → backlinks → edit + autosave → the find field (titles, FTS +
// operators, kept as a list) → rename rewrites links ON DISK → trash → OKF validation.
// The API half runs first (serial) so UI failures don't mask engine failures.

let workspaceId = '';
let vaultId = 0;
let vaultDir = '';

test.describe.configure({ mode: 'serial' });

test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  workspaceId = await seedWorkspace(ctx, base);
  const seeded = await seedVaultDir(ctx, base, workspaceId);
  vaultId = seeded.vaultId;
  vaultDir = seeded.dir;
  await ctx.dispose();
});

test.beforeEach(async ({ page }) => {
  await page.addInitScript(
    ({ wsId, vId }) => {
      localStorage.setItem('otto_workspace', wsId);
      localStorage.setItem(`otto_vault_last:${wsId}`, String(vId));
      localStorage.setItem('otto_rail_expanded', '0');
    },
    { wsId: workspaceId, vId: vaultId },
  );
});

// ---------------------------------------------------------------------------
// API vertical
// ---------------------------------------------------------------------------

test('api: index, links, backlinks, search, switcher, okf', async () => {
  const { ctx, base } = await apiCtx();
  const v1 = `${base}/api/v1/workspaces/${workspaceId}/vault/vaults/${vaultId}`;

  // Note read: meta + resolved outgoing links.
  const note = await (await ctx.get(`${v1}/note?path=services%2Fauth-api.md`)).json();
  expect(note.meta.okf_type).toBe('Service');
  expect(note.meta.tags).toContain('jwt');
  expect(note.meta.aliases).toContain('The Auth Service');
  const targets = note.outgoing.map((l: { dst_path: string | null }) => l.dst_path);
  expect(targets).toContain('services/orders-api.md');
  expect(targets).toContain('runbooks/deploy.md');
  expect(targets).toContain(null); // [[Missing Note]] stays unresolved (legal)

  // Backlinks with context.
  const bl = await (await ctx.get(`${v1}/backlinks?path=services%2Forders-api.md`)).json();
  expect(bl.map((b: { path: string }) => b.path)).toContain('services/auth-api.md');

  // FTS search + operator filter.
  const hits = await (
    await ctx.post(`${v1}/search`, { data: { query: 'charging customer card' } })
  ).json();
  expect(hits[0].path).toBe('services/orders-api.md');
  const tagged = await (await ctx.post(`${v1}/search`, { data: { query: 'tag:oncall' } })).json();
  expect(tagged).toHaveLength(1);
  expect(tagged[0].path).toBe('runbooks/deploy.md');

  // Switcher matches aliases.
  const sw = await (await ctx.get(`${v1}/switcher?q=the%20auth%20service`)).json();
  expect(sw.some((h: { alias: string | null }) => h.alias === 'The Auth Service')).toBe(true);

  // Graph: compact arrays, valid edge indices, ghost for the broken link.
  const g = await (await ctx.get(`${v1}/graph?ghosts=true&tags=true`)).json();
  expect(g.paths.length).toBeGreaterThanOrEqual(3);
  expect(g.edges.length % 2).toBe(0);
  expect(Math.max(...g.edges)).toBeLessThan(g.paths.length);
  expect(g.flags.some((f: number) => f & 1)).toBe(true); // ghost

  // OKF: conformant fixture, broken-link warning present.
  const rep = await (await ctx.post(`${v1}/okf/validate`, { data: {} })).json();
  expect(rep.conformant).toBe(true);
  expect(rep.warnings.some((w: { rule: string }) => w.rule === 'W2')).toBe(true);

  await ctx.dispose();
});

test('api: write, conflict, rename rewrites links on disk, trash', async () => {
  const { ctx, base } = await apiCtx();
  const v1 = `${base}/api/v1/workspaces/${workspaceId}/vault/vaults/${vaultId}`;

  // Create (if_hash "" = must-not-exist) — parent folder auto-created.
  const meta = await (
    await ctx.put(`${v1}/note`, {
      data: {
        path: 'notes/from api.md',
        content: '---\ntype: Reference\ntitle: From API\ndescription: Written over HTTP.\n---\n\nSee [[auth-api]].\n',
        if_hash: '',
      },
    })
  ).json();
  expect(meta.title).toBe('From API');
  expect(existsSync(join(vaultDir, 'notes/from api.md'))).toBe(true);

  // Stale hash → 409.
  const conflict = await ctx.put(`${v1}/note`, {
    data: { path: 'notes/from api.md', content: 'clobber', if_hash: 'deadbeef' },
  });
  expect(conflict.status()).toBe(409);

  // Rename target file → the three referencing notes are rewritten ON DISK.
  const ren = await (
    await ctx.post(`${v1}/rename`, {
      data: { from: 'services/auth-api.md', to: 'services/identity-api.md' },
    })
  ).json();
  expect(ren.links_updated).toBeGreaterThanOrEqual(3);
  expect(readFileSync(join(vaultDir, 'services/orders-api.md'), 'utf8')).toContain(
    'identity-api.md',
  );
  expect(readFileSync(join(vaultDir, 'runbooks/deploy.md'), 'utf8')).toContain(
    '[[identity-api]]',
  );
  // Rename back so the UI half sees the original names.
  await ctx.post(`${v1}/rename`, {
    data: { from: 'services/identity-api.md', to: 'services/auth-api.md' },
  });

  // Trash: file moves under .trash/, never deleted.
  const del = await ctx.delete(`${v1}/note?path=notes%2Ffrom%20api.md`);
  expect(del.status()).toBe(204);
  expect(existsSync(join(vaultDir, 'notes/from api.md'))).toBe(false);
  expect(existsSync(join(vaultDir, '.trash/notes/from api.md'))).toBe(true);

  await ctx.dispose();
});

// ---------------------------------------------------------------------------
// UI vertical
// ---------------------------------------------------------------------------

test('ui: tree, reading view, wikilink nav, backlinks, reading stats', async ({ page }) => {
  await openPage(page, 'vault');
  await expectNoHorizontalOverflow(page);

  // Tree shows folders + reserved index.md; open a note through it.
  const tree = page.locator('.tree');
  await expect(tree.getByText('services', { exact: true })).toBeVisible({ timeout: 15_000 });
  await tree.getByText('services', { exact: true }).click();
  await tree.getByText('auth-api', { exact: true }).click();

  // Reading view: rendered heading + tag chip + resolved and unresolved links.
  const read = page.locator('.read');
  await expect(read.getByRole('heading', { name: 'Overview' })).toBeVisible();
  await expect(read.locator('span.tag', { hasText: '#jwt' })).toBeVisible();
  await expect(read.locator('a.internal-link.unresolved')).toHaveCount(1);

  // The end of the note says where it lives and how long it is.
  await expect(page.locator('.note-view .read-stats')).toHaveAttribute('title', /\d+ words.*\d+ chars/);

  // Wikilink navigation → deploy runbook opens, backlinks list the linker.
  await read.locator('a.internal-link', { hasText: 'the deploy runbook' }).click();
  await expect(page.getByRole('navigation', { name: 'Note path' })).toHaveAttribute('title', 'runbooks/deploy.md');
  await page.getByRole('button', { name: 'More note actions' }).click();
  await page.getByRole('menuitem', { name: /^Backlinks\b/ }).click();
  await expect(page.locator('.right .item .t', { hasText: 'Auth API' })).toBeVisible();
});

test('ui: Note details is the Vault\'s Detail pane, closed until asked; the choice is remembered', async ({ page }) => {
  await page.addInitScript(() => {
    if (sessionStorage.getItem('nd-seeded')) return;
    sessionStorage.setItem('nd-seeded', '1');
    localStorage.setItem('otto_right_open', '0');
    localStorage.setItem('otto_right_tab', 'git');
    localStorage.removeItem('otto_vault_right_open');
    // A toolbar pinned before the page changed still has its toggle.
    localStorage.setItem('otto.pagePrefs', JSON.stringify({ vault: { actions: ['new-note', 'right-panel'] } }));
  });
  await openPage(page, 'vault');
  // The previous test left auth-api open; the view is restored with it.
  await expect(page.locator('.read')).toBeVisible({ timeout: 15_000 });
  const toggle = page.getByTestId('vault-details-toggle');
  const pane = page.getByTestId('vault-details');
  await expect(toggle).toHaveAttribute('aria-pressed', 'false');
  await expect(pane).toHaveCount(0);
  await toggle.click();
  await expect(toggle).toHaveAttribute('aria-pressed', 'true');
  await expect(pane.getByRole('tab', { name: 'Details', exact: true })).toHaveAttribute('aria-selected', 'true');
  await expect(pane.locator('.right')).toContainText('Backlinks');
  // The Detail pane is the page's own: the shell Side panel stays as it was.
  expect(await page.evaluate(() => [localStorage.getItem('otto_right_open'), localStorage.getItem('otto_right_tab')])).toEqual(['0', 'git']);
  await openPage(page, 'home');
  await expect(page.locator('.rpanel')).toHaveCount(0);
  // Back in the Vault the details show again; hiding them is remembered.
  await openPage(page, 'vault');
  await expect(toggle).toHaveAttribute('aria-pressed', 'true');
  await toggle.click();
  await expect(pane).toHaveCount(0);
  expect(await page.evaluate(() => localStorage.getItem('otto_vault_right_open'))).toBe('0');
  await page.reload();
  await expect(page.locator('.read')).toBeVisible({ timeout: 15_000 });
  await expect(toggle).toHaveAttribute('aria-pressed', 'false');
  await expect(pane).toHaveCount(0);
  // The toggle brings them back (and remembers that); the pane's Close hides them.
  await toggle.click();
  await expect(pane.getByRole('tab', { name: 'Details', exact: true })).toHaveAttribute('aria-selected', 'true');
  expect(await page.evaluate(() => localStorage.getItem('otto_vault_right_open'))).toBe('1');
  await pane.getByRole('button', { name: 'Close Note details' }).click();
  await expect(pane).toHaveCount(0);
  await toggle.click();
});

test('ui: edit + autosave persists to disk', async ({ page }) => {
  await openPage(page, 'vault');
  const tree = page.locator('.tree');
  await tree.getByText('runbooks', { exact: true }).click();
  await tree.getByText('deploy', { exact: true }).click();

  // Switch to edit mode and type at the end of the doc.
  await page.getByTestId('vault-view-mode').getByRole('button', { name: 'Edit', exact: true }).click();
  const editor = page.locator('.cm-content');
  await expect(editor).toBeVisible();
  await editor.click();
  await page.keyboard.press(process.platform === 'darwin' ? 'Meta+ArrowDown' : 'Control+End');
  await page.keyboard.type('\nAutosaved line from e2e.');
  // Autosave debounce is 800ms; wait for the save to land on disk.
  await expect
    .poll(() => readFileSync(join(vaultDir, 'runbooks/deploy.md'), 'utf8'), { timeout: 10_000 })
    .toContain('Autosaved line from e2e.');
});

test('ui: find field, results kept as a list, tags panel, titles by alias', async ({ page }) => {
  await openPage(page, 'vault');

  // Search with FTS from the one find field, then keep the results as a list.
  const views = page.getByRole('tablist', { name: 'Vault views' });
  await expect(views.getByRole('tab', { name: 'Search' })).toHaveCount(0);
  await page.getByRole('button', { name: 'Find a note or search text' }).click();
  const find = page.getByRole('dialog', { name: 'Find a note or search text' });
  await find.getByRole('combobox').fill('charging customer');
  await expect(find.locator('.text-hit .t', { hasText: 'Orders API' })).toBeVisible();
  await find.getByRole('button', { name: 'Keep as a list' }).click();
  await expect(find).toHaveCount(0);
  await expect(views.getByRole('tab', { name: 'Search' })).toHaveAttribute('aria-selected', 'true');
  const query = page.getByRole('combobox', { name: 'Search this vault' });
  await expect(query).toHaveValue('charging customer');
  await expect(page.locator('.hit .t', { hasText: 'Orders API' })).toBeVisible();
  await page.locator('.hit .t', { hasText: 'Orders API' }).click();
  await expect(page.locator('.crumbs')).toContainText('orders-api');

  // Tags panel → tag click runs a tag: search.
  await views.getByRole('tab', { name: 'Tags' }).click();
  const tag = page.getByTestId('vault-tag-row').filter({ hasText: '#oncall' });
  await expect(tag).toBeVisible();
  await tag.locator('.side-row-main').click();
  await expect(query).toHaveValue('tag:oncall');

  // The same field finds a note by its alias.
  await page.keyboard.press(process.platform === 'darwin' ? 'Meta+o' : 'Control+o');
  const sw = find.getByRole('combobox');
  await sw.fill('the auth service');
  await expect(page.locator('.hit .via', { hasText: 'Auth API' }).first()).toBeVisible();
  await page.keyboard.press('Enter');
  await expect(page.locator('.crumbs')).toContainText('auth-api');
});

test('ui: OpenAPI viewer resolves $ref parameters; multi-d2 notes render every diagram', async ({
  page,
}) => {
  await openPage(page, 'vault');
  const tree = page.locator('.tree');

  // Structured OpenAPI view: the $ref'd brand_id parameter resolves into a
  // real row (name/in/req) instead of blank cells with the ref tail as type.
  await tree.getByText('services', { exact: true }).click();
  await tree.getByText('api-openapi.yaml', { exact: true }).click();
  const op = page.locator('.oas details.op', { hasText: '/login/{brand_id}/player' });
  await op.locator('summary').click();
  const row = op.locator('tbody tr', { hasText: 'brand_id' });
  await expect(row).toBeVisible();
  await expect(row).toContainText('path');
  await expect(row).toContainText('Yes');

  // Both d2 fences in one note render to SVG — concurrent renders used to
  // cross-wire the worker bridge ("[object Object]" / stuck raw source).
  await tree.getByText('runbooks', { exact: true }).click();
  await tree.getByText('data-model', { exact: true }).click();
  const blocks = page.locator('.read div.diagram-block');
  await expect(blocks).toHaveCount(2);
  // d2 output nests an inner <svg> — assert on the outermost one.
  await expect(blocks.nth(0).locator('svg').first()).toBeVisible({ timeout: 30_000 });
  await expect(blocks.nth(1).locator('svg').first()).toBeVisible({ timeout: 30_000 });
  await expect(page.locator('.read')).not.toContainText('[object Object]');
});

// Large text files (past the rich-view budget) must render in the virtualized
// plain-text viewer — not the old "File is too large to display" dead end —
// with pretty-print as an opt-in click for JSON.
test('ui: large minified json renders virtualized, pretty-print opt-in', async ({ page }) => {
  // ~2.6 MB on ONE line — past RICH_TEXT_MAX and the worst case for row chunking.
  const big =
    '{"items":[' +
    Array.from({ length: 80_000 }, (_, i) => `{"id":${i},"name":"item-${i}"}`).join(',') +
    ']}';
  writeFileSync(join(vaultDir, 'services', 'manifest.json'), big);

  await openPage(page, 'vault');
  const tree = page.locator('.tree');
  await expect(tree.getByText('services', { exact: true })).toBeVisible({ timeout: 15_000 });
  await tree.getByText('services', { exact: true }).click();
  await tree.getByText('manifest.json', { exact: true }).click();

  // Plain view, not the size error; rows are bounded-width chunks.
  await expect(page.locator('.big-bar')).toContainText('Large file', { timeout: 15_000 });
  await expect(page.locator('.file-view')).not.toContainText('too large to display');
  await expect(page.locator('.big-ln').first()).toBeVisible();

  // Opt-in pretty-print reflows the single line into an indented document.
  await page.getByRole('button', { name: 'Pretty-print JSON' }).click();
  await expect(page.locator('.big-ln').first()).toHaveText('{', { timeout: 30_000 });
});

test('ui: OKF panel validates and reports', async ({ page }) => {
  await openPage(page, 'vault');
  const tree = page.locator('.tree');
  await tree.getByText('services', { exact: true }).click();
  await tree.getByText('auth-api', { exact: true }).click();

  // The vault switcher shows whether OKF is enabled. Validation is in Note details.
  await page.getByTestId('page-header').getByTitle(/ — switch vault$/).click();
  await expect(page.getByRole('menuitemcheckbox', { name: 'OKF mode (validation + templates)', exact: true })).toHaveAttribute('aria-checked', 'true');
  await page.keyboard.press('Escape');
  await page.getByRole('button', { name: 'More note actions' }).click();
  await page.getByRole('menuitemcheckbox', { name: /^Note details/ }).click();
  await page.getByTestId('vault-details').getByRole('button', { name: /^OKF\b/ }).click();
  await page.locator('.okf-actions').getByRole('button', { name: 'Validate', exact: true }).click();
  // The conformance tick is an icon now, not a ✓ glyph in the text.
  await expect(page.locator('.right .none.ok')).toContainText('OKF conformant (');
  // Broken-link warning surfaces as W2.
  await expect(page.locator('.finding.warn .t', { hasText: 'W2' }).first()).toBeVisible();
});
