import { test, expect } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { openEditor } from './workflowsUi';

test('workflow preflight identifies a broken step and cron editing preserves disabled state', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop browser only');
  const { ctx, base } = await apiCtx();
  try {
    const workspace = await seedWorkspace(ctx, base);
    const r = await ctx.post(`${base}/api/v1/workspaces/${workspace}/workflows`, { data: {
      name: 'Recovery workflow', graph: { nodes: [{ id: 'missing-url', kind: 'http_request', name: 'Missing endpoint', params: {} }], edges: [] },
    } });
    expect(r.ok(), await r.text()).toBeTruthy();
    const workflow = (await r.json()).id;
    const invalid = await ctx.post(`${base}/api/v1/workflows/${workflow}/validate`, { data: {} });
    expect(invalid.ok()).toBeTruthy();
    expect(await invalid.json()).toMatchObject({ valid: false, issues: [expect.objectContaining({ node_id: 'missing-url', field: 'url' })] });
    const trigger = await ctx.post(`${base}/api/v1/workflows/${workflow}/triggers`, { data: {
      kind: 'schedule', enabled: false, spec: { cadence: 'cron', expr: '0 9 * * 1-5', timezone: 'UTC', future_extension: 'preserved' },
    } });
    expect(trigger.ok(), await trigger.text()).toBeTruthy();
    await page.addInitScript((id) => { localStorage.setItem('otto_workspace', id); localStorage.setItem('otto_rail_expanded', '0'); }, workspace);
    await openEditor(page, workflow);
    // Validate + Triggers live in the editor header's ⋯ menu.
    await page.locator('[data-testid="page-header"]').getByRole('button', { name: 'More actions' }).click();
    await page.locator('.ctx-menu').getByRole('menuitem', { name: 'Validate', exact: true }).click();
    // The problem is named in the one line above the canvas.
    await expect(page.locator('.ed-problems')).toContainText('url');
    await page.locator('[data-testid="page-header"]').getByRole('button', { name: 'More actions' }).click();
    await page.locator('.ctx-menu').getByRole('menuitemcheckbox', { name: 'Triggers', exact: true }).click();
    await page.getByTitle('Edit trigger', { exact: true }).click();
    await page.getByLabel('Cron (5 fields)', { exact: true }).fill('15 10 * * 1-5');
    await page.getByLabel('Timezone (IANA)', { exact: true }).fill('Asia/Jerusalem');
    await page.getByRole('button', { name: 'Preview / validate', exact: true }).click();
    await expect(page.locator('.add-form')).toContainText('Next fires (Asia/Jerusalem)');
    await page.getByRole('button', { name: 'Save trigger', exact: true }).click();
    await expect(page.locator('.trig-spec')).toHaveText('Weekdays at 10:15 AM · Asia/Jerusalem');
    const saved = await (await ctx.get(`${base}/api/v1/workflows/${workflow}/triggers`)).json();
    expect(saved).toHaveLength(1);
    expect(saved[0]).toMatchObject({ enabled: false, spec: { expr: '15 10 * * 1-5', timezone: 'Asia/Jerusalem', future_extension: 'preserved' } });
  } finally { await ctx.dispose(); }
});

test('loop run exposes durable attempts and retains its pinned version after editing', async ({}, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop browser only');
  const { ctx, base } = await apiCtx();
  try {
    const workspace = await seedWorkspace(ctx, base);
    const graph = { nodes: [{ id: 'loop', kind: 'loop', name: 'Checkpointed loop', params: {
      max_iterations: 2, until: 'last.done == true', steps: [{ kind: 'transform', name: 'Result', params: { json: { done: true } } }],
    } }], edges: [] };
    const response = await ctx.post(`${base}/api/v1/workspaces/${workspace}/workflows`, { data: { name: 'Checkpoint run', graph } });
    expect(response.ok(), await response.text()).toBeTruthy();
    const workflow = (await response.json()).id;
    const started = await ctx.post(`${base}/api/v1/workflows/${workflow}/run`, { data: {} });
    expect(started.ok(), await started.text()).toBeTruthy();
    const runId = (await started.json()).id;
    await expect.poll(async () => (await (await ctx.get(`${base}/api/v1/workflow-runs/${runId}`)).json()).status, { timeout: 30_000 }).toBe('success');
    const runUrl = `${base}/api/v1/workflow-runs/${runId}`;
    const run = await (await ctx.get(runUrl)).json();
    expect(run.workflow_version).toBe(1);
    expect(run.checkpoints).toHaveLength(2);
    const step = await ctx.get(`${runUrl}/checkpoints/${encodeURIComponent('loop#1.0')}`);
    expect(step.ok(), await step.text()).toBeTruthy();
    expect((await step.json()).body).toMatchObject({ status: 'success', attempts: 1, output: { done: true, _iteration: 1 } });
    const loop = await ctx.get(`${runUrl}/checkpoints/loop`);
    expect(loop.ok(), await loop.text()).toBeTruthy();
    expect((await loop.json()).body).toMatchObject({ status: 'success', attempts: 1, output: { iterations: 1, satisfied: true } });
    const changed = await ctx.patch(`${base}/api/v1/workflows/${workflow}`, { data: { graph: { nodes: [{ id: 'next', kind: 'log', name: 'New version' }], edges: [] } } });
    expect(changed.ok(), await changed.text()).toBeTruthy();
    expect((await changed.json()).version).toBe(2);
    expect((await (await ctx.get(runUrl)).json()).workflow_version).toBe(1);
  } finally { await ctx.dispose(); }
});
