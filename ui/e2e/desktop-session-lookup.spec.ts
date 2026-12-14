import { expect, test } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { apiCtx, seedWorkspace, tempDir } from './seed';
import { expectNoHorizontalOverflow } from './helpers';

test.use({ serviceWorkers: 'block' });

for (const sheet of [false, true]) {
  test('keyboard session lookup preserves a live draft across nested Git and IDE jumps ' + (sheet ? 'in sheet' : 'in bar'), async ({ page }, info) => {
    test.setTimeout(75_000);
    const { ctx, base } = await apiCtx();
    const workspace = await seedWorkspace(ctx, base, 'Navigation example');
    const outer = tempDir('otto-navigation-');
    const north = join(outer, 'NorthZebra & 東京');
    const south = join(outer, 'South & 東京');
    const add = async (kind: string, data: object): Promise<string> => {
      const response = await ctx.post(base + '/api/v1/workspaces/' + workspace + '/' + kind, { data });
      expect(response.ok(), await response.text()).toBeTruthy();
      return (await response.json()).id;
    };
    const repo = async (path: string, name: string) => {
      execFileSync('git', ['init', '-q', '-b', 'main', path]);
      return add('repos', { path, name });
    };
    await repo(outer, 'Parent sample');
    const inner = await repo(north, 'Northern & 東京');
    const session = (root: string) => {
      const cwd = join(root, 'Console');
      mkdirSync(cwd, { recursive: true });
      writeFileSync(join(cwd, 'navigation-example.txt'), 'Sample');
      return add('sessions', { kind: 'agent', provider: 'shell', title: 'Orion & 開発', cwd, meta: { origin: 'e2e' } });
    };
    const first = await session(north);
    const second = await session(south);
    await ctx.dispose();
    await page.addInitScript(({ workspace, sheet }) => {
      localStorage.setItem('otto_workspace', workspace);
      localStorage.setItem('otto_scheme', sheet ? 'dark' : 'light');
      localStorage.setItem('otto_bar_pref', sheet ? 'hidden' : 'auto');
      localStorage.setItem('otto_firstrun_dismissed', '1');
      localStorage.setItem('otto_orch_fallback', '0');
    }, { workspace, sheet });
    // Some background rows are fetched for other open panels. They must
    // never become Focus commands, even when present in the workspace store.
    await page.route('**/workspaces/' + workspace + '/sessions?*', async route => {
      const response = await route.fetch();
      const rows = await response.json();
      const template = rows.find((r: { id: string }) => r.id === first);
      if (template) rows.push(
        { ...template, id: 'background', title: 'Nebula task', meta: { source: 'workflow' } },
        { ...template, id: 'hidden', title: 'Nebula console', meta: { ide_terminal: true } },
        { ...template, id: 'remote', title: 'Remote example', kind: 'connection', connection_id: 'elsewhere', cwd: '/remote/nebula' },
      );
      await route.fulfill({ response, json: rows });
    });
    await page.goto('/#/agents/' + second);
    const terminal = (id: string) => page.locator('[data-session="' + id + '"] .xterm').first();
    await expect(terminal(second)).toBeVisible({ timeout: 20_000 });
    const box = page.getByRole('combobox', { name: sheet ? 'Search commands' : 'Ask Otto or search commands', exact: true });
    const list = page.locator(sheet ? '#pal-listbox' : '#fb-listbox');
    const option = (id: string) => list.locator('[data-cmd="' + id + '"]');
    const selected = list.getByRole('option', { selected: true });
    async function open() {
      await page.keyboard.press('Meta+k');
      await expect(box).toBeFocused();
    }
    async function capture(name: string) {
      await expectNoHorizontalOverflow(page);
      if (process.env.OTTO_PALETTE_SCREENSHOTS) {
        await list.screenshot({ path: info.outputPath(name + '.png'), animations: 'disabled', scale: 'css' });
      }
    }
    async function choose(query: string, command: string, name: string) {
      await box.fill(query);
      await expect(option(command)).toBeVisible();
      const options = list.getByRole('option');
      const index = await options.evaluateAll((rows, id) => rows.findIndex(el => el.getAttribute('data-cmd') === id), command);
      if (name !== 'sessions') expect(index).toBe(0);
      for (let i = 0; i < index; i++) await box.press('ArrowDown');
      await expect(selected).toHaveAttribute('data-cmd', command);
      await expect(selected).toBeInViewport({ ratio: 0.99 });
      await capture(name);
      await box.press('Enter');
    }
    await open();
    await box.fill('Nebula');
    await expect(list.locator('[data-cmd^="session."]')).toHaveCount(0);
    await box.fill('Remote example');
    await expect(option('session.remote')).toBeVisible();
    await expect(option('session.remote')).not.toContainText('nebula');
    await box.fill('NorthZebra & 東京');
    await expect(option('session.' + first)).toBeVisible();
    await expect(option('session.' + second)).toHaveCount(0);
    await box.fill('Orion shell');
    await expect(option('session.' + first)).toBeVisible();
    await expect(option('session.' + second)).toBeVisible();
    await expect(option('session.' + first)).toContainText('NorthZebra & 東京/Console');
    await expect(option('session.' + second)).toContainText('South & 東京/Console');
    await choose('Orion & 開発', 'session.' + first, 'sessions');
    await expect(terminal(first)).toBeVisible();
    await terminal(first).click();
    const draft = 'unsubmittedDraft';
    await page.keyboard.type(draft);
    const draftRows = terminal(first).locator('.xterm-rows');
    await expect(draftRows).toContainText(draft);
    await open();
    await box.fill('Northern & 東京');
    await expect(option('repo.' + inner)).toBeVisible({ timeout: 20_000 });
    await choose('session repo', 'repo.' + inner, 'repo');
    await expect(page.locator('.git-tab.active')).toContainText('Northern & 東京');
    await open();
    await choose('active session', 'session.' + first, 'return');
    await expect(terminal(first)).toBeVisible();
    await expect(draftRows).toContainText(draft);
    await open();
    await choose('session folder', 'session-folder.' + first, 'folder');
    await expect(page.getByText('navigation-example.txt', { exact: true }).first()).toBeVisible({ timeout: 20_000 });
    await open();
    await choose('active session', 'session.' + first, 'return-ide');
    await expect(terminal(first)).toBeVisible();
    await expect(draftRows).toContainText(draft);
  });
}
