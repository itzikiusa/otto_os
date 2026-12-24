import { expect, test, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { expectNoHorizontalOverflow, openPage } from './helpers';

// The Schedule tab's week: an agent's routines and the scheduled tasks on the
// same seven days, in the viewer's own time, across the night the clocks
// change (New York, 14 March 2027). The saved schedules are route-mocked, so no
// agent runs and the calendar stays put.

test.use({ serviceWorkers: 'block', timezoneId: 'America/New_York', locale: 'en-US' });

const AGENT = '01WEEKAGENT000000000000000';
const TASK = 'week-task';

async function setup(page: Page, more: Record<string, unknown>[] = []): Promise<void> {
  const { ctx, base } = await apiCtx();
  const ws = await seedWorkspace(ctx, base);
  await ctx.dispose();
  // Friday, 07:00 in New York.
  await page.clock.setFixedTime(new Date('2027-03-12T12:00:00Z'));
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_rail_expanded', '0');
  }, ws);
  const created = '2027-03-01T00:00:00Z';
  const task = (id: string, name: string, extra: Record<string, unknown>) => ({
    id, workspace_id: ws, name, kind: 'agent_prompt', provider: 'claude', model: '', prompt: 'Summarize.', cwd: '', skill: '',
    timezone: 'Europe/London', destination: { type: 'none' }, sandbox: 'cwd', max_retries: 0, notify_on_change: false, keep_background_jobs: false,
    enabled: true, last_run_at: null, last_status: null, created_by: null, created_at: created, updated_at: created, ...extra,
  });
  const tasks = [
    // 09:00 in London: 04:00 in New York, and 05:00 once its clocks have changed.
    task(TASK, 'Dependency scan', { schedule: { cadence: 'daily', at: '09:00' }, next_run_at: '2027-03-13T09:00:00Z' }),
    task('week-paused', 'Paused report', { schedule: { cadence: 'daily', at: '10:00' }, enabled: false, next_run_at: null }),
    ...more.map((m, i) => task(`week-more-${i}`, 'More', m)),
  ];
  const agent = {
    id: AGENT, name: 'Scout', workspace_id: ws, avatar: '', soul_md: '', provider: 'claude', model: '', cwd: '', browser: false,
    delivery: { type: 'none' }, enabled: true, chat_session_id: null, created_by: null, created_by_agent: null, created_at: created, updated_at: created,
  };
  const brief = {
    id: 'week-routine', agent_id: AGENT, schedule: { cadence: 'daily', at: '08:30' }, timezone: 'America/New_York', directive: 'Morning brief',
    enabled: true, permission: 'directed', last_run_at: null, next_run_at: '2027-03-12T13:30:00Z', created_at: created, updated_at: created,
  };
  await page.route((url) => url.pathname === `/api/v1/workspaces/${ws}/scheduled-tasks`, (r) => r.fulfill({ json: tasks }));
  await page.route('**/api/v1/scheduled-tasks/*/runs', (r) => r.fulfill({ json: [] }));
  await page.route((url) => url.pathname === `/api/v1/workspaces/${ws}/personal-agents`, (r) => r.fulfill({ json: [agent] }));
  await page.route('**/api/v1/personal-agents/*/autonomy', (r) => r.fulfill({ json: { primary: true, proactive: { enabled: false, runs_per_day: 4, max_minutes: 10 }, goals: [], rules: [] } }));
  await page.route('**/api/v1/personal-agents/*/schedules', (r) => r.fulfill({ json: [brief] }));
  await page.route('**/api/v1/personal-agents/*/runs', (r) => r.fulfill({ json: [] }));
  await page.route('**/api/v1/personal-agents/*/delegations', (r) => r.fulfill({ json: [] }));
  await page.route('**/api/v1/personal-agents/*/instructions-proposal', (r) => r.fulfill({ json: { proposal: null, can_undo: false } }));
  await page.route('**/api/v1/personal-agents/*/routines', (r) => r.fulfill({ json: { agent: { id: AGENT, name: 'Scout', enabled: true }, user_timezone: 'America/New_York', routines: [] } }));
}

const day = (page: Page, key: string) => page.getByTestId('schedule-week').locator(`[data-day="${key}"]`);
const entry = (page: Page, key: string, kind: 'routine' | 'task') => day(page, key).locator(`[data-kind="${kind}"]`);

for (const scheme of ['light', 'dark'] as const) {
  test(`routines and tasks share one week, in the viewer's time across a clock change (${scheme})`, async ({ page }, info) => {
    await setup(page);
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.addInitScript((s) => localStorage.setItem('otto_scheme', s), scheme);
    await openPage(page, 'scheduled-tasks');
    await expect(page.getByTestId('schedule-week').locator('[data-day]')).toHaveCount(7);
    await expect(page.getByText('Times in America/New_York', { exact: true })).toBeVisible();

    await expect(day(page, '2027-03-12')).toContainText('Today');
    await expect(entry(page, '2027-03-12', 'routine')).toContainText('8:30 AM');
    await expect(entry(page, '2027-03-12', 'routine')).toContainText('Morning brief');
    await expect(entry(page, '2027-03-12', 'routine')).toContainText('Scout');
    await expect(entry(page, '2027-03-12', 'task')).toHaveCount(0); // today's run is over

    await expect(entry(page, '2027-03-13', 'task')).toContainText('4:00 AM');
    await expect(entry(page, '2027-03-13', 'task')).toContainText('Dependency scan');
    await expect(day(page, '2027-03-14')).toContainText('Clocks change: 23 hours');
    await expect(entry(page, '2027-03-14', 'task')).toContainText('5:00 AM');
    await expect(entry(page, '2027-03-14', 'routine')).toContainText('8:30 AM');
    await expect(entry(page, '2027-03-18', 'task')).toContainText('5:00 AM');

    // A paused task runs on no day; the week says so and leads to it.
    await expect(page.getByTestId('schedule-week')).toContainText('1 paused task not shown.');
    await expectNoHorizontalOverflow(page);
    await page.screenshot({ path: info.outputPath(`schedule-week-${scheme}.png`) });
    await page.getByRole('button', { name: 'Show the list', exact: true }).click();
    await expect(page.locator('[data-task-id="week-paused"]')).toContainText('Paused');
  });
}

