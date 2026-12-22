// The Goal form builds the spec and lands on the run page (goal.md §3.3,
// test-plan.md GL21.1); Insights hands off to the form and nothing starts until
// Start goal (GL13.1). Needs a first real run: the Workflows page must mount
// GoalHost (WorkflowsPage switch) and the goals route must exist.
import { test, expect } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';
import { GOAL_RUN, GOAL_WF, serveGoalRun } from './fixtures/goalRun';

/** ⌘K → "New goal…": the floating bar on a desktop, the palette sheet on a
 *  phone. A fresh load can swallow the first ⌘K (the bar is a lazy chunk), so
 *  press until the input has focus. */
async function newGoal(page: import('@playwright/test').Page) {
  const input = page.getByRole('combobox', { name: /^(Ask Otto or search commands|Search commands)$/ });
  await expect(async () => {
    await page.keyboard.press('Meta+k');
    await expect(input).toBeFocused({ timeout: 1_000 });
  }).toPass({ timeout: 15_000 });
  await page.keyboard.type('New goal');
  await page.getByRole('option').filter({ hasText: 'New goal' }).filter({ hasNotText: 'Ask Otto' }).first().click();
}

async function boot(page: import('@playwright/test').Page, staged?: { title: string; prompt: string }) {
  const { ctx, base } = await apiCtx();
  const ws = await seedWorkspace(ctx, base);
  await ctx.dispose();
  await page.addInitScript(({ ws, staged }) => {
    localStorage.setItem('otto_workspace', ws);
    if (staged) sessionStorage.setItem('otto:automation-draft', JSON.stringify({ target: 'goal', ...staged }));
  }, { ws, staged });
  await page.route(`**/api/v1/workspaces/${ws}/repos`, (r) => r.fulfill({ json: [{ id: 'r1', workspace_id: ws, name: 'app', path: '/src/app', remote_url: null, provider: null, git_account_id: null, created_at: '2026-11-20T09:00:00Z' }] }));
  await page.route('**/api/v1/repos/r1/branches', (r) => r.fulfill({ json: [{ name: 'main', is_current: true, upstream: null }] }));
  const started: unknown[] = [];
  await page.route(`**/api/v1/workspaces/${ws}/goals`, async (r) => {
    started.push(r.request().postDataJSON());
    await r.fulfill({ json: { workflow: { id: GOAL_WF }, run: { id: GOAL_RUN } } });
  });
  await serveGoalRun(page, ws, 'running');
  return { ws, started };
}

test('a goal from the form: criteria, where it works, Start goal lands on its run', async ({ page }) => {
  const { started } = await boot(page);
  await page.goto('/#/workflows');
  await newGoal(page);
  const form = page.getByTestId('wf-goal-form');
  await expect(form).toBeVisible();
  await page.getByTestId('wf-goal-field-goal').fill('Reject malformed rows in the CSV import');
  await expect(page.getByTestId('wf-goal-field-title')).toHaveValue('Reject malformed rows in the CSV import');
  const row = page.getByTestId('wf-goal-criterion-row').first();
  await row.getByLabel(/what must be true/).fill('The import tests pass');
  await row.getByLabel(/How criterion 1 is checked/).selectOption('command');
  await row.getByLabel(/Command for criterion 1/).fill('go test ./import/...');
  await form.getByRole('button', { name: 'Add criterion' }).click();
  const second = page.getByTestId('wf-goal-criterion-row').nth(1);
  await second.getByLabel(/what must be true/).fill('The banner reads well');
  await second.getByLabel(/How criterion 2 is checked/).selectOption('human');
  await expect(page.getByTestId('wf-goal-will')).toContainText('isolated copy of app');
  await expect(page.getByTestId('wf-goal-will')).toContainText('Nothing is committed to your branches, pushed or posted.');
  await page.getByTestId('wf-goal-start').click();
  await expect.poll(() => started.length).toBe(1);
  expect(started[0]).toMatchObject({
    title: 'Reject malformed rows in the CSV import',
    criteria: [{ id: 'c1', verify: 'command', command: 'go test ./import/...' }, { id: 'c2', verify: 'human' }],
    work: { kind: 'build', repo_id: 'r1' },
    budget: { iterations: 5, active_s: 3600 },
  });
  await expect(page).toHaveURL(new RegExp(`#/workflows/${GOAL_WF}/runs/${GOAL_RUN}$`));
  await expect(page.getByTestId('wf-run-page')).toBeVisible();
});

