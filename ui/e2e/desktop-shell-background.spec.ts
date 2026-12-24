import { test, expect } from '@playwright/test';
import { existsSync, realpathSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { apiCtx, seedWorkspace, tempDir } from './seed';
import { openPage, expectFullyInViewport } from './helpers';

test('background jobs are opt-in and persist only for scheduled shell tasks', async ({ page }, info) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base);
  const name = 'Daily export';
  const endpoint = `${base}/api/v1/workspaces/${workspace}/scheduled-tasks`;
  const data = { name, prompt: 'echo demo', provider: 'shell', enabled: false,
    schedule: { cadence: 'interval', every_min: 60 }, destination: { type: 'none' } };
  const invalid = await ctx.post(endpoint, { data: { ...data, provider: 'claude', keep_background_jobs: true } });
  expect(invalid.status()).toBe(400);
  const created = await ctx.post(endpoint, { data });
  expect(created.ok(), await created.text()).toBeTruthy();
  const task = await created.json();
  expect(task.keep_background_jobs).toBe(false);
  const taskUrl = `${base}/api/v1/scheduled-tasks/${task.id}`;
  await page.addInitScript(({ workspace, theme }) => {
    localStorage.setItem('otto_workspace', workspace);
    localStorage.setItem('otto_scheme', theme);
    localStorage.setItem('otto.schedule.view', 'list');
  }, { workspace, theme: info.project.name === 'desktop-webkit' ? 'light' : 'dark' });
  await openPage(page, 'scheduled-tasks');
  const edit = async () => {
    await page.getByRole('button', { name: 'More actions for ' + name }).click();
    await page.getByRole('menuitem', { name: /Edit/ }).click();
  };
  const toggle = page.getByRole('switch', { name: 'Keep background jobs running after success' });
  await edit();
  await expect(toggle).toHaveAttribute('aria-checked', 'false');
  await toggle.press('Space');
  await expect(toggle).toHaveAttribute('aria-checked', 'true');
  await expectFullyInViewport(page, toggle);
  await page.screenshot({ path: info.outputPath('enabled.png') });
  const saved = page.waitForResponse(r => r.url().endsWith('/scheduled-tasks/' + task.id) && r.request().method() === 'PATCH');
  await page.getByRole('button', { name: 'Save changes' }).click();
  expect(await (await saved).json()).toMatchObject({ keep_background_jobs: true, enabled: false });
  await page.reload();
  await edit();
  await expect(toggle).toHaveAttribute('aria-checked', 'true');
  await page.setViewportSize({ width: 390, height: 850 });
  await toggle.scrollIntoViewIfNeeded();
  await toggle.click();
  await expect(toggle).toHaveAttribute('aria-checked', 'false');
  await expectFullyInViewport(page, toggle);
  await page.screenshot({ path: info.outputPath('default.png') });
  const save = page.getByRole('button', { name: 'Save changes' });
  await save.scrollIntoViewIfNeeded();
  await expectFullyInViewport(page, save);
  await page.screenshot({ path: info.outputPath('save-narrow.png') });
  const disabled = page.waitForResponse(r => r.url().endsWith('/scheduled-tasks/' + task.id) && r.request().method() === 'PATCH');
  await save.click();
  expect(await (await disabled).json()).toMatchObject({ keep_background_jobs: false, enabled: false });
  await expect(toggle).toHaveCount(0);
  const reset = await ctx.patch(taskUrl, { data: { keep_background_jobs: true } });
  expect(await reset.json()).toMatchObject({ keep_background_jobs: true });
  const switched = await ctx.patch(taskUrl, { data: { provider: 'claude' } });
  expect(await switched.json()).toMatchObject({ keep_background_jobs: false });
  const refused = await ctx.patch(taskUrl, { data: { keep_background_jobs: true } });
  expect(refused.status()).toBe(400);
  await ctx.dispose();
});

