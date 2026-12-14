import { expect, test } from '@playwright/test';
import { createHash } from 'node:crypto';
import { dailyFixture, savedTitle } from './dailyJourneyFixtures';
import { standIn } from './jenkins-console-fixture';
import { apiCtx } from './seed';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block' });

const digest = (fields: string[]) => createHash('sha256').update(JSON.stringify(fields)).digest('hex');

test('a linked Jenkins build opens on its own controller and returns once to the exact report occurrence', async ({ page }) => {
  test.setTimeout(90_000);
  await taskTheme(page);
  const failures: string[] = [];
  page.on('pageerror', e => failures.push(e.message));
  const { writes } = await dailyFixture(page, 'draft');
  const mock = await standIn(page);
  await page.route('**/api/v1/ide/projects/sample-local/security/scans/record/review-history?**', route =>
    route.fulfill({ json: { current: null, outcome: 'open', latest_event: null, events: [], next_before: null } }));

  // This tab remembers an older run on the second controller. Both have the
  // same job and both would normally land on #7, so an approximate open fails.
  const { ctx, base } = await apiCtx();
  let owner: string;
  try { owner = (await (await ctx.get(base + '/api/v1/auth/me')).json()).user.id; }
  finally { await ctx.dispose(); }
  const workspace = await page.evaluate(() => localStorage.getItem('otto_workspace'));
  expect(workspace).toBeTruthy();
  const followUp = digest(['sample-local', 'record', 'saved-item']);
  const slot = 'otto.reviewTrail.v1.' + digest([owner, workspace!, followUp]);
  await page.evaluate(key => {
    localStorage.setItem('otto.lastSelection.ci.connection', 'c1');
    sessionStorage.setItem(key, JSON.stringify({ build: { controllerId: 'c2', job: 'team/app', number: 6 } }));
  }, slot);

  const group = page.getByTestId('security-finding-group').filter({ hasText: savedTitle });
  const show = group.getByRole('button', { name: 'Show details' });
  if (await show.count()) await show.click();
  await group.getByRole('button', { name: 'Review history', exact: true }).click();
  const links = page.getByRole('group', { name: 'Linked work' });
  await expect(links).toContainText('Jenkins #6');
  await expect(links).toContainText('Build status not checked');
  expect(mock.calls.filter(c => c.includes('/build?'))).toEqual([]);
  await taskEvidence(page, 'linked-run');

  // The first attempt gets a different number. No navigation, tab changes or
  // automatic retries. A second explicit attempt gets the requested build.
  await page.route('**/api/v1/jenkins/controllers/c2/build?**', route =>
    route.fulfill({ json: { detail: { number: 7 } } }), { times: 1 });
  const open = links.getByRole('button', { name: 'Open build' });
  await open.press('Enter');
  await expect(links).toContainText('Couldn’t open this item');
  await expect(page).toHaveURL(/#\/ide\/security$/);
  expect(await page.evaluate(() => localStorage.getItem('otto.lastSelection.ci.connection'))).toBe('c1');

  await open.press('Enter');
  const build = page.getByTestId('jk-build');
  const back = page.getByRole('button', { name: 'Back to report', exact: true });
  await expect(page.getByTestId('jk-controller')).toContainText('ci-prod');
  await expect(page.getByTestId('jk-job-team/app')).toHaveClass(/selected/);
  await expect(build).toHaveAttribute('data-number', '6');
  await expect(back).toBeVisible();
  await taskEvidence(page, 'exact-run');
  await back.press('Enter');
  await expect(page).toHaveURL(/#\/ide\/security$/);
  await expect(group.locator('[data-return-here] .sec-location')).toBeFocused();
  await taskEvidence(page, 'return-to-occurrence');
  await page.goForward();
  await expect(page).toHaveURL(/#\/ci$/);
  await expect(build).toHaveAttribute('data-number', '6');
  await expect(back).toHaveCount(0);
  expect(mock.posts).toEqual([]);
  expect(writes).toEqual([]);
  expect(failures).toEqual([]);
});
