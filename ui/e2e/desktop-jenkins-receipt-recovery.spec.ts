import { expect, test, type Page } from '@playwright/test';
import { standIn } from './jenkins-console-fixture';
import { apiCtx, seedWorkspace } from './seed';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block' });

test('Jenkins lost Build reply blocks another send across tabs and reloads', async ({ page, context }) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Build recovery');
  await ctx.dispose();
  await context.addInitScript(w => {
    localStorage.setItem('otto_workspace', w);
    localStorage.setItem('otto.lastSelection.jenkins.controller', 'c1');
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem('otto_firstrun_dismissed', '1');
  }, workspace);
  const errors: string[] = [];
  const accepted: unknown[] = [];
  const setup = async (tab: Page) => {
    tab.on('pageerror', e => errors.push(e.message));
    await taskTheme(tab);
    const world = await standIn(tab);
    // Register last so this intercepts the POST before the controller replies.
    // Both tabs share one simulated queue, and every GET uses the same fixture.
    await tab.route('**/api/v1/jenkins/controllers/c1/build', route => {
      const request = route.request();
      if (request.method() !== 'POST') return route.fallback();
      accepted.push(request.postDataJSON());
      return route.abort('failed');
    });
    await tab.goto('/#/ci');
    return world;
  };

  const attempt = async (tab: Page, text: string) => {
    await expect(tab.getByTestId('jk-build')).toBeVisible();
    await tab.getByTestId('jk-job-team/legacy').click();
    await tab.getByTestId('jk-build-btn').click();
    const form = tab.getByTestId('jk-params');
    const input = form.locator('[data-param="GREETING"]');
    await input.fill(text);
    await tab.getByTestId('jk-params-build').click();
    const confirm = tab.getByRole('dialog', { name: 'Build?' });
    await expect(confirm).toContainText('ci-dev');
    await expect(confirm).toContainText('legacy');
    await expect(confirm).toContainText(text);
    await confirm.getByRole('button', { name: 'Build', exact: true }).click();
    await expect(form).toContainText('Delivery unconfirmed');
    await expect(input).toHaveValue(text);
    await expect(input).toBeEditable();
    expect(accepted).toHaveLength(1);
    return form;
  };

  const first = await setup(page);
  await attempt(page, 'Synthetic greeting A');
  expect(accepted[0]).toMatchObject({
    job: 'team/legacy', confirm_name: 'team/legacy', parameters: { GREETING: 'Synthetic greeting A' },
  });
  await taskEvidence(page, 'jenkins-unknown');
  const other = await context.newPage();
  const second = await setup(other);
  await attempt(other, 'Synthetic greeting B');
  await other.close();
  await page.reload();
  const form = await attempt(page, 'Synthetic greeting C');
  await form.getByRole('button', { name: 'Record result…' }).click();
  await page.getByRole('button', { name: 'It arrived', exact: true }).click();
  await expect(form).toBeHidden();
  await page.getByRole('navigation', { name: 'Navigator' }).getByRole('button', { name: 'Home' }).click();
  const receipts = page.locator('.receipts');
  await receipts.locator('summary').click();
  await expect(receipts).toContainText('team/legacy');
  await expect(receipts).toContainText('You verified delivery');
  await expect(receipts).not.toContainText('Synthetic greeting');
  await taskEvidence(page, 'jenkins-verified');
  expect(accepted).toHaveLength(1);
  expect([...first.posts, ...second.posts]).toEqual([]);
  expect(errors).toEqual([]);
});
