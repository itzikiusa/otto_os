import { test, expect, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { canvasNode, openEditor } from './workflowsUi';

test.use({ serviceWorkers: 'block', viewport: { width: 1440, height: 900 } });
async function setup(page: Page) {
  const { ctx, base } = await apiCtx();
  const ws = await seedWorkspace(ctx, base);
  await page.addInitScript(id => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_rail_expanded', '0');
  }, ws);
  return { ctx, base, ws };
}

test('rooms: pending creation prevents duplicate Enter and preserves newer name', async ({ page }) => {
  const { ctx, ws } = await setup(page); await ctx.dispose();
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  let posts = 0;
  await page.route(`**/api/v1/workspaces/${ws}/agent-rooms`, async r => {
    if (r.request().method() !== 'POST') return r.continue();
    posts++; const response = await r.fetch(); await gate; await r.fulfill({ response });
  });
  await page.goto('/#/personal-agents/rooms');
  const add = page.getByRole('button', { name: 'Create a channel' });
  const dialog = page.getByRole('dialog', { name: 'New channel' });
  const input = dialog.getByRole('textbox');
  await add.click();
  await input.fill('Review team'); await input.press('Enter');
  try {
    await expect.poll(() => posts).toBe(1);
    await add.click();
    await input.fill('Release team'); await input.press('Enter');
    await expect(dialog).toContainText('The previous channel is still being created');
    expect(posts).toBe(1);
  } finally { release(); }
  await expect(page.getByTestId('pa-channel-row')).toContainText('Review team');
  await expect(input).toHaveValue('Release team');
  await input.press('Enter');
  await expect(page.getByTestId('pa-channel-row')).toHaveCount(2);
  expect(posts).toBe(2);
});

test('workflow editor: keyboard selects a step and saved input survives reload', async ({ page }) => {
  const { ctx, base, ws } = await setup(page);
  const workflow = await (await ctx.post(`${base}/api/v1/workspaces/${ws}/workflows`, { data: {
    name: 'Keyboard release checklist', graph: {
      nodes: [{ id: 'start', kind: 'manual_trigger', name: 'Release input', x: 40, y: 40, params: {} },
        { id: 'approval', kind: 'human_approval', name: 'Approve release checklist', x: 340, y: 40, params: { prompt: 'Approve synthetic release evidence?' } },
        { id: 'done', kind: 'log', name: 'Record decision', x: 640, y: 40, params: {} }],
      edges: [{ id: 'e1', source: 'start', target: 'approval' }, { id: 'e2', source: 'approval', target: 'done' }],
    },
  } })).json();
  await openEditor(page, workflow.id);
  const node = canvasNode(page, 'start').getByRole('button').first();
  await node.focus(); await page.keyboard.press('Enter');
  const input = page.getByLabel('Message / prompt', { exact: true });
  await expect(input).toBeVisible();
  await input.fill('Review long acceptance checklist before release');
  // Save is disabled while it is in flight too: reload only once the write landed.
  const saved = page.waitForResponse(r => r.url().endsWith(`/workflows/${workflow.id}`) && r.request().method() === 'PATCH' && r.ok());
  await page.getByRole('button', { name: 'Save', exact: true }).click();
  await saved;
  await expect(page.getByText('Unsaved', { exact: true })).toHaveCount(0);
  await page.reload();
  await canvasNode(page, 'start').getByRole('button').first().focus(); await page.keyboard.press('Space');
  await expect(input).toHaveValue('Review long acceptance checklist before release');
  await ctx.dispose();
});
