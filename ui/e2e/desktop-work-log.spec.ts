import { expect, test, type Page } from '@playwright/test';
import { apiCtx, tempDir, seedWorkspace } from './seed';
import { editing, prepare } from './agent-edit-fixture';
import { taskEvidence, taskTheme } from './task-evidence';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';

test.use({ serviceWorkers: 'block' });
async function showLog(page: Page) {
  await page.getByRole('button', { name: 'Agents actions' }).click();
  await page.getByRole('menuitem', { name: 'Session overview…' }).click();
  const modal = page.getByRole('dialog', { name: 'Session overview' });
  await modal.getByRole('button', { name: 'Work log', exact: true }).press('Enter');
  const log = modal.getByRole('region', { name: 'Work log' });
  await expect(log.getByRole('button', { name: 'Back to overview' })).toBeFocused();
  return log;
}

test('work log links loaded patches and command outcomes without revealing contents or sending prompts', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const api = base + '/api/v1';
  const dir = tempDir('otto-work-log-');
  const ws = await ctx.post(api + '/workspaces', { data: { name: 'Release review', root_path: dir } });
  expect(ws.ok()).toBeTruthy();
  const workspace = (await ws.json()).id;
  const first = await editing(ctx, api, workspace, dir, 'Release notes', 'PRIVATE PATCH');
  const created = await ctx.post(api + '/workspaces/' + workspace + '/runtime-sessions', {
    data: { provider: 'codex', cwd: dir, title: 'Desktop checks' },
  });
  expect(created.ok()).toBeTruthy();
  const id = (await created.json()).id;
  try {
    await taskTheme(page);
    await prepare(workspace, page, [first]);
    await page.setViewportSize({ width: 1380, height: 860 });
    const at = new Date().toISOString();
    const fields = { started_at: at, completed_at: at, updated_at: at, status: 'completed', title: null };
    const command = { type: 'command_execution', input: 'cargo test private-feature', exit_code: 0,
      output: 'PRIVATE OUTPUT\ntest result: ok. 12 passed; 0 failed; 3 ignored; 0 measured;' };
    await page.route('**/api/v1/runtime-sessions/' + id + '/events**', route => route.fulfill({ json: {
      kind: 'snapshot', snapshot_sequence: 104, snapshot: {
        provider_session: { status: 'ready', cwd: dir, model: null, updated_at: at, last_error: null },
        provider_thread: null, turns: [{ ...fields, id: 'one', ordinal: 1 }, { ...fields, id: 'two', ordinal: 2, status: 'interrupted' }],
        runtime_requests: [], plans: [], turn_items: [
          { ...fields, id: 'file', turn_id: 'one', ordinal: 1, type: 'file_change', file_name: dir + '/private-file', diff_str: '@@ -1 +1,2 @@\n-old\n+PRIVATE PATCH\n+new' },
          { ...fields, ...command, id: 'command', turn_id: 'one', ordinal: 2 },
          { ...fields, ...command, id: 'failed', turn_id: 'one', ordinal: 3, status: 'failed', error: 'PRIVATE ERROR' },
          { ...fields, ...command, id: 'stopped', turn_id: 'two', ordinal: 3 },
        ],
      },
    } }));
    await page.goto('/#/agents/' + first);
    await expect(page.getByText('Finished Release notes', { exact: true })).toBeVisible({ timeout: 25_000 });
    await page.getByTestId('agents-row-' + id).click({ button: 'right' });
    await page.getByRole('menuitem', { name: 'Open beside' }).click();
    await expect(page.getByTestId('runtime-thread-' + id)).toBeVisible();
    const writes: string[] = [];
    page.on('request', r => {
      if (r.method() === 'POST' && /\/(?:sessions|runtime-sessions|prompt|interrupt|reopen|input|message)$/.test(r.url())) writes.push(r.url());
    });
    const log = await showLog(page);
    await expect(log.getByRole('button', { name: /Desktop checks/ })).toBeVisible();
    await taskEvidence(page, 'work-log');
    await log.getByRole('button', { name: /Release notes/ }).press('Enter');
    await expect(log).toContainText('1 known file · +1 −1 lines');
    const checkpoints = page.getByRole('region', { name: 'File checkpoints' });
    const review = log.getByRole('button', { name: 'Review checkpoint' });
    const returnToSummary = checkpoints.getByRole('button', { name: 'Back to summary' });
    await log.getByText('Review changes (1)').press('Enter');
    await review.press('Enter');
    await expect(returnToSummary).toBeFocused();
    await expect(checkpoints.getByLabel('Recorded edit').locator('option')).toHaveCount(1);
    await expect(checkpoints).toContainText('src/version.ts');
    await expect(checkpoints).not.toContainText('private-file');
    await returnToSummary.press('Enter');
    await expect(review).toBeFocused();
    await log.getByRole('button', { name: 'Back to work log' }).click();
    await expect(log.getByRole('button', { name: /Release notes/ })).toBeFocused();
    await log.getByRole('button', { name: /Desktop checks/ }).click();
    await expect(log).toContainText('1 known file · +2 −1 lines');
    await log.getByText('Review changes (1)').press('Enter');
    await expect(log).toContainText('Turn 1 · Edit 1');
    await review.press('Enter');
    await expect(returnToSummary).toBeFocused();
    await expect(checkpoints.getByLabel('Recorded edit').locator('option')).toHaveCount(1);
    await expect(checkpoints).toContainText('private-file');
    await expect(checkpoints).not.toContainText(/src\/version.ts|PRIVATE PATCH|PRIVATE OUTPUT/);
    await taskEvidence(page, 'handoff');
    await page.setViewportSize({ width: 390, height: 844 });
    await expect(checkpoints.getByRole('button', { name: 'Preview restore' })).toBeVisible();
    await expect(checkpoints).toContainText('private-file');
    await taskEvidence(page, 'handoff-phone');
    await page.setViewportSize({ width: 1380, height: 860 });
    await returnToSummary.press('Enter');
    await expect(review).toBeFocused();
    await log.getByText(/cargo · Exit 0/).press('Enter');
    await expect(log).toContainText('Latest verified test command exit 0 · Turn 1 · Command 2');
    await expect(log).toContainText('Verified command exit 0');
    await expect(log).toContainText('12 run, 3 skipped, 0 failed');
    const failed = log.locator('details').filter({ hasText: 'Verify cargo · Failed' });
    await failed.locator('summary').click();
    await expect(failed).toContainText('Exit code unavailable. Test counts unavailable.');
    await expect(failed).not.toContainText(/Exit 0|12 run|success/i);
    const stopped = log.locator('details').filter({ hasText: 'Stopped' });
    await stopped.locator('summary').click();
    await expect(stopped).toContainText('Test counts unavailable');
    await expect(stopped).not.toContainText(/Exit 0|12 run|success/i);
    await expect(log).not.toContainText(/PRIVATE|private-feature|private-file|old\n/);
    await taskEvidence(page, 'recorded-events');
    await page.setViewportSize({ width: 390, height: 850 });
    await expectNoHorizontalOverflow(page);
    await expectFullyInViewport(page, log.getByRole('button', { name: 'Continue in session' }));
    await taskEvidence(page, 'recorded-events-phone');
    await page.setViewportSize({ width: 1380, height: 860 });
    await log.getByRole('button', { name: 'Back to work log' }).click();
    await log.getByRole('button', { name: /Release notes/ }).click();
    await log.getByRole('button', { name: 'Continue in session' }).press('Enter');
    await expect(log).toHaveCount(0);
    await expect(page.getByTestId('agents-row-' + first)).toHaveClass(/selected/);
    expect(writes).toEqual([]);
  } finally {
    await ctx.post(api + '/runtime-sessions/' + id + '/close');
    await ctx.dispose();
  }
});

