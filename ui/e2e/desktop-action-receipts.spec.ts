import { expect, test, type Page } from '@playwright/test';
import { taskEvidence, taskTheme } from './task-evidence';
import { agentStep, chain, createWorkflow, wfApi } from './workflowsFixture';

test.use({ serviceWorkers: 'block' });

async function openReceipts(page: Page) {
  await page.goto('/#/home');
  const receipts = page.locator('.receipts');
  const summary = receipts.locator('summary');
  await expect(summary).toBeVisible();
  // Home stays mounted between visits, so the card can still be open.
  if (!(await receipts.evaluate(el => (el as HTMLDetailsElement).open))) await summary.press('Enter');
  await expect(receipts).toHaveAttribute('open');
  return receipts;
}

test('receipt after a lost run response prevents repeat submissions across reloads and browser tabs', async ({ page, context }) => {
  const api = await wfApi('Receipt test');
  const graph = chain(agentStep('one', 'Preview changes'));
  graph.nodes[0].params = { inputs: [{ key: 'msg', label: 'Release notes' }] };
  const workflow = await createWorkflow(api, 'Release review', graph);
  await taskTheme(page);
  await context.addInitScript(w => {
    localStorage.setItem('otto_workspace', w);
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem('otto_firstrun_dismissed', '1');
  }, api.ws);
  let accepted = 0;
  await context.route('**/workflows/' + workflow + '/run', async route => {
    // Submit to the isolated daemon with a fake step, then lose the HTTP
    // response AFTER the server has already accepted the request.
    const result = await route.fetch();
    expect(result.ok()).toBe(true);
    accepted++;
    return route.abort('failed');
  });
  const start = async (tab: Page, text: string) => {
    if (!tab.url().endsWith('#/workflows/' + workflow)) await tab.goto('/#/workflows/' + workflow);
    await tab.getByTestId('page-header').first().getByRole('button', { name: 'Run…' }).click();
    const form = tab.getByTestId('wf-start-form');
    await form.getByTestId('wf-start-field-msg').fill(text);
    await tab.getByTestId('wf-start-run').click();
    await expect(form).toContainText('Delivery unconfirmed');
    await expect(form.getByTestId('wf-start-field-msg')).toBeEditable();
    await expect(form.getByTestId('wf-start-field-msg')).toHaveValue(text);
    return form;
  };
  await start(page, 'private draft A');
  expect(accepted).toBe(1);
  await taskEvidence(page, 'lost');
  const second = await context.newPage();
  await start(second, 'private draft B');
  await second.close();
  expect(accepted).toBe(1);
  await page.getByRole('dialog').getByRole('button', { name: 'Cancel' }).click();
  const card = await openReceipts(page);
  await expect(card).toContainText('Outcome unknown');
  await expect(page.getByText(/1 receipt to check/)).toBeVisible();
  await expect(card).not.toContainText('private draft');
  await taskEvidence(page, 'unknown', true);
  await page.reload();
  await page.locator('.receipts summary').click();
  await expect(card).toContainText('Outcome unknown');
  await card.getByRole('button', { name: 'Open destination' }).click();
  await expect(page).toHaveURL(new RegExp('workflows/' + workflow + '$'));
  await start(page, 'private draft C');
  expect(accepted).toBe(1);
  await page.getByRole('dialog').getByRole('button', { name: 'Cancel' }).click();
  await openReceipts(page);
  await card.getByRole('button', { name: 'Record result…' }).click();
  await taskEvidence(page, 'verify', true);
  await page.getByRole('button', { name: 'It arrived', exact: true }).click();
  await expect(card).toContainText('You verified delivery');
  await expect(card.getByRole('button', { name: 'Record result…' })).toHaveCount(0);
  expect(accepted).toBe(1);
  const runs = await api.get<{ id: string }[]>('/workflows/' + workflow + '/runs?summary=true');
  expect(runs).toHaveLength(1);
  await api.ctx.dispose();
});

test('receipt for a confirmed PR review returns to the exact mock repository and PR without submitting', async ({ page }) => {
  await taskTheme(page);
  await page.addInitScript(() => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_workspace', 'wsp_otto');
    localStorage.setItem('otto_rail_expanded', '0');
  });
  await page.setViewportSize({ width: 1600, height: 950 });
  await page.goto('/#/git/rep_otto/pr/51');
  await expect(page.locator('.prd-title')).toContainText('VIP program');
  const review = page.locator('.prd-actions').getByTestId('pr-review');
  await review.click();
  await page.locator('.ctx-menu').getByText('Approve…', { exact: true }).click();
  await page.getByRole('dialog').getByRole('button', { name: 'Approve PR' }).click();
  await expect(review).toHaveText(/Approved/);
  const card = await openReceipts(page);
  await expect(card).toContainText('PR #51');
  await expect(card).toContainText('Accepted');
  await page.locator('.toast').first().waitFor({ state: 'hidden' });
  await card.scrollIntoViewIfNeeded();
  await taskEvidence(page, 'accepted', true);
  await card.getByRole('button', { name: 'Open destination' }).click();
  await expect(page.locator('.prd-title')).toContainText('VIP program');
  await expect(review).toHaveText(/Approved/);
});

test('receipt storage unavailable allows an explicit one-off send and keeps uncertainty in this window', async ({ page }) => {
  const api = await wfApi('One-off receipt');
  const graph = chain(agentStep('one', 'Preview changes'));
  graph.nodes[0].params = { inputs: [{ key: 'msg', label: 'Release notes' }] };
  const workflow = await createWorkflow(api, 'Offline review', graph);
  await api.ctx.dispose();
  await taskTheme(page);
  await page.addInitScript(w => {
    localStorage.setItem('otto_workspace', w);
    const original = IDBFactory.prototype.open;
    IDBFactory.prototype.open = function(name, version) {
      if (name === 'otto-action-receipts') throw new DOMException('Storage blocked', 'SecurityError');
      return original.call(this, name, version);
    };
  }, api.ws);
  let attempts = 0;
  await page.route('**/workflows/' + workflow + '/run', route => {
    attempts++;
    return route.abort('failed');
  });
  await page.goto('/#/workflows/' + workflow);
  await page.getByTestId('page-header').first().getByRole('button', { name: 'Run…' }).click();
  const form = page.getByTestId('wf-start-form');
  const submit = page.getByTestId('wf-start-run');
  await form.getByTestId('wf-start-field-msg').fill('private draft');
  await submit.click();
  const prompt = page.getByRole('dialog', { name: 'Send without a saved receipt?' });
  await expect(prompt).toContainText('only check for duplicate submissions in this window');
  await taskEvidence(page, 'storage');
  expect(attempts).toBe(0);
  await prompt.getByRole('button', { name: 'Cancel', exact: true }).click();
  await expect(form).toContainText('Nothing was sent');
  expect(attempts).toBe(0);
  await submit.click();
  await prompt.getByRole('button', { name: 'Send once' }).click();
  await expect(form).toContainText('Delivery unconfirmed');
  expect(attempts).toBe(1);
  await submit.click();
  await expect(prompt).toBeHidden();
  await expect(form).toContainText('Delivery unconfirmed');
  await form.getByRole('button', { name: 'Record result…' }).click();
  await page.getByRole('button', { name: 'It wasn’t sent', exact: true }).click();
  await expect(form).toContainText('You can edit and submit again');
  await expect(form.getByTestId('wf-start-field-msg')).toHaveValue('private draft');
  expect(attempts).toBe(1);
});
