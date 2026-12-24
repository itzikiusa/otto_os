import { test, expect, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { expectNoHorizontalOverflow, expectFullyInViewport } from './helpers';
import { openEditor } from './workflowsUi';

async function workspace(page: Page) {
  const { ctx, base } = await apiCtx();
  const id = await seedWorkspace(ctx, base);
  await ctx.dispose();
  await page.addInitScript(id => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_rail_expanded', '0');
  }, id);
  return id;
}
for (const route of ['personal-agents']) {
  test(`${route}: first run offers workspace setup`, async ({ page }) => {
    await page.route('**/api/v1/workspaces', r => r.fulfill({ json: [] }));
    await page.setViewportSize({ width: 375, height: 812 });
    await page.goto(`/#/${route}`);
    await expect(page.getByRole('heading', { name: 'Add a workspace to get started' })).toBeVisible();
    await page.getByTestId('page-empty').getByRole('button', { name: 'Add workspace', exact: true }).click();
    await expect(page.getByRole('dialog')).toBeVisible();
    await page.keyboard.press('Escape');
    await expectNoHorizontalOverflow(page);
  });
}

/** The home opens on the workspace's main agent (a phone: on the list). Open
 *  the first agent's setup, in the panel beside its chat, from the page's ⋯. */
async function openFirstAgentSettings(page: Page): Promise<void> {
  const first = page.getByTestId('pa-agent-row').first();
  await expect(first).toBeVisible();
  if (page.viewportSize()!.width <= 640) await first.locator('.side-row-main').click();
  await page.getByTestId('page-header').getByRole('button', { name: 'More actions', exact: true }).click();
  await page.getByRole('menuitem', { name: 'Settings', exact: true }).click();
  await expect(page.getByTestId('pa-routines-pane').getByRole('tab', { name: 'Setup', exact: true })).toHaveAttribute('aria-selected', 'true');
}

test('agent detail: arrow keys and End move focus with selection', async ({ page }) => {
  await workspace(page);
  await page.goto('/#/personal-agents');
  await openFirstAgentSettings(page);
  const setup = page.getByRole('tab', { name: 'Setup', exact: true });
  await setup.focus();
  await page.keyboard.press('ArrowLeft');
  // Setup's neighbour is Memory (Routines · Runs · Memory · Setup).
  const memory = page.getByRole('tab', { name: 'Memory', exact: true });
  await expect(memory).toHaveAttribute('aria-selected', 'true');
  await expect(memory).toBeFocused();
  await page.keyboard.press('ArrowRight');
  await expect(setup).toHaveAttribute('aria-selected', 'true');
  await expect(setup).toBeFocused();
  await page.keyboard.press('ArrowLeft');
  await expect(memory).toBeFocused();
  await page.keyboard.press('End');
  await expect(setup).toBeFocused();
});

test('agent form: losing workspace preserves typed fields and explains how to save', async ({ page }) => {
  await workspace(page);
  await page.goto('/#/personal-agents');
  await page.getByTestId('page-header').getByRole('button', { name: 'New agent', exact: true }).click();
  const dialog = page.getByRole('dialog');
  await dialog.getByLabel('Name', { exact: true }).fill('Keep my new agent');
  await page.evaluate(async () => {
    const path = '/src/lib/stores/workspace.svelte.ts';
    const { ws } = await import(/* @vite-ignore */ path);
    ws.currentId = null;
  });
  await dialog.getByRole('button', { name: 'Create', exact: true }).click();
  await expect(dialog).toBeVisible();
  await expect(dialog.getByLabel('Name', { exact: true })).toHaveValue('Keep my new agent');
  // The form's error line has no live role; it is spoken via the announcer.
  await expect(dialog.locator('.qc-err')).toContainText('workspace');
  await expect(page.getByTestId('announcer-assertive')).toContainText('Select a workspace');
});

