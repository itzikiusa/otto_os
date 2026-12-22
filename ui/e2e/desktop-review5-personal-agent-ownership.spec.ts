import {test, expect, type Page, type Route} from '@playwright/test';
import {apiCtx, seedWorkspace} from './seed';
import type {PersonalAgent} from '../src/lib/api/types';

test.use({serviceWorkers: 'block'});
let workspaceA = '', workspaceB = '';
test.beforeAll(async () => {
  const {ctx, base} = await apiCtx();
  workspaceA = await seedWorkspace(ctx, base);
  workspaceB = await seedWorkspace(ctx, base);
  await ctx.dispose();
});
async function select(page: Page, id: string) {
  await page.evaluate(async next => {
    const path = '/src/lib/stores/workspace.svelte.ts';
    void (await import(path)).ws.select(next);
  }, id);
}
function agent(name: string): PersonalAgent {
  return {id: name, name, workspace_id: workspaceA, avatar: '', soul_md: '', provider: 'claude',
    model: '', cwd: '', browser: false, delivery: {type: 'none'}, enabled: false,
    created_at: '2026-10-05T00:00:00Z', updated_at: '2026-10-05T00:00:00Z'};
}

// Two visits to the same workspace share one request while it is in flight, so
// the obsolete reply that can still arrive late is the one for the workspace in
// between. It must not end, fail or replace the visit the user is on.
for (const completion of ['old-success-while-loading', 'old-error-while-loading', 'old-success-after-current']) {
  test(`personal agent list A-B-A preserves the current visit: ${completion}`, async ({page}) => {
    const heldA: Route[] = [], heldB: Route[] = [];
    await page.addInitScript(id => localStorage.setItem('otto_workspace', id), workspaceA);
    await page.route(`**/api/v1/workspaces/${workspaceA}/personal-agents?*`, route => { heldA.push(route); });
    await page.route(`**/api/v1/workspaces/${workspaceB}/personal-agents?*`, route => { heldB.push(route); });
    const scheduleRequests: string[] = [];
    await page.route('**/api/v1/personal-agents/*/schedules', route => {
      scheduleRequests.push(route.request().url());
      return route.fulfill({json: []});
    });
    await page.route('**/api/v1/personal-agents/*/autonomy', route => route.fulfill({json: {primary: false, proactive: false}}));
    await page.goto('/#/personal-agents');
    await expect.poll(() => heldA.length).toBe(1);
    await select(page, workspaceB);
    await expect.poll(() => heldB.length).toBe(1);
    await select(page, workspaceA);
    const loading = page.getByRole('status', {name: 'Loading personal agents'});
    await expect(loading).toBeVisible();
    const current = () => heldA[0].fulfill({json: [agent('Current agent')]});
    if (completion === 'old-success-after-current') {
      await current();
      await expect(page.getByTestId('pa-agent-switcher')).toContainText('Current agent');
    }
    const response = page.waitForResponse(r => new URL(r.url()).pathname.endsWith(`/workspaces/${workspaceB}/personal-agents`));
    // A 4xx is final: the client repeats a 503 by itself just after boot.
    await heldB[0].fulfill(completion === 'old-error-while-loading'
      ? {status: 403, json: {code: 'forbidden', message: 'Old visit failed'}}
      : {json: [{...agent('Obsolete agent'), workspace_id: workspaceB}]});
    await response;
    // Wait for the actual response handler and Svelte render, not a timed sleep.
    await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
    if (completion !== 'old-success-after-current') {
      await expect(loading).toBeVisible();
      await expect(page.getByTestId('load-error')).toHaveCount(0);
      await current();
    }
    await expect(page.getByTestId('pa-agent-switcher')).toContainText('Current agent');
    await expect(page.getByText('Obsolete agent')).toHaveCount(0);
    await expect(page.getByTestId('load-error')).toHaveCount(0);
    await expect.poll(() => scheduleRequests.some(url => url.includes('Current'))).toBe(true);
    expect(scheduleRequests.some(url => url.includes('Obsolete'))).toBe(false);
    expect([heldA.length, heldB.length]).toEqual([1, 1]);
  });
}
