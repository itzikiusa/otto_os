import { expect, test } from '@playwright/test';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';
import { agentStep, chain, createWorkflow, settled, startRun, waitRun, wfApi, type WfApi } from './workflowsFixture';
import { filterRuns, runRow, runsTab, workflowRow, workflowsTab } from './workflowsUi';

// The Runs list and the run beside it: a row leads with the workflow and one
// plain reason, a failed step is open in place, the steps that never started
// fold; the Workflows tab says what starts each workflow.

let api: WfApi;
test.beforeAll(async ({}, info) => {
  if (info.project.name === 'desktop-browser') api = await wfApi();
});
test.afterAll(async () => {
  await api?.ctx.dispose();
});
test.beforeEach(async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'not this project');
  await page.addInitScript((ws) => {
    localStorage.setItem('otto_workspace', ws as string);
    localStorage.setItem('otto_firstrun_dismissed', '1');
  }, api.ws);
});

for (const scheme of ['light', 'dark'] as const) test(`a failed run: the reason in its row, the step open in place, the rest folded (${scheme})`, async ({ page }) => {
  await page.emulateMedia({ colorScheme: scheme });
  const wf = await createWorkflow(api, `Release validation ${scheme}`, chain(
    agentStep('verify', 'Verify signature', ['fail-attempts 1 provider'], { retry: { max_attempts: 0 } }),
    agentStep('install', 'Install the build'),
    agentStep('post', 'Post the result'),
  ));
  const run = await startRun(api, wf);
  await waitRun(api, run, settled);
  await runsTab(page);

  const row = page.getByTestId('wf-runs-failed').locator(`[data-run-id="${run}"]`);
  await expect(row).toBeVisible({ timeout: 20_000 });
  await expect(row.locator('.tr-title')).toHaveText(`Release validation ${scheme}`);
  await row.locator('.tr-main').click();

  const panel = page.getByTestId('wf-inbox-details');
  await expect(panel.getByTestId('wf-run-headline')).toHaveText(/failed at step \d+$/);
  await expect(panel.getByTestId('wf-run-sub')).toContainText('Started by');
  const failed = panel.locator('[data-testid="inbox-step"][data-node-id="verify"]');
  await expect(failed).toHaveAttribute('data-status', 'error');
  await expect(failed.getByTestId('inbox-failed-step')).toBeVisible();
  await expect(failed.getByRole('button', { name: 'Copy error' })).toBeVisible();
  await expect(panel.getByTestId('inbox-run-action')).toContainText('Retry from step');

  // The steps after it never started: one line until it is opened.
  const rest = panel.getByTestId('inbox-steps-rest');
  await expect(rest).toHaveText(/2 steps didn’t run/);
  await expect(panel.getByText('Install the build')).toHaveCount(0);
  await rest.click();
  await expect(panel.getByText('Install the build')).toBeVisible();
  await expectNoHorizontalOverflow(page);
  if (process.env.OTTO_E2E_SHOTS) await page.screenshot({ animations: 'disabled', path: `${process.env.OTTO_E2E_SHOTS}/runs-failed-${scheme}.png` });

  // A step opens on the run page.
  await failed.getByRole('button', { name: /Verify signature/ }).click();
  await expect(page).toHaveURL(new RegExp(`#/workflows/${wf}/runs/${run}/verify$`));
});

test('one filter menu holds the statuses and the workflows; what narrows the list is a chip', async ({ page }) => {
  const wf = await createWorkflow(api, 'Nightly digest', chain(agentStep('a', 'Collect')));
  const run = await startRun(api, wf);
  await waitRun(api, run, settled);
  await runsTab(page);
  await expect(runRow(page, run)).toBeVisible({ timeout: 20_000 });
  await page.getByTestId('wf-runs-filter').click();
  await expectFullyInViewport(page, page.locator('.ctx-menu'), 'the filter menu');
  await page.keyboard.press('Escape');
  await filterRuns(page, 'Nightly digest');
  await filterRuns(page, 'Finished');
  await expect(page.getByTestId('wf-runs-filter')).toHaveAttribute('aria-pressed', 'true');
  await expect(runRow(page, run)).toBeVisible();
  await page.getByTestId('wf-runs-filter-status').click();
  await expect(page.getByTestId('wf-runs-filter-status')).toHaveCount(0);
  await expect(page.getByTestId('wf-runs-filter-workflow')).toContainText('Nightly digest');
  await page.getByRole('button', { name: 'Clear', exact: true }).click();
  await expect(page.getByTestId('wf-runs-filter')).toHaveAttribute('aria-pressed', 'false');

  // A narrow window keeps the search field's shared size.
  const search = page.getByTestId('wf-runs-search');
  const look = () => search.evaluate((el) => [getComputedStyle(el).fontSize, el.parentElement!.getBoundingClientRect().height]);
  const wide = await look();
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(search).toBeVisible();
  expect(await look()).toEqual(wide);
  if (process.env.OTTO_E2E_SHOTS) await page.screenshot({ animations: 'disabled', path: `${process.env.OTTO_E2E_SHOTS}/runs-narrow.png` });
});

test('the Workflows tab says what starts each workflow and follows a trigger added elsewhere', async ({ page }) => {
  const wf = await createWorkflow(api, 'Morning report', chain(agentStep('a', 'Collect')));
  await workflowsTab(page);
  const starts = workflowRow(page, wf).getByTestId('wf-row-starts');
  await expect(starts).toContainText('By hand', { timeout: 20_000 });
  const res = await api.post(`/workflows/${wf}/triggers`, { kind: 'schedule', spec: { cadence: 'daily', at: '09:00', timezone: 'UTC' } });
  expect(res).toBeTruthy();
  await expect(starts).toContainText('Every day at 9:00 AM', { timeout: 15_000 });
  await workflowRow(page, wf).getByRole('button', { name: 'Edit Morning report' }).click();
  await expect(page).toHaveURL(new RegExp(`#/workflows/${wf}$`));
});