test('rooms: failed messages never claim an empty conversation and Retry recovers', async ({ page }) => {
  const id = await workspace(page);
  const { ctx, base } = await apiCtx();
  const response = await ctx.post(`${base}/api/v1/workspaces/${id}/agent-rooms`, { data: { name: 'Design decisions' } });
  expect(response.ok()).toBeTruthy();
  const room = await response.json();
  await ctx.post(`${base}/api/v1/agent-rooms/${room.id}/messages`, { data: { text: 'Keep this conversation visible' } });
  await ctx.dispose();
  let fail = true;
  await page.route(`**/api/v1/agent-rooms/${room.id}/messages*`, r => fail
    ? r.fulfill({ status: 503, json: { code: 'upstream', message: 'Messages temporarily unavailable' } })
    : r.continue());
  await page.goto('/#/personal-agents/rooms');
  const messages = page.getByRole('log', { name: 'Channel messages', exact: true });
  await expect(messages.getByRole('alert')).toContainText('Couldn’t load channel messages');
  await expect(messages.getByRole('alert')).toContainText('Messages temporarily unavailable');
  await expect(page.getByText(/No messages yet/)).toHaveCount(0);
  fail = false;
  await messages.getByRole('button', { name: 'Retry', exact: true }).click();
  await expect(messages.getByRole('alert')).toHaveCount(0);
  await expect(messages.getByText('Keep this conversation visible', { exact: true })).toBeVisible();
});

const variants = [
  ['native', 'light', 1440, 900, false], ['native', 'dark', 1440, 900, false],
  ['warm', 'light', 375, 812, false], ['warm', 'dark', 1024, 768, true],
  ['pro-dark', 'dark', 1440, 900, false],
] as const;

test.describe('loaded automation visual and interaction fixtures', () => {
  let wsId = '';
  let workflowId = '';
  test.beforeAll(async () => {
    const { ctx, base } = await apiCtx();
    wsId = await seedWorkspace(ctx, base);
    const room = await (await ctx.post(`${base}/api/v1/workspaces/${wsId}/agent-rooms`, { data: { name: 'Design decisions — cross-team rollout and follow-up' } })).json();
    for (let i = 0; i < 8; i++) await ctx.post(`${base}/api/v1/agent-rooms/${room.id}/messages`, { data: { text: `Decision ${i + 1}: ${'A long discussion with a concrete acceptance condition. '.repeat(5)}` } });
    await ctx.post(`${base}/api/v1/workspaces/${wsId}/scheduled-tasks`, { data: { name: 'Weekly review — security and release readiness', prompt: 'Review release readiness', enabled: false, schedule: { cadence: 'interval', every_min: 60 }, destination: { type: 'none' } } });
    const wf = await (await ctx.post(`${base}/api/v1/workspaces/${wsId}/workflows`, { data: { name: 'Release readiness review', description: 'Review deterministic offline evidence', graph: { nodes: [
      { id: 'start', kind: 'manual_trigger', name: 'Start review', x: 0, y: 0, params: {} },
      { id: 'transform', kind: 'transform', name: 'Prepare the release evidence', x: 300, y: 0, params: { json: { result: 'ready' } } },
      { id: 'log', kind: 'log', name: 'Record the result', x: 600, y: 0, params: {} },
    ], edges: [{ id: 'e1', source: 'start', target: 'transform' }, { id: 'e2', source: 'transform', target: 'log' }] } } })).json();
    workflowId = wf.id;
    await ctx.post(`${base}/api/v1/workflows/${workflowId}/run`, { data: {} });
    await ctx.dispose();
  });
  for (const [theme, scheme, width, height, rtl] of variants) {
    test(`loaded surfaces ${theme} ${scheme} ${width} RTL=${rtl}`, async ({ page }) => {
      test.setTimeout(120_000);
      await page.setViewportSize({ width, height });
      await page.addInitScript(({ wsId, theme, scheme }) => {
        localStorage.setItem('otto_workspace', wsId);
        localStorage.setItem('otto_rail_expanded', '0');
        localStorage.setItem('otto_theme', theme);
        localStorage.setItem('otto_scheme', scheme);
        localStorage.setItem('otto.schedule.view', 'list'); // the task is paused: not in the week
      }, { wsId, theme, scheme });
      const shot = async (name: string) => {
        await expectNoHorizontalOverflow(page);
        await page.screenshot({ path: `/tmp/otto-ux-r2-automation-screens/${theme}-${scheme}-${width}-${name}.png` });
      };
      await page.goto('/#/personal-agents/rooms');
      if (rtl) await page.evaluate(() => document.documentElement.dir = 'rtl');
      // A phone opens on the channels list: open the first channel.
      if (width <= 640) await page.getByTestId('pa-channel-row').first().click();
      await expect(page.getByRole('log', { name: 'Channel messages' }).getByText('Decision 8:', { exact: false })).toBeVisible();
      await page.getByLabel('Message to the channel').fill('Draft kept while reading the discussion');
      await shot('rooms');
      await page.goto('/#/personal-agents');
      await openFirstAgentSettings(page);
      const runs = page.getByTestId('pa-routines-pane').getByRole('tab', { name: 'Runs', exact: true });
      await runs.click();
      await expect(runs).toHaveAttribute('aria-selected', 'true');
      await expectFullyInViewport(page, runs);
      await shot('agent-schedules');
      await page.goto('/#/scheduled-tasks');
      await expect(page.getByText('Weekly review — security and release readiness', { exact: true }).first()).toBeVisible();
      await shot('scheduled-tasks');
      await openEditor(page, workflowId);
      await shot('workflow');
      // "Runs of this workflow" (the editor's ⋯; on a narrow header that ⋯ is
      // itself folded into the overflow as "More actions…") opens Runs filtered.
      await page.getByRole('button', { name: 'More actions', exact: true }).first().click();
      const runsItem = page.getByRole('menuitem', { name: 'Runs of this workflow', exact: true });
      const nested = page.getByRole('menuitem', { name: 'More actions…', exact: true });
      await runsItem.or(nested).first().waitFor();
      if (await nested.isVisible()) await nested.click();
      await runsItem.click();
      await page.getByTestId('wf-run-row').first().getByRole('button').first().click();
      // Beside the desktop list the run opens in a details pane first.
      const details = page.getByTestId('wf-inbox-details');
      await expect(details.or(page.getByTestId('wf-run-page'))).toBeVisible();
      if (await details.isVisible()) await details.getByRole('button', { name: 'Open full run', exact: true }).click();
      await expect(page.getByTestId('wf-run-page')).toBeVisible();
      await shot('workflow-run');
      await page.route(`**/api/v1/workspaces/${wsId}/goal-loops`, route => route.fulfill({ json: Array.from({ length: 12 }, (_, i) => ({
        id: `loop-${i}`, workspace_id: wsId, name: `Release readiness ${i + 1} ${'long goal title '.repeat(8)}`, definition: { summary: 'Verify every delivery condition and preserve the evidence. '.repeat(6), acceptance_criteria: [] },
        config: {}, limits: { max_iterations: 5 }, status: i % 2 ? 'running' : 'succeeded', phase: 'executing', progress_pct: i % 2 ? 50 : 100, current_iteration: 2, updated_at: '2026-09-25T12:00:00Z',
      })) }));
      await page.goto('/#/loops');
      await expect(page.locator('.loop-card')).toHaveCount(12);
      await shot('loops');
    });
  }
});

