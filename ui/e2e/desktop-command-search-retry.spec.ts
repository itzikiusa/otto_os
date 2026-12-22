import { test, expect } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { taskEvidence, taskTheme } from './task-evidence';
import { expectFullyInViewport } from './helpers';

test.beforeEach(async ({ page }) => taskTheme(page));

test('the pop-out keeps sessions searchable when repositories fail and retries without clearing input', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base);
  await ctx.dispose();
  await page.addInitScript(w => {
    localStorage.setItem('otto_workspace', w);
    localStorage.setItem('otto_orch_fallback', '0');
  }, workspace);
  const repo = { id: 'repo-1', workspace_id: workspace, name: 'redwood', path: '/fixture/redwood' };
  const session = { id: 'session-1', workspace_id: workspace, kind: 'agent', title: 'redwood', provider: 'shell', cwd: repo.path, meta: {} };
  await page.route('**/workspaces/*/sessions?*', route => route.fulfill({ json: [session] }));
  let fail = true;
  await page.route('**/workspaces/*/repos', route => fail
    ? route.fulfill({ status: 503, json: { message: 'Unavailable' } })
    : route.fulfill({ json: [repo] }));
  await page.setViewportSize({ width: 640, height: 500 });
  await page.goto('/#/bar');
  const input = page.getByRole('combobox', { name: 'Ask Otto or search commands', exact: true });
  await input.fill('redwood');
  const list = page.locator('#fb-listbox');
  await expect(list).toContainText('Focus redwood');
  await expect(list).not.toContainText('Open repository redwood');
  await expect(page.getByRole('status').filter({ hasText: 'Couldn’t load repositories.' })).toBeVisible();
  await taskEvidence(page, 'partial-source');
  fail = false;
  await page.getByRole('button', { name: 'Retry sources' }).click();
  await expect(list).toContainText('Open repository redwood');
  await expect(list).toContainText('Focus redwood');
  await expect(input).toHaveValue('redwood');
  await expect(input).toBeFocused();
});

for (const mode of ['auto', 'hidden', 'window', 'compact']) {
  test('workspace search recovers on ' + mode + ' and drops prior results before the next request', async ({ page }) => {
    test.setTimeout(90_000);
    const { ctx, base } = await apiCtx();
    const workspace = await seedWorkspace(ctx, base);
    await ctx.dispose();
    await page.addInitScript(({ mode, workspace }) => {
      localStorage.setItem('otto_workspace', workspace);
      localStorage.setItem('otto_bar_pref', mode === 'hidden' ? 'hidden' : 'auto');
      localStorage.setItem('otto_firstrun_dismissed', '1');
      localStorage.setItem('otto_orch_fallback', '0');
    }, { mode, workspace });
    // Reads repeat a 503 by themselves right after boot: fail until Retry.
    let failing = true;
    let calls = 0;
    await page.route('**/workspaces/*/search?*', route => {
      const q = new URL(route.request().url()).searchParams.get('q');
      if (failing) return route.fulfill({ status: 503, json: { code: 'unavailable', message: 'Temporarily unavailable' } });
      calls++;
      return route.fulfill({ json: Array.from({ length: 7 }, (_, i) =>
        ({ id: 'row-' + i, kind: 'story', title: q + ' story ' + i, actions: ['open'] })) });
    });
    const sheet = mode === 'hidden' || mode === 'compact';
    if (mode === 'compact') await page.setViewportSize({ width: 390, height: 844 });
    if (mode === 'window') {
      await page.setViewportSize({ width: 640, height: 500 });
      await page.goto('/#/bar');
    } else {
      await page.goto('/#/home');
      await expect(page.locator('h1').first()).toBeVisible({ timeout: 30_000 });
      await page.keyboard.press('Meta+k');
    }
    const input = page.getByRole('combobox', {
      name: sheet ? 'Search commands' : 'Ask Otto or search commands', exact: true,
    });
    await input.fill('sample-task-search');
    const retry = page.getByRole('button', { name: 'Retry', exact: true });
    await expectFullyInViewport(page, retry);
    await taskEvidence(page, mode + '-retry');
    failing = false;
    await retry.click();
    await expect(input).toBeFocused();
    const list = page.locator(sheet ? '#pal-listbox' : '#fb-listbox');
    await expect(list).toContainText('sample-task-search story 0');
    if (!sheet) {
      await expect(list).not.toContainText('sample-task-search story 6');
      await page.getByRole('button', { name: 'Show all 7 workspace results' }).click();
    }
    await expect(list).toContainText('sample-task-search story 6');
    const selected = list.getByRole('option', { selected: true });
    // Every surface keeps its existing Ask Otto default for free text.
    await expect(selected).toContainText('Ask Otto');
    await input.press('ArrowDown');
    await expect(selected).toContainText('sample-task-search story 0');
    await input.press('ArrowDown');
    await expect(selected).toContainText('sample-task-search story 1');
    await expectFullyInViewport(page, selected);
    await taskEvidence(page, mode + '-results');
    await input.press('ArrowUp');
    await expect(selected).toContainText('sample-task-search story 0');
    for (let i = 0; i < 6; i++) await input.press('ArrowDown');
    await expect(selected).toContainText('sample-task-search story 6');
    await expectFullyInViewport(page, selected);
    // A row may be on screen but clipped by the scrollable listbox.
    await expect(selected).toBeInViewport({ ratio: 0.99 });
    if (mode === 'compact') await taskEvidence(page, 'compact-last');
    await input.fill('different-work');
    await expect(list).not.toContainText('sample-task-search story 0');
    await expect(list).toContainText('different-work story 0');
    expect(calls).toBe(2);
  });
}
