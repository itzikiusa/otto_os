import { test, expect } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';

let ws: string;
let otherWorkspace: string;
test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  ws = await seedWorkspace(ctx, base);
  otherWorkspace = 'Switch to ' + ws.slice(-8);
  await seedWorkspace(ctx, base, otherWorkspace);
  await ctx.dispose();
});
test.beforeEach(async ({ page }) => {
  await page.addInitScript(id => localStorage.setItem('otto_workspace', id), ws);
});

for (const width of [375, 1360]) {
  test(`failed channel reads recover in the active pane at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 800 });
    let failed = true;
    const created: unknown[] = [];
    await page.route('**/api/v1/workspaces/*/agent-rooms', r => {
      if (r.request().method() === 'POST') {
        created.push(r.request().postDataJSON());
        return r.fulfill({ json: { id: 'ch' } });
      }
      return failed ? r.fulfill({ status: 503, json: {} }) : r.fulfill({ json: [{ room: { id: 'ch', name: 'Standup' }, members: [] }] });
    });
    await page.goto('/#/personal-agents/rooms');
    const retry = page.getByRole('button', { name: 'Retry', exact: true });
    await expect(retry).toHaveCount(1);
    if (width <= 600) {
      const tabs = page.getByRole('tablist', { name: 'Personal agents view' }).getByRole('tab');
      await expect(tabs).toHaveCount(3);
      for (const tab of await tabs.all()) expect((await tab.boundingBox())!.height).toBeGreaterThanOrEqual(44);
    }
    await expect(page.getByRole('button', { name: 'New agent', exact: true })).toHaveCount(0);
    failed = false;
    await retry.click();
    await expect(page.getByTestId('pa-channel-row')).toContainText('Standup');
    await page.getByRole('tab', { name: 'Agents', exact: true }).click();
    await expect(page.getByRole('button', { name: 'New channel', exact: true })).toHaveCount(0);
    if (width === 375) {
      await page.getByRole('button', { name: 'More actions' }).click();
      await page.getByRole('menuitem', { name: 'New agent' }).click();
    } else await page.getByRole('button', { name: 'New agent', exact: true }).click();
    await page.getByRole('dialog', { name: 'New agent' }).getByRole('button', { name: 'Cancel' }).click();
    await page.getByRole('tab', { name: 'Agent channels', exact: true }).click();
    await page.getByRole('button', { name: 'New channel', exact: true }).click();
    const dialog = page.getByRole('dialog', { name: 'New channel' });
    await dialog.getByRole('textbox').press('Enter');
    await expect(dialog).toContainText('Enter a channel name.');
    await dialog.getByRole('textbox').fill('   ');
    await dialog.getByRole('button', { name: 'Create' }).click();
    await expect(dialog).toBeVisible();
    expect(created).toEqual([]);
    await dialog.getByRole('textbox').fill('Standup');
    await dialog.getByRole('button', { name: 'Create' }).click();
    await expect.poll(() => created.length).toBe(1);
    expect(created).toEqual([{ name: 'Standup' }]);
    await expectNoHorizontalOverflow(page);
  });
}

test('a paused task validates cleared times and retries only the current schedule', async ({ page }) => {
  const previews: string[] = [];
  let fail = true;
  const created: unknown[] = [];
  await page.route('**/api/v1/scheduled-tasks/preview', r => {
    const body = r.request().postDataJSON();
    previews.push(body.schedule.at);
    if (body.schedule.cadence === 'daily' && fail) return r.fulfill({ status: 503, json: {} });
    return r.fulfill({ json: { next_fire_times: ['2027-05-04T00:00:00Z'] } });
  });
  await page.route('**/api/v1/workspaces/*/scheduled-tasks', r => {
    if (r.request().method() === 'POST') {
      created.push(r.request().postDataJSON());
      return r.fulfill({ status: 503, json: {} });
    }
    return r.fulfill({ json: [] });
  });
  await page.goto('/#/scheduled-tasks');
  await page.getByRole('button', { name: 'New task' }).click();
  await page.locator('#sched-name').fill('Check queues');
  await page.locator('#sched-prompt').fill('List pending items');
  const cadence = page.locator('select').filter({ hasText: 'Interval' });
  await cadence.selectOption('daily');
  const tz = page.locator('#sched-tz');
  await tz.fill('UTC');
  const preview = page.getByTestId('sched-next-fires');
  await expect(preview).toContainText('Couldn’t preview');
  fail = false;
  await preview.getByRole('button', { name: 'Retry' }).click();
  await expect(preview).toContainText('Next fires (UTC)');
  await tz.fill('Invalid/Zone');
  await expect(page.locator('#sched-tz-err')).toBeVisible();
  await expect(preview).toHaveCount(0);
  await tz.fill('UTC');
  const time = page.locator('#sched-at');
  for (const item of ['daily', 'weekly']) {
    await cadence.selectOption(item);
    await time.fill('');
    await page.getByRole('button', { name: 'Create task' }).click();
    await expect(time).toBeFocused();
    await expect(page.locator('#sched-at-err')).toBeVisible();
    await expect(preview).toHaveCount(0);
    await time.fill('00:00');
    await expect(preview).toContainText('Next fires (UTC)');
    await expect(page.locator('#sched-at-err')).toHaveCount(0);
  }
  expect(previews).not.toContain('');
  expect(created).toHaveLength(0);
  const toggle = page.getByRole('switch', { name: 'Run on this schedule' });
  await toggle.click();
  await expect(page.getByText(/Automatic runs and report delivery/)).toBeVisible();
  await expect(preview).toContainText('If enabled (UTC)');
  await toggle.click();
  await expect(page.getByRole('button', { name: 'Create task' })).toBeVisible();
  await toggle.click();
  await page.getByRole('button', { name: 'Create paused task' }).click();
  await expect.poll(() => created.length).toBe(1);
  expect(created[0]).toMatchObject({ enabled: false, schedule: { at: '00:00', cadence: 'weekly' } });
});

test('a missing run retains the filtered queue, second page, focus and reading position', async ({ page }) => {
  await page.route('**/api/v1/workspaces/*/workflows', r => r.fulfill({ json: [{ id: 'wf1', workspace_id: ws, name: 'Verify builds' }] }));
  await page.route('**/api/v1/workspaces/*/workflow-runs?*', r => {
    const params = new URL(r.request().url()).searchParams;
    const more = !!params.get('cursor');
    const items = Array.from({ length: 30 }, (_, i) => ({
      id: 'run' + (i + (more ? 30 : 0)), workflow_id: 'wf1', workflow_name: 'Verify builds', status: 'error',
      started_at: '2026-10-12T00:00:00Z', finished_at: '2026-10-12T00:01:00Z', trigger: 'manual', error: 'missing file', message: 'Check files',
    }));
    return r.fulfill({ json: { items, next_cursor: more ? null : 'page-2' } });
  });
  await page.route('**/api/v1/workflow-runs/run48', r => r.fulfill({ status: 404, json: {} }));
  await page.goto('/#/workflows/runs');
  const failed = page.getByTestId('wf-runs-filter-failed');
  await failed.click();
  const search = page.getByTestId('wf-runs-search');
  const sent = page.waitForRequest(req => new URL(req.url()).searchParams.get('q') === 'file');
  await search.fill('file');
  await sent;
  await page.getByTestId('wf-runs-filter-workflow').click();
  const filtered = page.waitForResponse(res => new URL(res.url()).searchParams.get('workflow_id') === 'wf1');
  await page.getByRole('menuitemcheckbox', { name: 'Verify builds' }).click();
  await filtered;
  await page.getByRole('button', { name: 'Show more', exact: true }).click();
  const row = page.locator('[data-run-id="run48"] button.tr-main');
  for (const method of ['link', 'back']) {
    await row.evaluate(el => el.scrollIntoView({ block: 'center' }));
    const y = (await row.boundingBox())!.y;
    // A missing run in the split view can be opened by its deep link, too.
    await row.click();
    await expect(page.getByTestId('wf-inbox-details')).toContainText('This run no longer exists');
    await row.click({ button: 'right' });
    await page.getByRole('menuitem', { name: 'Open', exact: true }).click();
    const goBack = page.getByRole('button', { name: 'Go to Runs' });
    await expect(goBack).toBeVisible();
    if (method === 'link') await goBack.click();
    else await page.goBack();
    await expect(failed).toHaveAttribute('aria-pressed', 'true');
    await expect(search).toHaveValue('file');
    await expect(page.getByTestId('wf-runs-filter-workflow')).toContainText('Verify builds');
    await expect(row).toBeFocused();
    await expect.poll(async () => Math.abs(((await row.boundingBox())?.y ?? -99) - y)).toBeLessThan(4);
  }
  await page.getByTestId('wf-tab-workflows').click();
  await expect(search).toHaveCount(0);
  await page.getByTestId('wf-tab-runs').click();
  await expect(failed).toHaveAttribute('aria-pressed', 'true');
  await expect(search).toHaveValue('file');
  await expect(page.getByTestId('wf-runs-filter-workflow')).toHaveAttribute('aria-pressed', 'true');
  await page.getByTestId('nav-ws-switcher').filter({ visible: true }).click();
  // The switcher mounts asynchronously. With more than twelve workspaces
  // the target can be outside the first page and requires the filter.
  await expect(page.getByRole('menu', { name: 'Context menu' })).toBeVisible();
  const filter = page.getByPlaceholder('Switch workspace…');
  if (await filter.isVisible()) await filter.fill(otherWorkspace);
  await page.getByText(otherWorkspace, { exact: true }).click();
  await expect(page.getByTestId('nav-ws-switcher').filter({ visible: true })).toHaveAccessibleName(new RegExp(otherWorkspace));
  await expect(page.getByTestId('wf-runs-filter-all')).toHaveAttribute('aria-pressed', 'true');
  await expect(search).toHaveValue('');
  await expect(page.getByTestId('wf-runs-filter-workflow')).toHaveAttribute('aria-pressed', 'false');
  await expect(row).toHaveCount(0);
});

test('mock Runs applies the same status and search on both sides of a tab switch', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_firstrun_dismissed', '1');
  });
  await page.goto('/#/workflows/runs');
  const failed = page.getByTestId('wf-runs-filter-failed');
  const search = page.getByTestId('wf-runs-search');
  const rows = page.getByTestId('wf-run-row');
  await expect(page.locator('[data-testid="wf-run-row"][data-state="succeeded"]').first()).toBeVisible();
  await failed.click();
  await expect(rows).toHaveCount(2);
  await expect(page.locator('[data-testid="wf-run-row"]:not([data-state="failed"])')).toHaveCount(0);
  await search.fill('digest');
  await expect(rows).toHaveCount(1);
  await expect(rows).toHaveAttribute('data-run-id', 'wf_digest_run1');
  await page.getByTestId('wf-tab-workflows').click();
  await expect(search).toHaveCount(0);
  await page.getByTestId('wf-tab-runs').click();
  await expect(failed).toHaveAttribute('aria-pressed', 'true');
  await expect(search).toHaveValue('digest');
  await expect(rows).toHaveAttribute('data-run-id', 'wf_digest_run1');
});

test('a routines outage leaves one notice and a visible New task action on a small phone', async ({ page }, info) => {
  await page.setViewportSize({ width: 320, height: 568 });
  await page.route('**/api/v1/workspaces/*/personal-agents**', r => r.fulfill({ status: 503, json: {} }));
  await page.route('**/api/v1/workspaces/*/scheduled-tasks', r => r.fulfill({ json: [] }));
  await page.goto('/#/scheduled-tasks');
  const radar = page.getByTestId('fires-next-radar');
  await expect(radar.getByText(/Couldn’t load personal agent routines/)).toBeVisible();
  await expect(radar.getByText(/personal agent routines unavailable/i)).toHaveCount(0);
  await expect(radar.getByRole('button', { name: 'Retry' })).toHaveCount(1);
  const create = page.getByRole('button', { name: 'New task' });
  await expectFullyInViewport(page, create);
  const tabs = page.locator('.sched-page .page-header-bar [role="tab"]');
  await expect(tabs).toHaveCount(3);
  for (const control of [create, radar.getByRole('button', { name: 'Retry' }), ...await tabs.all()]) {
    expect((await control.boundingBox())!.height).toBeGreaterThanOrEqual(44);
  }
  expect(await create.evaluate(el => {
    const b = el.getBoundingClientRect();
    return el.contains(document.elementFromPoint(b.x + b.width / 2, b.bottom - 2));
  })).toBe(true);
  await page.screenshot({ path: info.outputPath('task-outage.png') });
  await create.click();
  await expect(page.locator('#sched-name')).toBeVisible();
});

test('the right-to-left dashboard keeps the traffic number before its unit', async ({ page }, info) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.addInitScript(() => {
    localStorage.setItem('otto_direction', 'rtl');
    localStorage.setItem('otto_scheme', 'dark');
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_firstrun_dismissed', '1');
  });
  await page.goto('/#/home');
  await expect(page.locator('html')).toHaveAttribute('dir', 'rtl');
  const rate = page.locator('.k8s-row').getByText('182/s', { exact: true });
  await expect(rate).toBeVisible();
  await rate.scrollIntoViewIfNeeded();
  expect(await rate.evaluate(el => {
    const text = el.firstChild!;
    const range = document.createRange();
    const x = (i: number) => {
      range.setStart(text, i); range.setEnd(text, i + 1);
      return range.getBoundingClientRect().x;
    };
    return x(0) < x(4);
  })).toBe(true);
  await page.screenshot({ path: info.outputPath('home-rtl.png') });
  const week = page.locator('[data-kind="k8s"]').getByRole('radio', { name: '7d' });
  await week.click();
  await expect(week).toBeFocused();
  const before = (await week.boundingBox())!;
  expect(Math.min(before.height, before.width)).toBeGreaterThanOrEqual(44);
  // Exercise a job disappearing without relying on the mock's background timer.
  // A collapsing row must actually reduce Today but not move the active control.
  const section = page.locator('[data-card="running"]');
  const height = (await section.boundingBox())!.height;
  await page.addStyleTag({ content: '[data-card="running"] .sec-row:last-child { display: none }' });
  await expect.poll(async () => (await section.boundingBox())!.height).toBeLessThan(height);
  expect(Math.abs((await week.boundingBox())!.y - before.y)).toBeLessThan(2);
  await expect(week).toBeFocused();
  await page.mouse.move(0, 0);
  // Focusing Ask can scroll it back into view. Measure the released space
  // relative to Ask so that browser scrolling cannot mask the layout change.
  const ask = page.getByTestId('home-ask');
  const distance = async () => (await week.boundingBox())!.y - (await ask.boundingBox())!.y;
  const held = await distance();
  await ask.focus();
  await expect(ask).toBeFocused();
  await expect.poll(distance).toBeLessThan(held - 20);
});

for (const width of [320, 1360]) {
  test(`Insights preserves the tab position and touch size at ${width}px`, async ({ page }, info) => {
    await page.setViewportSize({ width, height: 768 });
    await page.route('**/api/v1/insights/reports', route => route.fulfill({ status: 503, json: {} }));
    await page.goto('/#/insights');
    const health = page.getByRole('tab', { name: 'Health' });
    const reports = page.getByRole('tab', { name: 'Reports' });
    await expect(page.getByText(/Report history is unavailable/)).toBeVisible();
    const x = (await health.boundingBox())!.x;
    if (width === 320) {
      for (const tab of [health, reports]) expect((await tab.boundingBox())!.height).toBeGreaterThanOrEqual(44);
    }
    await health.click();
    await expect(health).toHaveAttribute('aria-selected', 'true');
    await expect.poll(async () => Math.abs((await health.boundingBox())!.x - x)).toBeLessThan(1);
    await page.screenshot({ path: info.outputPath('insights-tabs.png') });
    await reports.click();
    await expect(reports).toHaveAttribute('aria-selected', 'true');
    await expectNoHorizontalOverflow(page);
  });
}

for (const width of [375, 1440]) {
  test(`Kubernetes zoom keeps the real range through failure and picker actions at ${width}px`, async ({ page }, info) => {
    await page.setViewportSize({ width, height: 900 });
    await page.addInitScript((w) => {
      localStorage.setItem('otto_scheme', w === 375 ? 'dark' : 'light');
      localStorage.removeItem('otto_home_views');
    }, width);
    const cluster = { id: 'one', name: 'Development Europe', environment: 'dev', context_name: 'dev-eu' };
    let fail = true;
    await page.route('**/api/v1/k8s/status', r => r.fulfill({ json: {} }));
    const other = { ...cluster, id: 'two', name: 'Restricted namespace' };
    await page.route('**/api/v1/k8s/clusters', r => r.fulfill({ json: [cluster, other] }));
    await page.route('**/api/v1/k8s/monitor/overview?*', r => {
      const window = new URL(r.request().url()).searchParams.get('window');
      if (window === '7d' && fail) return r.fulfill({ status: 503, json: {} });
      return r.fulfill({ json: [{
        cluster, window, enabled: true, status: { last_ok_at: '2026-10-12T00:00:00Z', pods_failed: 1 }, health: 'degraded',
        pods: { running: 22, total: 24, pending: 1, crashloop: 1, failed: 0 }, mem: { used: 1024, pct: 25 },
        rps: window === '7d' ? 123 : 25, err_pct: 0.3, drift: [],
      }, { cluster: other, window, enabled: true, restricted: true, status: {}, health: 'healthy', drift: [] }] });
    });
    await page.goto('/#/home');
    const box = page.locator('[data-kind="k8s"]').first();
    await expect(box).toContainText('25.0/s');
    await box.getByRole('button', { name: 'Zoom in' }).click();
    for (const label of ['Running pods', 'Memory', 'Traffic', 'Errors', '1 crash', '1 pending']) await expect(box.getByText(label, { exact: true })).toBeVisible();
    await expect(box).toContainText('Missing metrics for 1 pod');
    const limited = box.locator('.k8s-row').nth(1);
    await expect(limited).toContainText('Cluster metrics require additional access.');
    await expect(limited).not.toContainText('Healthy');
    await box.getByRole('radio', { name: '7d' }).click();
    const retry = box.getByRole('button', { name: 'Retry' });
    await expect(retry).toBeVisible();
    await expect(box.locator('.reading')).toContainText('Showing 24h');
    await expect(box).toContainText('25.0/s');
    fail = false;
    await retry.click();
    await expect(box.locator('.reading')).toContainText('Showing 7d');
    await expect(box).toContainText('123/s');
    await expect(retry).toHaveCount(0);
    await expectNoHorizontalOverflow(page);
    expect(await box.locator('.k8s-row').evaluateAll(els => Math.max(...els.map(el => el.scrollWidth - el.clientWidth)))).toBeLessThanOrEqual(1);
    await page.screenshot({ path: info.outputPath('cluster-zoom.png') });
    await box.getByRole('button', { name: 'Exit zoom' }).click();
    await expect(box.getByRole('radio', { name: '7d' })).toHaveAttribute('aria-checked', 'true');
    const add = page.getByRole('button', { name: 'Add widget', exact: true });
    await add.click();
    await page.getByRole('button', { name: 'Show pinned Kubernetes' }).click();
    await expect(page.locator('[data-kind="k8s"]')).toHaveCount(1);
    await expect(box.getByRole('button', { name: 'Refresh Kubernetes' })).toBeFocused();
    await add.click();
    await page.getByRole('button', { name: /Add another Kubernetes/ }).click();
    await expect(page.locator('[data-kind="k8s"]')).toHaveCount(2);
  });

  test(`Insights explains each read and returns from settings to Health at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 900 });
    const calls = { reports: 0, health: 0, settings: 0 };
    const fail = (n: number) => ({ status: n === 1 ? 404 : 504, json: {} });
    await page.route('**/api/v1/insights/reports', r => r.fulfill(fail(++calls.reports)));
    await page.route('**/api/v1/insights/config', r => r.fulfill(fail(++calls.settings)));
    await page.route('**/api/v1/capabilities', r => r.fulfill(fail(++calls.health)));
    await page.goto('/#/insights');
    const retry = page.getByRole('button', { name: 'Retry', exact: true });
    await expect(page.getByText(/Report history is unavailable. Check that/)).toBeVisible();
    await retry.click();
    await expect(page.getByText(/Report history is unavailable. Check the connection/)).toBeVisible();
    // Right after a boot the client repeats a read that answers 504 before it
    // reports the failure (lib/daemonReads.ts), so count from the settled state.
    const reports = calls.reports;
    expect(reports).toBeGreaterThanOrEqual(2);
    expect(calls.settings).toBe(1);
    await page.getByRole('tab', { name: 'Health' }).click();
    await expect(page.getByText(/Otto could not check which features are ready/)).toBeVisible();
    await retry.click();
    await expect(page.getByText(/features are ready. Check the connection/)).toBeVisible();
    const health = calls.health;
    expect(health).toBeGreaterThanOrEqual(2);
    expect(calls.reports).toBe(reports);
    const schedule = page.getByRole('button', { name: 'Schedule settings', exact: true });
    if (await schedule.isVisible()) await schedule.click();
    else {
      await page.getByRole('button', { name: 'More actions' }).click();
      await page.getByRole('menuitem', { name: 'Schedule settings' }).click();
    }
    await expect(page.getByText(/Scheduled report times cannot be checked or edited/)).toBeVisible();
    const settings = calls.settings;
    expect(settings).toBeGreaterThanOrEqual(2);
    await retry.click();
    await expect.poll(() => calls.settings).toBeGreaterThan(settings);
    expect(calls.health).toBe(health);
    await page.goBack();
    await expect(page).toHaveURL(/#\/insights\/health$/);
    await expect(page.getByRole('tab', { name: 'Health' })).toHaveAttribute('aria-selected', 'true');
    const support = page.getByRole('button', { name: 'Download support bundle' });
    // PageHeader measures overflow on the next frame after the tab changes.
    // Assert the final placement at each width, not the pre-layout button.
    if (width > 640) await expect(support).toBeEnabled();
    else {
      await expect(support).toBeHidden();
      await page.getByRole('button', { name: 'More actions' }).click();
      await expect(page.getByRole('menuitem', { name: 'Download support bundle' })).toBeEnabled();
    }
  });
}