test('Insights hands off a goal: the form opens filled and nothing starts', async ({ page }) => {
  const { started } = await boot(page, { title: 'Cut review wait', prompt: 'Cut review wait\nMetric: wait (40m → 10m).' });
  await page.goto('/#/workflows');
  await expect(page.getByTestId('wf-goal-form')).toBeVisible();
  await expect(page.getByTestId('wf-goal-field-goal')).toHaveValue(/Metric: wait/);
  await expect(page.getByTestId('wf-goal-field-title')).toHaveValue('Cut review wait');
  await page.waitForTimeout(300); // ui-guards: allow — proves no start request follows
  expect(started).toEqual([]);
});

test('handoffs still open their form when the page was visited before', async ({ page }) => {
  await boot(page);
  // Both pages stay mounted while others show, so neither starts afresh below.
  await page.goto('/#/scheduled-tasks');
  await expect(page.getByRole('heading', { level: 1, name: 'Personal Agents' }).or(page.getByRole('heading', { level: 1, name: 'Scheduled tasks' }))).toBeVisible();
  await page.goto('/#/workflows');
  await expect(page.getByTestId('page-header').filter({ visible: true }).getByRole('tab', { name: 'Workflows' })).toBeVisible();
  const handOff = async (target: string, route: string) => {
    await page.goto('/#/insights');
    await expect(page.getByRole('heading', { level: 1, name: 'Insights' })).toBeVisible();
    await page.evaluate((target) => sessionStorage.setItem('otto:automation-draft',
      JSON.stringify({ target, title: `Handoff ${target}`, prompt: 'Cut review wait' })), target);
    await page.goto(`/#/${route}`);
  };
  await handOff('goal', 'workflows');
  await expect(page.getByTestId('wf-goal-field-title')).toHaveValue('Handoff goal');
  await page.getByRole('dialog').getByRole('button', { name: 'Close', exact: true }).click();
  await expect(page.getByTestId('wf-goal-form')).toHaveCount(0);

  await handOff('scheduled_task', 'scheduled-tasks');
  await expect(page.getByLabel('Name', { exact: true }).filter({ visible: true })).toHaveValue('Handoff scheduled_task');
  await page.goto('/#/loops');
  const discard = page.getByRole('button', { name: 'Discard', exact: true });
  await discard.or(page.getByRole('button', { name: 'New goal' })).first().waitFor();
  if (await discard.isVisible()) await discard.click();

  // An older loop's page starts a new goal in the same form.
  await page.getByRole('button', { name: 'New goal' }).click();
  await expect(page.getByTestId('wf-goal-form')).toBeVisible();
  await expect(page).toHaveURL(/#\/workflows\/runs$/);
});

test('on a phone the form is a sheet inside the viewport', async ({ page }) => {
  await boot(page);
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto('/#/workflows');
  await newGoal(page);
  await expect(page.getByTestId('wf-goal-form')).toBeVisible();
  await expectFullyInViewport(page, page.getByTestId('wf-goal-start'));
  await expectNoHorizontalOverflow(page);
});

test('all dismissals guard edited goals while auto-selected repositories stay pristine', async ({ page }) => {
  const { started } = await boot(page);
  await page.setViewportSize({ width: 375, height: 732 });
  await page.goto('/#/workflows');
  await newGoal(page);
  const form = page.getByTestId('wf-goal-form');
  await expect(form.getByLabel('Repository', { exact: true })).toHaveValue('r1');
  await page.keyboard.press('Escape');
  await expect(form).toHaveCount(0);
  await newGoal(page);
  const title = page.getByTestId('wf-goal-field-title');
  await title.fill('Budget review');
  const iterations = form.getByLabel('Iterations');
  await iterations.fill('1');
  await page.keyboard.press('Escape');
  await page.getByRole('button', { name: 'Keep editing' }).click();
  await expect(title).toHaveValue('Budget review');
  await expect(iterations).toHaveValue('1');
  const goal = page.getByTestId('wf-goal-field-goal');
  await goal.fill('Examine the error rate.');
  await page.getByRole('button', { name: 'Cancel', exact: true }).click();
  await page.getByRole('button', { name: 'Keep editing' }).click();
  await expect(goal).toHaveValue('Examine the error rate.');
  await page.getByRole('dialog').getByRole('button', { name: 'Close', exact: true }).click();
  await page.getByRole('button', { name: 'Discard', exact: true }).click();
  await expect(form).toHaveCount(0);
  expect(started).toEqual([]);
});

test('a coding template restores the repository and keeps explicit budget limits', async ({ page }) => {
  const { started } = await boot(page);
  await page.setViewportSize({ width: 810, height: 1080 });
  await page.goto('/#/workflows');
  await newGoal(page);
  const form = page.getByTestId('wf-goal-form');
  await expect(form.getByLabel('Repository', { exact: true })).toHaveValue('r1');
  await form.getByLabel('Iterations').fill('1');
  await form.getByLabel('Active time').selectOption('900');
  await form.getByRole('button', { name: 'Research', exact: true }).click();
  await expect(form.getByLabel('Iterations')).toHaveValue('1');
  await expect(form.getByLabel('Active time')).toHaveValue('900');
  await expect(form.getByRole('radio', { name: /Research/ })).toBeChecked();
  await form.getByRole('button', { name: 'Go feature' }).click();
  await expect(form.getByLabel('Repository', { exact: true })).toHaveValue('r1');
  await form.getByRole('radio', { name: /Research/ }).click();
  await form.getByRole('button', { name: 'Go feature' }).click();
  await page.getByRole('button', { name: 'Keep editing' }).click();
  await expect(form.getByRole('radio', { name: /Research/ })).toBeChecked();
  await form.getByRole('button', { name: 'Go feature' }).click();
  await page.getByRole('button', { name: 'Use template', exact: true }).click();
  await page.getByTestId('wf-goal-field-goal').fill('Add export pagination');
  expect(started).toEqual([]);
  await page.getByTestId('wf-goal-start').click();
  await expect.poll(() => started.length).toBe(1);
  expect(started[0]).toMatchObject({ work: { kind: 'build', repo_id: 'r1' }, budget: { iterations: 1, active_s: 900 } });
});

test.describe('Goal sheet on a touch screen', () => {
  test.use({ viewport: { width: 375, height: 732 }, isMobile: true, hasTouch: true });

  test('a system Back gesture protects a target-only draft and remains armed', async ({ page }) => {
    const { started } = await boot(page, { title: 'Review exports', prompt: 'Review the export path' });
    await page.goto('/#/workflows');
    const target = page.getByRole('radio', { name: /Research/ });
    await target.tap();
    await expect(target).toBeChecked();
    const sheet = await page.evaluate(() => history.state?.ottoSheet);
    expect(sheet).toBeTruthy();
    await page.goBack();
    await page.getByRole('button', { name: 'Keep editing' }).tap();
    await expect(target).toBeChecked();
    // Wait for the confirmation's own history marker to be replaced by the original sheet.
    await expect.poll(() => page.evaluate(() => history.state?.ottoSheet)).toBe(sheet);
    await page.goBack();
    await page.getByRole('button', { name: 'Discard', exact: true }).tap();
    await expect(page.getByTestId('wf-goal-form')).toHaveCount(0);
    await expect(page).toHaveURL(/#\/workflows$/);
    expect(started).toEqual([]);
  });
});
