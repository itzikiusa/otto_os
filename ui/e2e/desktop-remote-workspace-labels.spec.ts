import { expect, test, type Locator } from '@playwright/test';
import { expectFullyInViewport } from './helpers';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block' });

// Both ends of the IDs collide. A short prefix or fixed six-character
// suffix would make the two workspaces sharing a folder indistinguishable.
const workspaces = [
  { id: 'ABCDEF1UVWXYZ', name: 'Design', root_path: '/demo/east/api' },
  { id: 'ABCDEF2UVWXYZ', name: 'Design', root_path: '/demo/east/api' },
  { id: 'ABCDEF3UVWXYZ', name: 'Design', root_path: '/demo/west/api' },
  { id: 'ledger', name: 'Ledger', root_path: '/demo/ledger' },
  { id: 'docs', name: 'Docs', root_path: '/demo/docs' },
].map(row => ({ ...row, my_role: 'admin' }));
const folders = ['east/api · 1UVWXYZ', 'east/api · 2UVWXYZ', 'west/api'];
const labels = folders.map(folder => 'Design · ' + folder);

async function expectReadable(parts: Locator, expected: string[]) {
  await expect(parts).toHaveText(expected);
  await expect.poll(() => parts.evaluateAll(nodes => nodes
    .filter(node => !node.clientWidth || node.scrollWidth > node.clientWidth)
    .map(node => [node.textContent, node.scrollWidth, node.clientWidth]))).toEqual([]);
}

for (const mode of ['sessions', 'threads']) for (const width of [1240, 360]) {
  test(mode + ' distinguishes identical workspace names and roots at ' + width + 'px', async ({ page }) => {
    await taskTheme(page);
    await page.setViewportSize({ width, height: 800 });
    await page.addInitScript(id => {
      localStorage.setItem('otto_workspace', id);
      localStorage.setItem('otto_firstrun_dismissed', '1');
    }, workspaces[0].id);
    await page.routeWebSocket('**/ws/**', () => {});
    await page.route('**/api/v1/**', route => {
      const req = route.request();
      const path = new URL(req.url()).pathname;
      if (req.method() !== 'GET') return route.fulfill({ json: {} });
      if (path === '/api/v1/workspaces') return route.fulfill({ json: workspaces });
      if (path === '/api/v1/workspaces/scratch') {
        return route.fulfill({ json: { id: 'scratch', name: 'Scratch', root_path: '/demo' } });
      }
      if (path.startsWith('/api/v1/workspaces/') || /\/(runtime-)?sessions$/.test(path)) {
        return route.fulfill({ json: [] });
      }
      return route.fallback();
    });
    await page.route(url => !['localhost', '127.0.0.1'].includes(url.hostname), route => route.abort());
    await page.goto('/?ottoPane=' + mode + (mode === 'sessions' ? '#/agents' : '#/threads'));

    const header = page.getByRole('group', { name: 'Remote computer', exact: true });
    const switcher = header.getByTestId('remote-workspace');
    const menu = page.getByRole('group', { name: 'Filter and options' });
    const filter = menu.getByPlaceholder('Switch workspace…');
    const rows = menu.getByRole('menuitemcheckbox');
    const rowLabels = rows.locator('.ctx-label');
    async function selected(index: number) {
      await expect(menu).toBeHidden();
      await expect(switcher).toBeEnabled();
      await expectReadable(switcher.locator('.ellipsis'), ['Design', '· ' + folders[index]]);
      await expectFullyInViewport(page, switcher);
      await expectFullyInViewport(page, header.getByRole('button', { name: 'Sign out' }));
      await expect.poll(() => page.evaluate(() => localStorage.getItem('otto_workspace'))).toBe(workspaces[index].id);
    }

    await selected(0);
    await switcher.press('Enter');
    await expect(filter).toBeFocused();
    await filter.fill('Design');
    await expectReadable(rowLabels, labels);
    await expect(rows.first()).toHaveAttribute('aria-checked', 'true');
    await expectFullyInViewport(page, menu);
    await taskEvidence(page, 'workspace-names');

    await filter.fill('east/api');
    await expectReadable(rowLabels, labels.slice(0, 2));
    await filter.press('ArrowDown');
    await page.keyboard.press('ArrowDown');
    await expect(rows.nth(1)).toBeFocused();
    await page.keyboard.press('Enter');
    await selected(1);
    await taskEvidence(page, 'workspace-selected');

    await switcher.press('Enter');
    await expect(filter).toBeFocused();
    await filter.fill('east/api');
    await expectReadable(rowLabels, labels.slice(0, 2));
    await expect(rows.first()).toHaveAttribute('aria-checked', 'false');
    await expect(rows.nth(1)).toHaveAttribute('aria-checked', 'true');
    await expectFullyInViewport(page, menu);
    await taskEvidence(page, 'workspace-filtered');

    await filter.fill('west/api');
    await expectReadable(rowLabels, [labels[2]]);
    await filter.press('Enter');
    await selected(2);
  });
}
