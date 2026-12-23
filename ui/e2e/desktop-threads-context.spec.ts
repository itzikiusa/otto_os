import { test, expect, type Locator, type Page, type Route } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { expectFullyInViewport, expectNoHorizontalOverflow, showThreadList, hideThreadList } from './helpers';

test.use({ serviceWorkers: 'block' });

/** Other specs' threads (the e2e daemon is shared) reach this page through
 *  the live event stream: Threads fetches a thread it does not hold yet
 *  (runtimeThreads.adopt) and opens on the newest. Answer those row reads
 *  404 so the page keeps to the threads this spec mocks. */
async function keepOthersOut(page: Page, ours?: RegExp): Promise<void> {
  await page.route(/\/api\/v1\/runtime-sessions\/[^/?]+$/, (route) => {
    const id = new URL(route.request().url()).pathname.split('/').at(-1)!;
    return ours?.test(id) ? route.fallback() : route.fulfill({ status: 404, json: { code: 'not_found', message: 'not in this spec' } });
  });
}

/** The thread's access as the composer's "+" menu checks it (the chip shows only off the default). */
async function expectAccess(page: Page, thread: Locator, label: string): Promise<void> {
  await thread.getByTestId('runtime-plus').click();
  await expect(page.locator('.ctx-menu').getByRole('menuitemcheckbox', { name: `Access: ${label} No prompts`, exact: true })).toHaveAttribute('aria-checked', 'true');
  await page.keyboard.press('Escape');
}