test('agent detail: RTL arrow keys follow visual tab direction', async ({ page }) => {
  await workspace(page);
  await page.goto('/#/personal-agents');
  await openFirstAgentSettings(page);
  await page.evaluate(() => document.documentElement.dir = 'rtl');
  await page.getByRole('tab', { name: 'Setup', exact: true }).focus();
  await page.keyboard.press('ArrowRight');
  await expect(page.getByRole('tab', { name: 'Memory', exact: true })).toBeFocused();
  await page.keyboard.press('ArrowLeft');
  await expect(page.getByRole('tab', { name: 'Setup', exact: true })).toBeFocused();
});

test('rooms: phone conversation keeps its header and composer in view', async ({ page }) => {
  const id = await workspace(page);
  const { ctx, base } = await apiCtx();
  const room = await (await ctx.post(`${base}/api/v1/workspaces/${id}/agent-rooms`, { data: { name: 'Long discussion' } })).json();
  await ctx.post(`${base}/api/v1/agent-rooms/${room.id}/messages`, { data: { text: 'A detailed decision with evidence. '.repeat(100) } });
  await ctx.dispose();
  await page.setViewportSize({ width: 375, height: 812 });
  await page.goto('/#/personal-agents/rooms');
  await page.getByRole('button', { name: 'Long discussion 0 agents' }).click();
  await page.getByLabel('Message to the channel').fill('Follow-up draft');
  await expectFullyInViewport(page, page.locator('.detail-title'));
  await expectFullyInViewport(page, page.getByLabel('Message to the channel'));
  await expectFullyInViewport(page, page.getByRole('button', { name: 'Send', exact: true }));
  await expect.poll(() => page.getByRole('log', { name: 'Channel messages' }).evaluate(el => el.scrollHeight > el.clientHeight)).toBe(true);
});

