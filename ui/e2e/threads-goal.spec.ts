import { expect, test } from '@playwright/test';
import type { ProviderGoal, RuntimeSession } from '../src/lib/api/types';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';

interface GoalHooks {
  seed: (row: Partial<RuntimeSession>) => void;
  exchange: (id: string, prompt: string, answer: string) => void;
  goal: (id: string, goal?: ProviderGoal) => void;
}

test('provider goal and nested worker roster survive a child visit and a live goal clear', async ({ page }, ti) => {
  await page.addInitScript(() => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_workspace', 'wsp_otto');
    localStorage.removeItem('otto_threads_v1');
  });
  await page.goto('/');
  await page.waitForFunction(() => typeof (window as unknown as { __mockRuntime?: GoalHooks }).__mockRuntime?.goal === 'function');
  const objective = 'בדיקת גרסה · Verify the release on all devices and review the results. ' + '詳細'.repeat(55);
  await page.evaluate((text) => {
    const m = (window as unknown as { __mockRuntime: GoalHooks }).__mockRuntime;
    m.seed({ id: 'rt_goal', title: 'Release plan', provider: 'codex' });
    m.seed({ id: 'rt_owner', title: 'Review release', provider: 'claude', model: 'opus', status: 'working', parent_id: 'rt_goal' });
    m.seed({ id: 'rt_nested', title: 'Test phones', provider: 'codex', last_turn_status: 'failed',
      parent_id: 'rt_goal', meta: { child_of: { id: 'rt_owner', by: 'agent' } } });
    m.exchange('rt_goal', 'Check our work', 'I asked ten workers to help.');
    m.goal('rt_goal', { status: 'active', objective: text, tokens_used: 231, token_budget: 500, time_used_seconds: 60 });
    location.hash = '#/threads/rt_goal';
  }, objective);
  const pane = page.getByTestId('thread-pane-rt_goal');
  const roster = pane.getByRole('region', { name: 'Delegated work' });
  const rollup = roster.getByRole('button', { name: /Delegated work 2/ });
  const goal = pane.getByRole('region', { name: 'Codex goal' });
  const toggle = goal.getByRole('button');
  await expect(toggle).toBeVisible();
  await expect(rollup).toContainText('1 failed');
  await expect(rollup).toContainText('1 working');
  await toggle.press('Enter');
  await expect(goal.getByText(objective, { exact: true }).last()).toBeVisible();
  await expect(goal).toContainText('231 tokens used · 500 token budget');
  await expectFullyInViewport(page, toggle);
  await expectNoHorizontalOverflow(page);
  if (process.env.OTTO_E2E_SHOTS) await page.screenshot({ path: `${process.env.OTTO_E2E_SHOTS}/goal-${ti.project.name}.png` });
  const body = goal.locator('.body');
  if (await body.evaluate((el) => el.scrollHeight > el.clientHeight)) {
    await toggle.press('PageDown');
    expect(await body.evaluate((el) => el.scrollTop)).toBeGreaterThan(0);
  }
  await toggle.press('Escape');
  await expect(toggle).toHaveAttribute('aria-expanded', 'false');
  const input = pane.getByTestId('runtime-composer');
  await input.fill('Keep this draft');
  if (await rollup.getAttribute('aria-expanded') === 'false') await rollup.click();
  const owner = roster.getByTestId('thread-strip-external-rt_owner');
  const nested = roster.getByTestId('thread-strip-external-rt_nested');
  await expect(nested).toContainText('via Review release');
  await expect(owner).toContainText('opus');
  await rollup.press('ArrowDown');
  await expect(owner).toBeFocused();
  await owner.press('End');
  await expect(nested).toBeFocused();
  await nested.press('Escape');
  await expect(rollup).toBeFocused();
  await expect(owner).toBeHidden();
  await rollup.press('Space');
  await owner.click();
  const child = page.getByTestId('thread-pane-rt_owner');
  await expect(child.getByTestId('goal-summary')).toHaveCount(0);
  await child.getByRole('button', { name: 'Back to Release plan' }).click();
  await expect(input).toHaveValue('Keep this draft');
  await expect(owner).toBeVisible();
  await expect(toggle).toContainText('Active');
  await page.evaluate(() => (window as unknown as { __mockRuntime: GoalHooks }).__mockRuntime.goal('rt_goal'));
  await expect(goal).toHaveCount(0);
});