test('the week pages forward, and Week or List is remembered', async ({ page }) => {
  await setup(page);
  await openPage(page, 'scheduled-tasks');
  await expect(day(page, '2027-03-12')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Earlier week', exact: true })).toBeDisabled();
  await page.getByRole('button', { name: 'Later week', exact: true }).click();
  await expect(entry(page, '2027-03-19', 'task')).toContainText('5:00 AM');
  await page.getByRole('button', { name: 'Today', exact: true }).click();
  await expect(day(page, '2027-03-12')).toBeVisible();

  const views = page.getByTestId('schedule-view');
  await views.getByRole('button', { name: 'List', exact: true }).click();
  await expect(page.getByTestId('schedule-week')).toHaveCount(0);
  await page.reload();
  await expect(page.locator(`li[data-task-id="${TASK}"]`)).toBeVisible({ timeout: 15_000 });
  await expect(views.getByRole('button', { name: 'List', exact: true })).toHaveAttribute('aria-pressed', 'true');
  await views.getByRole('button', { name: 'Week', exact: true }).click();
  await expect(page.getByTestId('schedule-week')).toBeVisible();
});

test('an entry opens what it is: the task with its runs, the routine on its agent', async ({ page }) => {
  await setup(page);
  await openPage(page, 'scheduled-tasks');
  await entry(page, '2027-03-13', 'task').click();
  await expect(page).toHaveURL(new RegExp(`#/scheduled-tasks/${TASK}$`));
  await expect(page.locator(`li[data-task-id="${TASK}"]`)).toContainText('No runs yet');
  // Opening one task did not change the remembered view.
  expect(await page.evaluate(() => localStorage.getItem('otto.schedule.view'))).not.toBe('list');

  await page.getByTestId('schedule-view').getByRole('button', { name: 'Week', exact: true }).click();
  await entry(page, '2027-03-13', 'routine').click();
  await expect(page).toHaveURL(new RegExp(`#/personal-agents/${AGENT}/routines$`));
  await expect(page.getByTestId('pa-routines-pane')).toContainText('Morning brief');
});

test('an overdue run says since when; the ones after it keep their own times', async ({ page }) => {
  // Every 8 hours, due at 05:00 in New York: it is 07:00.
  await setup(page, [{ name: 'Inbox sweep', schedule: { cadence: 'interval', every_min: 480 }, next_run_at: '2027-03-12T10:00:00Z' }]);
  await openPage(page, 'scheduled-tasks');
  const sweep = (key: string) => day(page, key).locator('[data-task-id="week-more-0"]');
  await expect(sweep('2027-03-12')).toHaveCount(3);
  await expect(sweep('2027-03-12').nth(0)).toContainText('Due since 5:00 AM');
  await expect(sweep('2027-03-12').nth(1)).toContainText('1:00 PM');
  await expect(sweep('2027-03-12').nth(2)).toContainText('9:00 PM');
  // A week later the same steps, an hour on since the clocks changed.
  await page.getByRole('button', { name: 'Later week', exact: true }).click();
  await expect(sweep('2027-03-19').nth(0)).toContainText('6:00 AM');
  await expect(page.getByText('Due since')).toHaveCount(0);
});

test.describe('where the clock counts to 24', () => {
  test.use({ locale: 'en-GB' });
  test('times have two digits and no AM or PM', async ({ page }) => {
    await setup(page);
    await openPage(page, 'scheduled-tasks');
    await expect(entry(page, '2027-03-12', 'routine')).toContainText('08:30');
    await expect(entry(page, '2027-03-13', 'task')).toContainText('04:00');
    await expect(page.getByTestId('schedule-week')).not.toContainText(/[AP]M/);
    await page.getByTestId('schedule-view').getByRole('button', { name: 'List', exact: true }).click();
    await expect(page.locator(`li[data-task-id="${TASK}"]`)).toContainText('Daily at 09:00');
  });
});

test('on a phone the days stand one under the other', async ({ page }) => {
  await setup(page);
  await page.setViewportSize({ width: 390, height: 844 });
  await openPage(page, 'scheduled-tasks');
  const first = await day(page, '2027-03-12').boundingBox();
  const second = await day(page, '2027-03-13').boundingBox();
  expect(second!.y).toBeGreaterThanOrEqual(first!.y + first!.height - 1);
  await expectNoHorizontalOverflow(page);
});