test('work log keeps blocked siblings visible and rechecks selected turns after confirmation', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Scoped checks');
  const first = await editing(ctx, base + '/api/v1', workspace, tempDir('otto-checks-'), 'Scope notes', 'edited');
  const shell = await (await ctx.get(base + '/api/v1/sessions/' + first)).json();
  await ctx.dispose();
  const at = new Date().toISOString();
  const threads = [
    ['Parent', 'idle', 'completed'], ['Review', 'awaiting_permission'], ['Builder', 'working'],
    ['Release', 'idle', 'failed'], ['Archived', 'closed'], ['Sleeping', 'dormant'], ['Scheduled checks', 'idle', 'failed'],
    ['Due checks', 'idle', 'failed'],
  ].map(([title, status, last_turn_status], i) => ({
    ...shell, title, id: ('0Z' + first.slice(2, -2)) + '0' + i, provider: 'codex', status, last_turn_status,
    workspace_id: workspace, last_sequence: 1, created_at: at, last_active_at: at, access_mode: 'approval',
    meta: i >= 6 ? { resume_at: new Date(Date.now() + (i === 6 ? 3600000 : -3600000)).toISOString() } : i ? { parent_session_id: ('0Z' + first.slice(2, -2)) + '00' } : {},
  }));
  const writes: string[] = [];
  await page.route('**/api/v1/runtime-sessions', route => route.fulfill({ json: threads }));
  for (const t of threads) {
    const path = '**/api/v1/runtime-sessions/' + t.id;
    await page.route(path, route => route.fulfill({ json: t }));
    await page.route(path + '/interrupt', route => {
      writes.push('interrupt:' + t.title);
      t.status = 'idle';
      t.last_turn_status = 'interrupted';
      t.last_sequence++;
      return route.fulfill({ json: { interrupted: true } });
    });
    await page.route(path + '/reopen', route => {
      writes.push('reopen:' + t.title);
      t.status = 'idle';
      t.last_sequence++;
      return route.fulfill({ json: t });
    });
  }
  await taskTheme(page);
  await prepare(workspace, page, [first]);
  await page.setViewportSize({ width: 1400, height: 860 });
  await page.goto('/#/agents/' + first);
  await expect(page.getByTestId('agents-row-' + threads[2].id)).toBeVisible();
  const log = await showLog(page);
  const worker = (name: string) => log.getByRole('button', { name: new RegExp('^' + name + ' ') });
  await expect(worker('Review')).toContainText('Waiting');
  await expect(worker('Builder')).toContainText('Active');
  await expect(worker('Release')).toContainText('Failed');
  await expect(worker('Scheduled checks')).toContainText('Resume requested');
  await expect(worker('Due checks')).toContainText('Refresh to confirm start');
  await expect(worker('Due checks')).not.toContainText('Active');
  await expect(worker('Archived')).toHaveCount(0);
  await expect(worker('Sleeping')).toContainText('Stopped');
  await expect(log).toContainText('1 waiting · 1 failed');
  await expect(worker('Parent')).toContainText('4 workers · 1 active · 1 waiting · 1 failed · 1 stopped');
  await worker('Parent').press('Enter');
  await expect(log).toContainText('4 workers · 1 active · 1 waiting · 1 failed · 1 stopped');
  await log.getByRole('button', { name: 'Back to work log' }).press('Enter');
  await expect(worker('Parent')).toBeFocused();
  await taskEvidence(page, 'workers');
  await page.setViewportSize({ width: 390, height: 850 });
  await expectNoHorizontalOverflow(page);
  await taskEvidence(page, 'workers-phone');
  await page.setViewportSize({ width: 1400, height: 860 });
  await log.getByLabel('Select Review for stop').check();
  await log.getByLabel('Select Builder for stop').check();
  const stop = log.getByRole('button', { name: 'Stop selected turns (2)…' });
  await stop.click();
  const ask = page.getByRole('dialog', { name: 'Stop selected turns?' });
  await expect(ask).toContainText('Scoped checks · Review');
  await expect(ask).toContainText('Scoped checks · Builder');
  await ask.getByRole('button', { name: 'Cancel' }).click();
  expect(writes).toEqual([]);
  await stop.click();
  threads[2].last_sequence++;
  await ask.getByRole('button', { name: 'Stop selected turns' }).click();
  await expect(log).toContainText('1 of 2 requests accepted');
  expect(writes).toEqual(['interrupt:Review']);
  await expect(worker('Builder')).toContainText('Active');
  await worker('Builder').click();
  await log.getByRole('button', { name: 'Stop turn…' }).click();
  const individual = page.getByRole('dialog', { name: 'Stop turn?' });
  await expect(individual).toContainText('Scoped checks · Builder');
  // Even an unchanged sequence must not authorize acting on a new owner.
  const owner = threads[2].created_by;
  threads[2].created_by = 'different-worker-owner';
  await individual.getByRole('button', { name: 'Stop turn' }).click();
  await expect(log).toContainText('0 of 1 requests accepted');
  expect(writes).toEqual(['interrupt:Review']);
  await expect(log.getByRole('button', { name: 'Stop turn…' })).toHaveCount(0);
  threads[2].created_by = owner;
  await log.getByRole('button', { name: 'Back to work log' }).click();
  await worker('Sleeping').click();
  await log.getByRole('button', { name: 'Reopen thread…' }).click();
  await page.getByRole('dialog', { name: 'Reopen thread?' }).getByRole('button', { name: 'Reopen thread' }).click();
  await expect(log).toContainText('1 of 1 requests accepted');
  expect(writes).toEqual(['interrupt:Review', 'reopen:Sleeping']);
});
