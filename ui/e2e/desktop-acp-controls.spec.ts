import { test, expect, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { at, mockThread, TURNS } from './threadsReadingFixture';

test.use({ serviceWorkers: 'block' });
const id = 'acp-controls';

async function open(page: Page, items: unknown[] = []) {
  const { ctx, base } = await apiCtx();
  const workspace_id = await seedWorkspace(ctx, base);
  await ctx.dispose();
  await mockThread(page, workspace_id, id, items, TURNS);
  const row = {
    id, workspace_id, provider: 'grok', title: 'Confirm changes', cwd: '/tmp/harbor', status: 'idle',
    access_mode: 'approval-required', created_by: 'root', created_at: at(0), last_active_at: at(134),
    last_sequence: 3, parent_id: null, meta: {}, model: null, effort: 'medium',
    capabilities: { steer: true, images: true, files: false, efforts: ['low', 'medium'] },
  };
  await page.route(`**/api/v1/workspaces/${workspace_id}/runtime-sessions`, r => r.fulfill({ json: [row] }));
  await page.route('**/api/v1/runtime-sessions', r => r.fulfill({ json: [row] }));
  await page.route(`**/api/v1/runtime-sessions/${id}`, r => r.fulfill({ json: row }));
  await page.goto(`/#/threads/${id}`);
  await expect(page.getByTestId('runtime-model')).toHaveAccessibleName(/Med/);
}

async function update(page: Page, sequence: number, efforts: string[], effort: string | null, selection: { model?: string | null; access_mode?: string } = {}) {
  await page.evaluate(async ({ id, sequence, efforts, effort, selection }) => {
    const source = '/src/lib/live.ts';
    const { appLive } = await import(source);
    const ts = new Date().toISOString();
    appLive.dispatch({ type: 'agent_runtime_event', event: {
      sequence, ts, session_id: id, type: 'provider_session.updated',
      provider_session: {
        provider: 'grok', cwd: '/tmp/harbor', status: 'ready', updated_at: ts, model: null, last_error: null,
        effort, capabilities: { steer: true, images: true, files: false, efforts }, ...selection,
      },
    } });
  }, { id, sequence, efforts, effort, selection });
}

test('same-provider model and access changes follow live confirmations, without replacing a local draft pick', async ({ page }) => {
  const posts: Record<string, unknown>[] = [];
  await page.route(`**/api/v1/runtime-sessions/${id}/prompt`, r => {
    posts.push(r.request().postDataJSON());
    return r.fulfill({ json: { turn_id: 't2', sequence: 7 } });
  });
  await open(page);
  const chip = page.getByTestId('runtime-model');
  const access = page.getByTestId('runtime-access');
  await update(page, 4, ['low', 'medium'], 'low', { model: 'live-model', access_mode: 'auto-accept-edits' });
  await expect(chip).toHaveAccessibleName(/live[- ]model/i);
  await expect(access).toContainText('Auto-accept edits');
  const composer = page.getByTestId('runtime-composer');
  await composer.fill('/permissions');
  await page.getByTestId('runtime-send').click();
  await page.locator('.ctx-menu').getByRole('menuitemcheckbox', { name: 'Asks before acting' }).click();
  expect(posts).toHaveLength(0);
  await update(page, 5, ['medium'], 'medium', { model: null, access_mode: 'full-access' });
  await expect(chip).not.toHaveAccessibleName(/live[- ]model/i);
  await expect(access).toContainText('Asks before acting');
  await page.getByTestId('threads-thread-menu').click();
  await page.locator('.ctx-menu').getByRole('menuitem', { name: 'View', exact: true }).click();
  await page.locator('.ctx-submenu').getByRole('menuitem', { name: 'Agent setup…' }).click();
  const setup = page.getByTestId('agent-setup');
  await expect(setup.locator('dl[aria-label="Session settings"]')).toContainText('Full access');
  await expect(setup.getByTestId('pending-agent-setup')).toContainText('Asks before acting');
  await expect(setup).not.toContainText('live-model');
  await page.keyboard.press('Escape');
  expect(posts).toHaveLength(0);
  await composer.fill('Keep this supervised');
  await page.getByTestId('runtime-send').click();
  await expect.poll(() => posts.length).toBe(1);
  expect(posts[0].access_mode).toBe('approval-required');
  expect(posts[0]).not.toHaveProperty('model');
  await update(page, 6, ['medium'], 'medium', { model: 'picked', access_mode: 'approval-required' });
  await expect(chip).toHaveAccessibleName(/picked/i);
  await expect(access).toContainText('Asks before acting');
});

test('a live ACP menu and its next prompt use only effective reasoning levels', async ({ page }) => {
  const posts: { effort?: string }[] = [];
  await page.route(`**/api/v1/runtime-sessions/${id}/prompt`, r => {
    posts.push(r.request().postDataJSON());
    return r.fulfill({ json: { turn_id: 't2', sequence: 4 } });
  });
  await open(page);
  const chip = page.getByTestId('runtime-model');
  await chip.click();
  const levels = page.getByTestId('picker-effort');
  await expect(levels.getByRole('button', { name: 'Medium' })).toHaveAttribute('aria-pressed', 'true');
  await update(page, 4, ['medium', 'high'], 'medium');
  await levels.getByRole('button', { name: 'High', exact: true }).click();
  await page.keyboard.press('Escape');
  const composer = page.getByTestId('runtime-composer');
  await composer.fill('Apply high');
  await page.getByTestId('runtime-send').click();
  await expect.poll(() => posts[0]?.effort).toBe('high');
  await expect(chip).toHaveAccessibleName(/Med/);
  await update(page, 5, ['high', 'xhigh'], 'high');
  await expect(chip).toHaveAccessibleName(/High/);
  await chip.click();
  await expect(levels.getByRole('button', { name: 'Medium' })).toHaveCount(0);
  await levels.getByRole('button', { name: 'Extra High' }).click();
  await update(page, 6, [], null);
  await expect(levels).toHaveCount(0);
  await expect(chip).not.toHaveAccessibleName(/High/);
  await page.keyboard.press('Escape');
  await composer.fill('Use default');
  await page.getByTestId('runtime-send').click();
  await expect.poll(() => posts.length).toBe(2);
  expect(posts[1]).not.toHaveProperty('effort');
});

test('only a refused steer can restore its text and attachment for retry', async ({ page }) => {
  const bytes = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+aNoQAAAAASUVORK5CYII=';
  await page.route(`**/api/v1/runtime-sessions/${id}/attachments/image1`, r => r.fulfill({ contentType: 'image/png', body: Buffer.from(bytes, 'base64') }));
  await open(page, ['completed', 'pending', 'failed', 'interrupted'].map((status, ordinal) => ({
    id: 'steer' + ordinal, status, ordinal, type: 'user_message', text: 'Prompt ' + ordinal, turn_id: 't1',
    title: null, started_at: at(10), completed_at: at(11), updated_at: at(11),
    attachments: status === 'failed' ? [{ id: 'image1', name: 'test.png', mime: 'image/png', kind: 'image' }] : [],
  })));
  const retry = page.getByRole('button', { name: 'Restore for retry' });
  await expect(retry).toHaveCount(1);
  await expect(page.locator('[data-rt-msg="steer1"]')).toContainText('Waiting for delivery confirmation');
  await expect(page.locator('[data-rt-msg="steer3"]')).toContainText('Delivery unconfirmed');
  await retry.click();
  await expect(page.getByTestId('runtime-composer')).toHaveValue('Prompt 2');
  await expect(page.getByRole('button', { name: /Remove.*test.png/ })).toBeVisible();
});
