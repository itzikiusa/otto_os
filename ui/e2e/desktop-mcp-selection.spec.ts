import { expect, test } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { taskEvidence, taskTheme } from './task-evidence';

test.beforeEach(async ({ page }) => {
  const { ctx, base } = await apiCtx();
  try {
    const id = await seedWorkspace(ctx, base);
    await page.addInitScript(id => localStorage.setItem('otto_workspace', id), id);
    await taskTheme(page);
  } finally { await ctx.dispose(); }
});

test('All and None change only matching tools in one confirmed request', async ({ page }) => {
  // Keep writes local to this page. Parallel suites share a real daemon and
  // depend on tools being enabled during the entire test.
  const edits: { tools: string[] }[] = [];
  await page.route('**/api/v1/mcp/otto-server', async route => {
    if (route.request().method() !== 'PATCH') return route.continue();
    const data = route.request().postDataJSON();
    const current = await (await route.fetch({ method: 'GET', postData: undefined })).json();
    for (const tool of current.tools) tool.enabled = data.tools.includes(tool.name);
    await route.fulfill({ json: current });
    edits.push(data);
  });
  await page.route(/\/mcp\/approvals(?:\/count)?\?.*status=pending/, r =>
    r.fulfill({ json: r.request().url().includes('/count?') ? { count: 0 } : [] }));
  await page.goto('/#/mcp');
  await expect(page.getByTestId('mcp-sum-tools')).toBeVisible();
  await taskEvidence(page, 'mcp-home', true);
  await page.getByTestId('mcp-sum-tools').getByRole('button').click();
  const catalog = page.getByTestId('mcp-tool-catalog');
  const bar = catalog.getByRole('group', { name: 'Entire catalog' });
  await expect(bar).toBeVisible();
  await taskEvidence(page, 'mcp-tools', true);
  await bar.getByRole('button', { name: 'None' }).click();
  const dialog = page.getByRole('dialog');
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  expect(edits).toHaveLength(0);
  await catalog.getByRole('searchbox').fill('otto.list_repos');
  const filtered = catalog.getByRole('group', { name: /Tools matching/ });
  const item = catalog.getByLabel('Agents may use otto.list_repos', { exact: true });
  await expect(item).toBeVisible();
  const enabled = await item.isChecked();
  const toggle = async (on: boolean) => {
    await filtered.getByRole('button', { name: on ? 'All' : 'None' }).click();
    await dialog.getByRole('button', { name: on ? 'Enable' : 'Disable', exact: true }).click();
    await expect(item).toBeChecked({ checked: on });
  };
  await toggle(!enabled);
  await toggle(enabled);
  expect(edits).toHaveLength(2);
  expect(Object.keys(edits[0])).toEqual(['tools']);
  const others = (edit: typeof edits[number]) => edit.tools.filter(t => t !== 'otto.list_repos').sort();
  expect(others(edits[0])).toEqual(others(edits[1]));
  await page.setViewportSize({ width: 375, height: 800 });
  await taskEvidence(page, 'mcp-match-phone');
  await catalog.getByRole('searchbox').fill('');
  await bar.getByRole('button', { name: 'None' }).click();
  await dialog.getByRole('button', { name: 'Disable', exact: true }).click();
  await expect(bar.getByRole('button', { name: 'None' })).toBeDisabled();
  await expect.poll(() => edits.length).toBe(3);
  expect(edits[2]).toEqual({ tools: [] });
  await bar.getByRole('button', { name: 'All' }).click();
  await dialog.getByRole('button', { name: 'Enable', exact: true }).click();
  await expect(bar.getByRole('button', { name: 'All' })).toBeDisabled();
  await expect.poll(() => edits.length).toBe(4);
  expect(edits[3].tools.length).toBeGreaterThan(100);
});

test('profile and restricted token selection keep wildcards and writes explicit', async ({ page }) => {
  await page.goto('/#/mcp/profiles');
  await page.getByTestId('mcp-profile-new').click();
  const profile = page.getByRole('group', { name: 'Listed profile tools' });
  await profile.getByRole('button', { name: 'All' }).click();
  await expect(page.getByTestId('mcp-profile-all')).not.toBeChecked();
  await expect(profile.getByRole('button', { name: 'All' })).toBeDisabled();
  await profile.getByRole('button', { name: 'None' }).click();
  await expect(profile.getByRole('button', { name: 'None' })).toBeDisabled();
  await page.keyboard.press('Escape');
  await page.goto('/#/mcp/otto');
  await page.getByTestId('mcp-expose-toggle').click();
  await page.getByTestId('mcp-new-token').click();
  await page.getByLabel(/Restrict to specific tools/).check();
  const token = page.getByRole('group', { name: 'Token tools' });
  const writes = page.getByLabel(/Allow tools that can change things/);
  const initial = await writes.isChecked();
  await token.getByRole('button', { name: 'All' }).click();
  await expect(page.getByTestId('mcp-create-token')).toBeEnabled();
  await expect(writes).toBeChecked({ checked: initial });
  await token.getByRole('button', { name: 'None' }).click();
  await expect(page.getByTestId('mcp-create-token')).toBeDisabled();
  await expect(page.getByLabel(/Restrict to specific tools/)).toBeChecked();
});