test('thread drafts, attachments and permissions stay with their owner; mobile commands open accessible drawers', async ({ page }, info) => {
  const { ctx, base } = await apiCtx();
  const workspaceId = await seedWorkspace(ctx, base);
  await ctx.dispose();
  const ids = ['focus-thread-alpha', 'focus-thread-beta'];
  const ts = '2026-11-07T08:00:00Z';
  const sessions = ids.map((id, index) => ({
    id, workspace_id: workspaceId, provider: 'claude', title: index ? 'Beta thread' : 'Alpha thread', cwd: '/tmp',
    status: 'idle', access_mode: 'approval-required', created_by: 'root', created_at: ts, last_active_at: ts,
    last_sequence: 1, parent_id: null, meta: {}, model: null,
  }));
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id);
    localStorage.removeItem('otto_threads_v1');
  }, workspaceId);
  await page.route(`**/api/v1/workspaces/${workspaceId}/runtime-sessions`, (route) => route.fulfill({ json: sessions }));
  // Threads lists every workspace's threads; keep this page to the seeded two.
  await page.route('**/api/v1/runtime-sessions', (route) => route.fulfill({ json: sessions }));
  await keepOthersOut(page, /^focus-thread-/);
  await page.route('**/api/v1/runtime-sessions/focus-thread-*/events**', (route) => route.fulfill({ json: {
    kind: 'snapshot', snapshot_sequence: 1, snapshot: {
      provider_session: { status: 'ready', cwd: '/tmp', model: null, updated_at: ts, last_error: null },
      provider_thread: null, turns: [], turn_items: [], runtime_requests: [], plans: [],
    },
  } }));
  const drafts = new Map<string, { revision: number; draft: unknown }>();
  await page.route('**/api/v1/runtime-sessions/focus-thread-*/draft', route => {
    const id = route.request().url().split('/').at(-2)!;
    const current = drafts.get(id) ?? { revision: 0, draft: null };
    if (route.request().method() === 'PUT') {
      const body = route.request().postDataJSON();
      drafts.set(id, { revision: current.revision + 1, draft: body.draft });
    }
    return route.fulfill({ json: drafts.get(id) ?? current });
  });
  const sent: { id: string; body: Record<string, unknown> }[] = [];
  await page.route('**/api/v1/runtime-sessions/focus-thread-*/prompt', (route) => {
    sent.push({ id: route.request().url().split('/').at(-2)!, body: route.request().postDataJSON() });
    return route.fulfill({ json: { sequence: 1 } });
  });
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/#/threads');
  const alpha = page.getByTestId(`runtime-thread-${ids[0]}`);
  const beta = page.getByTestId(`runtime-thread-${ids[1]}`);
  await expect(alpha).toBeVisible();
  await alpha.getByTestId('runtime-composer').fill('Alpha private draft');
  await alpha.locator('input[type=file]').setInputFiles({ name: 'alpha.png', mimeType: 'image/png', buffer: Buffer.from('image fixture') });
  await expect(alpha.getByTestId('runtime-images').getByRole('img', { name: 'alpha.png' })).toBeVisible();
  // Pick Full access from "+": it always shows its amber chip (the default or not).
  await alpha.getByTestId('runtime-plus').click();
  await page.getByRole('menuitemcheckbox', { name: 'Access: Full access No prompts', exact: true }).click();
  await page.getByRole('button', { name: 'Allow full access', exact: true }).click();
  await expect(alpha.getByTestId('runtime-access')).toContainText('Full access');
  await expectAccess(page, alpha, 'Full access');

  await page.getByTestId('threads-sidebar').getByText('Beta thread', { exact: true }).click();
  await expect(beta).toBeVisible();
  await expect(beta.getByTestId('runtime-composer')).toHaveValue('');
  await expect(beta.getByTestId('runtime-images')).toHaveCount(0);
  await expect(beta.getByTestId('runtime-access')).toContainText('Asks before acting');
  await beta.getByTestId('runtime-composer').fill('Beta message');
  await beta.getByTestId('runtime-send').click();
  await expect.poll(() => sent.length).toBe(1);
  expect(sent[0].id).toBe(ids[1]);
  // Idle send uses queue in case a turn starts on another device before arrival.
  expect(sent[0].body).toEqual({ text: 'Beta message', delivery: 'queue' });

  await page.getByTestId('threads-sidebar').getByText('Alpha thread', { exact: true }).click();
  await expect(alpha).toBeVisible();
  await expect(alpha.getByTestId('runtime-composer')).toHaveValue('Alpha private draft');
  await expect(alpha.getByTestId('runtime-images').getByRole('img', { name: 'alpha.png' })).toBeVisible();
  await expectAccess(page, alpha, 'Full access');
  // A→B→A must restore the same draft, not clear it to fix the leak.
  await alpha.getByTestId('runtime-images').getByRole('button', { name: 'Remove alpha.png' }).click();
  await alpha.getByTestId('runtime-composer').fill('');

  const toggle = page.getByTestId('open-side-panel');
  if (await toggle.getAttribute('aria-expanded') !== 'true') await toggle.click();
  await expect(toggle).toHaveAttribute('aria-expanded', 'true');
  for (const width of [1024, 390]) {
    if (width === 390) {
      // Restore the wide layout and close the desktop preference. Toggling
      // the tablet sidebar changes how much room the inspector has.
      await page.setViewportSize({ width: 1440, height: 900 });
      await expect(page.locator('.th-workspace.compact')).toHaveCount(0);
      await expect(toggle).toHaveAttribute('aria-expanded', 'true');
      await toggle.click();
      await expect(toggle).toHaveAttribute('aria-expanded', 'false');
    }
    await page.setViewportSize({ width, height: 844 });
    // The page switches to its compact layout (details as a drawer) a frame after the resize.
    await expect(page.locator('.th-workspace.compact')).toHaveCount(1);
    const details = page.getByRole('dialog', { name: 'Thread details', exact: true });
    if (width === 1024) {
      // The desktop inspector was open. Its contents carry into the tablet
      // drawer on resize, and Escape dismisses it for this layout.
      await expect(details).toBeVisible();
      await page.keyboard.press('Escape');
    }
    await expect(details).toHaveCount(0);
    const composer = alpha.getByTestId('runtime-composer');
    await composer.fill('/files');
    await composer.press('Enter');
    await expect(details).toBeVisible();
    await expect(details.getByTestId('inspector-files-tab')).toBeVisible();
    await expectFullyInViewport(page, details);
    await page.keyboard.press('Escape');
    await expect(details).toHaveCount(0);
    await expect(composer).toBeFocused();
    const sidebar = page.getByRole('dialog', { name: 'Threads', exact: true });
    if (width >= 760) {
      // Tablet width: the thread list is a column beside the conversation, not a drawer;
      // its toggle hides and shows that column.
      const column = page.getByTestId('threads-sidebar');
      await expect(column).toBeVisible();
      await hideThreadList(page);
      await expect(sidebar).toHaveCount(0);
      await showThreadList(page);
      await expect(column).toBeVisible();
    } else {
      // A phone: the list is the page; ‹ Threads goes back to it.
      await showThreadList(page);
      await expectFullyInViewport(page, page.getByTestId('threads-sidebar'));
    }
    await expectNoHorizontalOverflow(page);
    await page.screenshot({ path: info.outputPath(`threads-context-${width}.png`) });
  }
});

test('a failed initial thread list shows Retry instead of an empty composer', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const workspaceId = await seedWorkspace(ctx, base);
  await ctx.dispose();
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id);
    localStorage.removeItem('otto_threads_v1');
  }, workspaceId);
  let failed = true;
  const list = (route: Route) => failed
    ? route.fulfill({ status: 503, json: { code: 'unavailable', message: 'Thread service unavailable' } })
    : route.fulfill({ json: [] });
  // Both lists: this workspace's and every workspace's (Threads loads both).
  await page.route(`**/api/v1/workspaces/${workspaceId}/runtime-sessions`, list);
  let successfulRetries = 0;
  await page.route('**/api/v1/runtime-sessions', (route) => {
    if (!failed) successfulRetries++;
    return list(route);
  });
  await keepOthersOut(page);
  await page.goto('/#/threads');
  const error = page.getByTestId('load-error').filter({ hasText: 'Couldn’t load threads' });
  await expect(error).toBeVisible();
  await expect(page.getByTestId('new-thread-stage')).toHaveCount(0);
  failed = false;
  await error.getByRole('button', { name: 'Retry', exact: true }).click();
  await expect(error).toHaveCount(0);
  expect(successfulRetries).toBe(1);
  await expect(page.getByTestId('new-thread-stage')).toBeVisible();
});
