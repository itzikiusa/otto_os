import { expect, test } from '@playwright/test';
import { realpathSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { apiCtx, seedWorkspace, tempDir } from './seed';
import { mockDbRoutes, seedMockDbConnection } from './db-mock';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';

test.use({ serviceWorkers: 'block' });

const shared = 'DEMO-462';
const files = Array.from({ length: 17 }, (_, i) => ({
  kind: 'ide', uid: 'file-' + i, root: '/Example', file: '/Example/Sample ' + i + '.ts', project: null,
  line: i + 1, col: 1, label: 'Sample ' + i + '.ts',
}));
const links = [
  { kind: 'product', id: 'story-1', uid: 'story', label: shared + ' · Review changes' },
  { kind: 'git', uid: 'pr', path: '/Example', repo: 'repo-1', tab: 'pr', ref: '42', label: 'Catalog · PR #42' },
  { kind: 'ci', uid: 'ci', controller: 'ctrl', job: 'test', number: 72, label: 'Catalog build #72' },
  { kind: 'database', uid: 'db', id: 'report', connection: 'local', environment: 'dev', label: 'Invoice totals · Dev' },
  { kind: 'api', id: 'request', uid: 'api', label: 'Fetch catalog' },
  { kind: 'agents', id: 'session', uid: 'session', label: 'Draft catalog changes' },
  ...files,
];
const tasks = [
  { id: 'a', name: 'Catalog', links },
  { id: 'b', name: 'Duplicate links', links: [{ ...links[0], uid: 'sameStory' }, { ...links[1], uid: 'samePr' }] },
  { id: 'c', name: 'Unrelated', links: [{ kind: 'product', id: 'story-2', uid: 'other', label: shared + '0 · Unrelated issue' }] },
];

for (const sheet of [false, true]) {
  test('artifact search groups connected items once and ignores late workspace replies ' + (sheet ? 'in sheet' : 'in bar'), async ({ page }, info) => {
    test.setTimeout(60_000);
    const { ctx, base } = await apiCtx();
    const workspace = await seedWorkspace(ctx, base, 'Example');
    const other = await seedWorkspace(ctx, base, 'Another workspace');
    const user = (await (await ctx.get(base + '/api/v1/auth/me')).json()).user.id;
    await ctx.dispose();
    await page.addInitScript(({ workspace, user, sheet, tasks }) => {
      localStorage.setItem('otto_workspace', workspace);
      localStorage.setItem('otto_scheme', sheet ? 'dark' : 'light');
      localStorage.setItem('otto_bar_pref', sheet ? 'hidden' : 'auto');
      localStorage.setItem('otto_firstrun_dismissed', '1');
      localStorage.setItem('otto_orch_fallback', '0');
      localStorage.setItem('otto.tasks.v1.' + JSON.stringify([user, workspace]), JSON.stringify(tasks));
    }, { workspace, user, sheet, tasks });
    const calls: string[] = [];
    const mutations: string[] = [];
    const errors: string[] = [];
    page.on('pageerror', e => errors.push(e.message));
    page.on('request', req => {
      if (req.method() !== 'GET' && /\/(prs|builds|jenkins|api-client|db|orchestrate|agent-run)\b/.test(req.url())) mutations.push(req.method());
    });
    let release!: () => void;
    const waiting = new Promise<void>(r => { release = r; });
    let finished = false;
    const hit = (kind: string, id: string, title: string, subtitle = '') => ({ kind, id, title, subtitle, actions: ['open'] });
    const note = hit('vault_note', '1:overview.md', 'Notes for ' + shared);
    await page.route('**/workspaces/*/search?*', async route => {
      const url = new URL(route.request().url());
      const q = url.searchParams.get('q')!;
      calls.push(q);
      if (url.pathname.includes('/' + other + '/')) return route.fulfill({ json: [hit('story', 'new', 'Another workspace result')] });
      if (q === 'delayedexample') {
        await waiting;
        await route.fulfill({ json: [hit('story', 'old', 'Prior workspace result')] });
        finished = true;
        return;
      }
      await route.fulfill({ json: [
        note, note, hit('story', 'story-1', shared + ' · Review changes'),
        hit('story', 'story-2', shared + '0 · Unrelated issue'),
        hit('memory', 'context', 'Decision for ' + shared),
        { ...hit('api_request', 'request', 'Fetch catalog'), actions: ['open', 'rerun', 'send-to-agent'] },
        hit('api_request', 'other', 'Catalog preview', 'GET https://example.invalid/?privatePreview=sample'),
      ] });
    });
    await page.goto('/#/home');
    await expect(page.locator('h1').first()).toBeVisible({ timeout: 25_000 });
    const search = page.getByRole('combobox', { name: sheet ? 'Search commands' : 'Ask Otto or search commands', exact: true });
    const list = page.locator(sheet ? '#pal-listbox' : '#fb-listbox');
    const status = page.locator(sheet ? '#pal-status' : '.search-status');
    const capture = async (name: string) => {
      const panel = sheet ? page.locator('.palette') : page.getByTestId('floating-bar').locator('.surface');
      await expectFullyInViewport(page, panel);
      await expectNoHorizontalOverflow(page);
      if (process.env.OTTO_PALETTE_SCREENSHOTS) {
        await panel.screenshot({ path: info.outputPath(name + '.png'), animations: 'disabled', scale: 'css' });
      }
    };
    await page.keyboard.press('Meta+k');
    await expect(search).toBeFocused();
    await search.fill(shared);
    const more = status.getByRole('button', { name: /More matches/ });
    await expect(more).toBeVisible();
    await expect(list).toContainText('Notes for ' + shared);
    await expect(more).toBeInViewport({ ratio: 0.99 });
    for (const l of links.slice(0, 6)) await expect(list).toContainText(l.label);
    await capture('connected');
    for (let i = 0; i < 3 && await more.count(); i++) {
      if (i === 0) {
        await more.focus();
        await more.press('Enter');
      } else await more.click();
      await expect(search).toBeFocused();
    }
    await expect(more).toHaveCount(0);
    await expect(list.locator('[data-cmd^="task."]')).toHaveCount(links.length);
    for (const l of links) await expect(list.getByRole('option').filter({ hasText: l.label })).toHaveCount(1);
    await expect(list).not.toContainText('Unrelated issue');
    await expect(list).not.toContainText('privatePreview');
    await expect(list.getByRole('option').filter({ hasText: 'Notes for' })).toHaveCount(1);
    await expect(list.getByRole('option').filter({ hasText: 'Decision for' })).toHaveCount(1);
    for (const [source, label] of [['pr', 'PR #42'], ['query', 'Invoice totals'], ['build', 'Catalog build'], ['conversation', 'Draft catalog']]) {
      await search.fill('in:' + source + ' ' + shared);
      await expect(list.getByRole('option')).toHaveCount(1);
      await expect(list.getByRole('option', { selected: true })).toContainText(label);
    }
    await capture('filtered');
    // A previously saved conversation outside the loaded page cannot be
    // shown in device isolation mode until a local session is established.
    const isolation = (value: boolean) => page.evaluate(async v => {
      const source = '/src/lib/stores/ui.svelte.ts';
      const { ui } = await import(/* @vite-ignore */ source);
      ui.sessionIsolation = v;
    }, value);
    await isolation(true);
    await expect(list.getByRole('option')).toHaveCount(0);
    await isolation(false);
    await expect(list.getByRole('option')).toHaveCount(1);
    await search.fill('in:file ' + shared);
    await expect(more).toBeVisible();
    await capture('files');
    expect(calls).toEqual([shared]);
    await search.fill('in:api ' + shared);
    await expect(list).toContainText('Catalog preview');
    await expect(list).not.toContainText('privatePreview');
    await expect(list.getByRole('option')).toHaveCount(2);
    if (sheet) await expect(list.locator('.pal-hit-btn').filter({ hasText: /Run again/i })).toHaveCount(1);
    await capture('requests');
    await search.fill('in:vault ' + shared);
    await expect(list.getByRole('option')).toHaveCount(1);
    await expect(list).toContainText('Notes for');
    await search.fill('in:');
    await expect(status).toContainText('Filter with');
    await capture('help');
    if (sheet) {
      const original = page.viewportSize()!;
      await page.setViewportSize({ width: 390, height: 844 });
      await expect(page.locator('.palette')).toHaveCSS('backdrop-filter', 'none');
      await capture('help-phone');
      await page.setViewportSize(original);
    }
    try {
      await search.fill('delayedexample');
      await expect.poll(() => calls.includes('delayedexample')).toBe(true);
      await page.evaluate(async id => {
        const path = '/src/lib/stores/workspace.svelte.ts';
        const { ws } = await import(/* @vite-ignore */ path);
        await ws.select(id);
      }, other);
      await expect(list).toContainText('Another workspace result');
      release();
      await expect.poll(() => finished).toBe(true);
      await expect(list).not.toContainText('Prior workspace result');
      await search.fill(shared);
      await expect(status).not.toContainText('Searching');
      await expect(list.locator('[data-cmd^="task."]')).toHaveCount(0);
      await expect(list).toContainText('Another workspace result');
      await capture('switched');
    } finally { release(); }
    expect(await page.evaluate(() => localStorage.getItem('otto_palette_frecency') ?? '')).not.toContain('delayedexample');
    expect(mutations).toEqual([]);
    expect(errors).toEqual([]);
  });
}

for (const sheet of [false, true]) {
  test('artifact search navigates an open file and its cached nested symbol ' + (sheet ? 'in sheet' : 'in bar'), async ({ page }, info) => {
    test.setTimeout(60_000);
    const root = realpathSync(tempDir('otto-artifacts-'));
    const file = join(root, 'Catalog.txt');
    writeFileSync(file, 'Example\nCatalogEntry\nReviewSample\n');
    const { ctx, base } = await apiCtx();
    const workspace = await seedWorkspace(ctx, base);
    await ctx.dispose();
    await page.addInitScript(({ workspace, sheet }) => {
      localStorage.setItem('otto_workspace', workspace);
      localStorage.setItem('otto_scheme', sheet ? 'dark' : 'light');
      localStorage.setItem('otto_bar_pref', sheet ? 'hidden' : 'auto');
      localStorage.setItem('otto_firstrun_dismissed', '1');
      localStorage.setItem('otto.ide.agentOpen', '0');
    }, { workspace, sheet });
    const requests: string[] = [];
    page.on('request', r => { if (/\/workspaces\/[^/]+\/search\?/.test(r.url())) requests.push(r.url()); });
    await page.goto('/#/ide?root=' + encodeURIComponent(root) + '&file=' + encodeURIComponent(file));
    await expect(page.locator('.ide-tab', { hasText: 'Catalog.txt' }).first()).toBeVisible({ timeout: 25_000 });
    await expect(page.locator('.cm-content').filter({ hasText: 'ReviewSample' }).first()).toBeVisible({ timeout: 20_000 });
    await page.keyboard.press('Meta+k');
    const search = page.getByRole('combobox', { name: sheet ? 'Search commands' : 'Ask Otto or search commands', exact: true });
    await expect(search).toBeFocused();
    const list = page.locator(sheet ? '#pal-listbox' : '#fb-listbox');
    const selected = list.getByRole('option', { selected: true });
    await search.fill('in:file catalog');
    await expect(selected).toContainText('Catalog.txt');
    const store = '/src/modules/ide/ideStore.svelte.ts';
    await page.evaluate(async ({ store, file }) => {
      const { ide } = await import(/* @vite-ignore */ store);
      ide.symbolsByPath = { [file]: [{
        name: 'CatalogEntry', line: 2, end_line: 3, kind: 'class', children: [
          { name: 'ReviewSample', kind: 'method', line: 3, end_line: 3, detail: 'private signature' },
        ],
      }] };
    }, { store, file });
    await search.fill('in:symbol ReviewSample');
    await expect(selected).toContainText('ReviewSample');
    await expect(selected).toContainText('Catalog.txt:3');
    await expect(list).not.toContainText('private signature');
    if (process.env.OTTO_PALETTE_SCREENSHOTS) {
      const panel = sheet ? page.locator('.palette') : page.getByTestId('floating-bar').locator('.surface');
      await expectFullyInViewport(page, panel);
      await panel.screenshot({ path: info.outputPath('symbol.png'), animations: 'disabled', scale: 'css' });
    }
    await search.press('Enter');
    await expect.poll(() => page.evaluate(async source => {
      const { ide } = await import(/* @vite-ignore */ source);
      return ide.cursorInfo.line;
    }, store)).toBe(3);
    expect(await page.evaluate(() => localStorage.getItem('otto_palette_frecency') ?? '')).not.toMatch(/editor-|Catalog|ReviewSample/);
    expect(requests).toEqual([]);
  });
}

for (const sheet of [false, true]) {
  test('artifact search reopens cached query names without executing or replacing a draft ' + (sheet ? 'in sheet' : 'in bar'), async ({ page }, info) => {
    test.setTimeout(60_000);
    const { ctx, base } = await apiCtx();
    const workspace = await seedWorkspace(ctx, base);
    const connection = await seedMockDbConnection(ctx, base, workspace, 'Example data');
    const user = (await (await ctx.get(base + '/api/v1/auth/me')).json()).user.id;
    const receipts = 'Receipts ' + shared;
    let receiptId = '';
    for (const name of ['Billing ' + shared, 'Customers', 'Unrelated ' + shared + '0', receipts]) {
      const saved = await ctx.post(base + '/api/v1/workspaces/' + workspace + '/db/saved-queries', {
        data: { connection_id: connection, name, statement: 'SELECT 1 AS placeholder_' + name.split(' ')[0] + ' /* ' + shared + ' */' },
      });
      expect(saved.ok()).toBeTruthy();
      if (name === receipts) receiptId = (await saved.json()).id;
    }
    expect(receiptId).toBeTruthy();
    await ctx.dispose();
    const seen: string[] = [];
    await mockDbRoutes(page, connection, { seen });
    await page.addInitScript(({ workspace, sheet, user, receiptId, connection, receipts }) => {
      localStorage.setItem('otto_workspace', workspace);
      localStorage.setItem('otto_scheme', sheet ? 'dark' : 'light');
      localStorage.setItem('otto_bar_pref', sheet ? 'hidden' : 'auto');
      localStorage.setItem('otto_firstrun_dismissed', '1');
      localStorage.setItem('otto.tasks.v1.' + JSON.stringify([user, workspace]), JSON.stringify([
        { id: 'demo', name: 'Finance', links: [
          { kind: 'database', uid: 'rcpt', id: receiptId, connection, environment: 'dev', label: receipts },
        ] },
      ]));
    }, { workspace, sheet, user, receiptId, connection, receipts });
    await page.goto('/#/database/' + connection);
    await page.getByRole('tablist', { name: 'Sidebar view' }).getByRole('tab', { name: 'Saved', exact: true }).click();
    const editor = page.locator('.qe-edit .cm-content');
    const row = (title: string) => page.locator('.saved-row', { hasText: title }).locator('.saved-open');
    await row('Billing').click();
    await expect(editor).toContainText('placeholder_Billing');
    await editor.click();
    await page.keyboard.press('ControlOrMeta+a');
    await page.keyboard.insertText('SELECT 2 AS draft_value');
    await expect(editor).toContainText('draft_value');
    await row('Customers').click();
    await expect(editor).toContainText('placeholder_Customers');
    const requests: string[] = [];
    page.on('request', r => { if (/\/(search\?|saved-queries)/.test(r.url())) requests.push(r.url()); });
    await page.route('**/workspaces/*/search?*', route => route.fulfill({ json: [
      { kind: 'memory', id: 'billing-note', title: 'Note for ' + shared, actions: ['open'] },
    ] }));
    const search = page.getByRole('combobox', { name: sheet ? 'Search commands' : 'Ask Otto or search commands', exact: true });
    await page.keyboard.press('Meta+k');
    await expect(search).toBeFocused();
    const list = page.locator(sheet ? '#pal-listbox' : '#fb-listbox');
    await search.fill(shared);
    await expect(list).toContainText('Note for ' + shared);
    await expect(list.getByRole('option').filter({ hasText: 'Billing ' + shared })).toHaveCount(1);
    await expect(list.getByRole('option').filter({ hasText: receipts })).toHaveCount(1);
    await expect(list).not.toContainText(/Customers|Unrelated|placeholder|draft_value/);
    expect(requests).toHaveLength(1);
    expect(new URL(requests[0]).searchParams.get('q')).toBe(shared);
    requests.length = 0;
    if (process.env.OTTO_PALETTE_SCREENSHOTS) {
      const panel = sheet ? page.locator('.palette') : page.getByTestId('floating-bar').locator('.surface');
      await expectFullyInViewport(page, panel);
      await panel.screenshot({ path: info.outputPath('exact-query.png'), animations: 'disabled', scale: 'css' });
    }
    await search.fill('in:query Billing');
    await expect(list.getByRole('option', { selected: true })).toContainText('Billing');
    await expect(list).not.toContainText('placeholder');
    await expect(list).not.toContainText('draft_value');
    if (process.env.OTTO_PALETTE_SCREENSHOTS) {
      const panel = sheet ? page.locator('.palette') : page.getByTestId('floating-bar').locator('.surface');
      await expectFullyInViewport(page, panel);
      await panel.screenshot({ path: info.outputPath('query.png'), animations: 'disabled', scale: 'css' });
    }
    await search.press('Enter');
    await expect(editor).toContainText('draft_value');
    expect(await page.evaluate(() => localStorage.getItem('otto_palette_frecency') ?? '')).not.toMatch(/cached-query|Billing|draft_value|DEMO-462/);
    expect(requests).toEqual([]);
    expect(seen).toEqual([]);
  });
}