test('only an opted-in successful shell leaves its background job running', async ({ page }, info) => {
  const { ctx, base } = await apiCtx();
  const root = realpathSync(tempDir('otto-shell-background-'));
  const marker = (file: string) => existsSync(join(root, file));
  const ws = await ctx.post(base + '/api/v1/workspaces', { data: { name: 'Shell checks', root_path: root } });
  expect(ws.ok(), await ws.text()).toBeTruthy();
  const workspace = (await ws.json()).id;
  // Each disposable job signals readiness before the foreground command
  // exits. A single release after all four outcomes avoids a timing race.
  // Even if the test aborts, each process has a bounded lifetime.
  const cases = [
    { name: 'Default cleanup', key: 'default', result: 'succeeded' },
    { name: 'Failed export', key: 'failed', result: 'failed' },
    { name: 'Stopped export', key: 'stopped', result: 'cancelled' },
    { name: 'Daily export', key: 'retained', result: 'succeeded' },
  ] as const;
  const report = page.getByRole('dialog', { name: /Report/ });
  const note = 'This result covers the foreground command. Background jobs may still be running.';
  const closeReport = report.getByRole('button', { name: 'Close', exact: true }).last();
  const tasks = [];
  for (const item of cases) {
    const { name, key } = item;
    const finish = key === 'stopped' ? 'sleep 20' : key === 'failed' ? 'exit 7' : 'exit 0';
    const prompt = [
      '( i=0; touch ' + key + '.ready; while [ ! -e release ] && [ "$i" -lt 600 ]; do sleep 0.1; i=$((i+1)); done; [ -e release ] && touch ' + key + '.done ) >/dev/null 2>&1 &',
      'i=0; while [ ! -e ' + key + '.ready ] && [ "$i" -lt 100 ]; do sleep 0.05; i=$((i+1)); done',
      '[ -e ' + key + '.ready ] || exit 8',
      finish,
    ].join('\n');
    const created = await ctx.post(base + '/api/v1/workspaces/' + workspace + '/scheduled-tasks', { data: {
      name, prompt, provider: 'shell', cwd: root, enabled: false, max_retries: 0,
      schedule: { cadence: 'interval', every_min: 60 }, destination: { type: 'none' },
      ...(key === 'default' ? {} : { keep_background_jobs: true }),
    } });
    expect(created.ok(), await created.text()).toBeTruthy();
    tasks.push({ ...item, id: (await created.json()).id as string });
  }
  await page.addInitScript(({ workspace, theme }) => {
    localStorage.setItem('otto_workspace', workspace);
    localStorage.setItem('otto_scheme', theme);
    localStorage.setItem('otto.schedule.view', 'list');
  }, { workspace, theme: info.project.name === 'desktop-webkit' ? 'light' : 'dark' });
  try {
    await openPage(page, 'scheduled-tasks');
    for (const { id, key, result } of tasks) {
      const row = page.locator('[data-task-id="' + id + '"]');
      await expect(row.getByText('Background jobs may continue after success')).toHaveCount(key === 'default' ? 0 : 1);
      await row.getByRole('button', { name: 'Run once' }).click();
      await expect.poll(() => marker(key + '.ready')).toBe(true);
      if (key === 'stopped') {
        await row.getByRole('button', { name: 'More actions for this run' }).click();
        await page.getByRole('menuitem', { name: /Stop run/ }).click();
        await page.getByRole('button', { name: 'Stop run', exact: true }).click();
      }
      await expect(row.locator('.run [data-status="' + result + '"]')).toBeVisible();
      await expect(row.getByText(/Status covers the foreground command only/)).toHaveCount(key === 'default' ? 0 : 1);
      if (key === 'default' || key === 'failed') {
        await row.getByRole('button', { name: 'View report' }).click();
        await expect(report.locator('.report-md')).toBeVisible();
        await expect(report).not.toContainText(note);
        await closeReport.click();
        await expect(report).toHaveCount(0);
      }
      expect(marker(key + '.done')).toBe(false);
    }
    writeFileSync(join(root, 'release'), '');
    await expect.poll(() => marker('retained.done')).toBe(true);
    // Let the transient Stop message clear before capturing the final statuses.
    await expect(page.getByText('Stopping the run…', { exact: true })).toHaveCount(0);
    await page.screenshot({ path: info.outputPath('results.png') });
    await page.setViewportSize({ width: 390, height: 850 });
    const policy = page.getByText(/Status covers the foreground command only/);
    await policy.scrollIntoViewIfNeeded();
    await expectFullyInViewport(page, policy);
    await page.screenshot({ path: info.outputPath('results-narrow.png') });
    await page.getByRole('button', { name: 'View report' }).click();
    await expect(report).toContainText(note);
    await report.getByText(/This result covers the foreground command/).scrollIntoViewIfNeeded();
    await expectFullyInViewport(page, closeReport);
    await page.screenshot({ path: info.outputPath('report-narrow.png') });
    await closeReport.click();
    await expect(report).toHaveCount(0);
    expect(cases.filter(({ key }) => marker(key + '.done')).map(item => item.key)).toEqual(['retained']);
  } finally {
    if (!marker('release')) writeFileSync(join(root, 'release'), '');
    await ctx.dispose();
  }
});
