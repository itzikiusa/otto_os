import { test, expect } from '@playwright/test';
import { expectNoHorizontalOverflow } from './helpers';

test.use({ serviceWorkers: 'block' });

test('provider catalog recovery is scoped and preview arguments preserve spaces without launching', async ({ page }) => {
  const refresh: unknown[] = [];
  const launches: string[] = [];
  const entry = { models: [{ id: 'example', label: 'Example', source: 'mock' }], stale: false, fetched_at: '2026-10-20T10:23:00Z' };
  await page.route('**/api/v1/providers/models', r => r.fulfill({ json: { providers: {
    claude: { ...entry, stale: true, last_error: 'Provider timed out' }, codex: entry,
  } } }));
  await page.route('**/api/v1/providers/models/refresh', r => {
    refresh.push(r.request().postDataJSON());
    return r.fulfill({ json: { providers: { claude: entry } } });
  });
  await page.route('**/api/v1/workspaces/*/sessions', r => {
    if (r.request().method() !== 'POST') return r.continue();
    launches.push(r.request().url());
    return r.abort();
  });
  await page.goto('/#/settings/providers');
  const health = page.getByTestId('catalog-claude');
  await expect(health).toContainText('Provider timed out');
  await health.getByRole('button').click();
  await expect(health).not.toContainText('Stale');
  expect(refresh).toEqual([{ provider: 'claude' }]);
  await expect(page.getByRole('button', { name: 'Refresh codex models' })).toHaveCount(1);
  await page.getByRole('button', { name: 'Add provider…' }).click();
  await expect(page.locator('#pv-args')).not.toBeVisible();
  await page.locator('#pv-name').fill('demo');
  await page.locator('#pv-cmd').fill('/My Apps/demo');
  await page.getByText('Arguments and optional templates').click();
  await page.locator('#pv-args').fill('--workspace {cwd} --notes "some notes"');
  await page.locator('#pv-model').fill('--model {model}');
  await page.locator('#example-model').fill('sample one');
  await page.locator('#example-cwd').fill('/Two Words');
  await expect(page.getByTestId('provider-launch').locator('code')).toHaveText([
    '"/My Apps/demo"', '"--workspace"', '"/Two Words"', '"--notes"', '"some notes"', '"--model"', '"sample one"',
  ]);
  await expectNoHorizontalOverflow(page);
  expect(launches).toEqual([]);
});

test('account failures clear previous models and connected steering supersedes the provider default', async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_workspace', 'wsp_otto');
  });
  await page.goto('/');
  await page.waitForFunction(() => '__mockRuntime' in window);
  await page.evaluate(() => {
    const mock = window.fetch.bind(window);
    let failed = true;
    window.fetch = (input, init) => {
      const path = new URL(input instanceof Request ? input.url : String(input), location.href).pathname;
      if (path.endsWith('/auth/provider-accounts')) return Promise.resolve(Response.json([
        { id: 'project', provider: 'codex', label: 'Project' }, { id: 'work', provider: 'codex', label: 'Work' },
      ]));
      if (path.endsWith('/project/models')) return Promise.resolve(Response.json([
        { id: 'work-model', label: 'First model', supported_efforts: ['high', 'persistent'] },
      ], { headers: { 'Last-Modified': 'Mon, 07 Dec 2026 10:00:00 GMT' } }));
      if (path.endsWith('/work/models')) {
        if (failed) {
          failed = false;
          return Promise.resolve(Response.json({ code: 'invalid', message: 'Read failed' }, { status: 400 }));
        }
        return Promise.resolve(Response.json([{ id: 'next-model', label: 'Second model', supported_efforts: ['low'] }]));
      }
      return mock(input, init);
    };
    const { __mockRuntime } = window as unknown as { __mockRuntime: { seed: (v: unknown) => void } };
    __mockRuntime.seed({ id: 'active', provider: 'codex', meta: { account_id: 'project' }, title: 'Status check', capabilities: { steer: true } });
    location.hash = '#/settings/agent-accounts';
  });
  await page.getByRole('combobox', { name: 'Provider', exact: true }).selectOption('codex');
  const account = page.getByRole('combobox', { name: 'codex account' });
  await account.selectOption('project');
  await expect(page.getByText('High · Persistent')).toBeVisible();
  await expect(page.locator('time[datetime="2026-12-07T10:00:00.000Z"]')).toBeVisible();
  const delivery = page.getByTestId('account-delivery');
  await expect(delivery).toContainText('Connected · Status check · Steering available');
  await page.evaluate(async () => {
    const source = '/src/lib/live.ts';
    const { appLive } = await import(source);
    appLive.dispatch({ type: 'agent_runtime_event', event: {
      sequence: 1, ts: new Date().toISOString(), session_id: 'active', type: 'provider_session.updated',
      provider_session: { status: 'running', capabilities: { steer: false } },
    } });
  });
  await expect(delivery).toContainText('Enter will Queue');
  await page.evaluate(async () => {
    const source = '/src/lib/live.ts';
    const { appLive } = await import(source);
    appLive.dispatch({ type: 'agent_runtime_event', event: {
      sequence: 2, ts: new Date().toISOString(), session_id: 'active', type: 'provider_session.updated',
      provider_session: { provider: 'grok', status: 'running', capabilities: { steer: true } },
    } });
  });
  await expect(delivery).not.toContainText('Connected');
  await account.selectOption('work');
  await expect(page.getByText('Couldn’t load models for this account.')).toBeVisible();
  await expect(page.getByText('High · Persistent')).toHaveCount(0);
  await expect(page.getByText('First model')).toHaveCount(0);
  await page.getByRole('button', { name: 'Retry', exact: true }).click();
  await expect(page.getByText('Second model')).toBeVisible();
  await expectNoHorizontalOverflow(page);
});
