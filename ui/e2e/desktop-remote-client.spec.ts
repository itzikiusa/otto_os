import { randomUUID } from 'node:crypto';
import { test, expect, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace, seedShellSession, tempDir } from './seed';
import { expectFullyInViewport, openNewSessionSheet } from './helpers';
import { taskTheme, taskEvidence } from './task-evidence';

test.use({ serviceWorkers: 'block' });
let alpha: string, beta: string;
let first: string, second: string, sessionId: string, threadId: string;
test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  try {
    // Fully parallel runs can repeat beforeAll in the same worker.
    const suffix = randomUUID().slice(-12);
    alpha = `Pane Alpha ${suffix}`;
    beta = `Pane Beta ${suffix}`;
    first = await seedWorkspace(ctx, base, alpha);
    // Exercise the filtered 12-row workspace menu even in an isolated run.
    for (let i = 0; i < 14; i++) await seedWorkspace(ctx, base, `Pane workspace ${i} ${suffix}`);
    second = await seedWorkspace(ctx, base, beta);
    sessionId = await seedShellSession(ctx, base, first);
    const thread = await ctx.post(base + '/api/v1/workspaces/' + first + '/runtime-sessions', {
      data: { provider: 'codex', cwd: tempDir('otto-remote-thread-'), title: 'Remote draft' },
    });
    expect(thread.ok(), await thread.text()).toBeTruthy();
    threadId = (await thread.json()).id;
  } finally { await ctx.dispose(); }
});

test.beforeEach(async ({ page }) => {
  await taskTheme(page);
  await page.setViewportSize({ width: 1240, height: 800 });
  await page.addInitScript(id => {
    if (!localStorage.getItem('otto_workspace')) localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_firstrun_dismissed', '1');
  }, first);
});

async function focused(page: Page, mode: 'sessions' | 'threads') {
  await expect(page.locator('html')).toHaveAttribute('data-otto-pane', mode);
  const bar = page.getByRole('group', { name: 'Remote computer', exact: true });
  await expect(bar).toContainText(new URL(page.url()).host);
  await expect(page.locator('.shell-main > .sidebar, .shell > .mtopbar, [data-testid="floating-bar"]')).toHaveCount(0);
  await page.evaluate(() => { location.hash = '#/settings'; });
  await expect.poll(() => new URL(page.url()).hash.split('/').slice(0, 2).join('/')).toBe(mode === 'sessions' ? '#/agents' : '#/threads');
  await page.keyboard.press('Meta+,');
  await page.keyboard.press('Meta+k');
  await expect(page.getByRole('combobox', { name: 'Search commands' })).toHaveCount(0);
}

test('sessions stay on the selected computer through workspace changes, cancellation and creation', async ({ page }) => {
  const writes: string[] = [];
  page.on('request', req => {
    const path = new URL(req.url()).pathname;
    if (req.method() === 'POST' && path.endsWith('/sessions')) writes.push(path);
  });
  await page.goto('/?ottoPane=sessions#/agents');
  await focused(page, 'sessions');
  await expect(page.getByTestId('agents-row-' + sessionId)).toBeVisible();
  // Capture the deterministic fake runtime instead of a shell prompt.
  await page.getByTestId('agents-row-' + threadId).click();
  await expect(page.getByTestId('runtime-thread-' + threadId)).toBeVisible();
  await taskEvidence(page, 'sessions');
  const workspace = page.getByTestId('remote-workspace');
  await expect(workspace).toContainText(alpha);
  await workspace.press('Enter');
  await expectFullyInViewport(page, page.locator('.ctx-menu'));
  await page.getByPlaceholder('Switch workspace…').fill(beta);
  await page.locator('.ctx-menu').getByText(beta, { exact: true }).click();
  await expect(workspace).toContainText(beta);
  await expect.poll(() => page.evaluate(() => localStorage.getItem('otto_workspace'))).toBe(second);
  const dialog = await openNewSessionSheet(page);
  await dialog.getByRole('button', { name: 'Cancel', exact: true }).click();
  await expect(dialog).toBeHidden();
  expect(writes).toEqual([]);
  await openNewSessionSheet(page);
  await dialog.locator('.provider-card', { hasText: 'shell' }).locator('.card-main').click();
  await dialog.getByTestId('ns-options').click();
  await dialog.locator('#ns-title').fill('Remote shell');
  await taskEvidence(page, 'session-confirm');
  await page.keyboard.press('Meta+Enter');
  await expect(dialog).toBeHidden();
  expect(writes).toEqual(['/api/v1/workspaces/' + second + '/sessions']);
  await expect(page.getByText('Remote shell', { exact: true }).first()).toBeVisible();
  await page.setViewportSize({ width: 390, height: 844 });
  await expectFullyInViewport(page, workspace);
  await page.getByRole('button', { name: /Back to Sessions/ }).click();
  await expect(page.getByTestId('agents-search')).toBeVisible();
  await expect(page.getByText('Remote shell', { exact: true }).first()).toBeVisible();
  await taskEvidence(page, 'sessions-phone');
});

test('threads keep drafts separate and create a thread in the selected workspace', async ({ page }) => {
  await page.goto('/?ottoPane=threads#/threads');
  await focused(page, 'threads');
  const row = page.getByTestId('thread-row-' + threadId);
  await expect(row).toBeVisible();
  await row.locator('.tr-main').click();
  await expect(page.getByTestId('runtime-thread-' + threadId)).toBeVisible();
  await taskEvidence(page, 'threads');
  const prior = page.getByTestId('runtime-thread-' + threadId).getByTestId('runtime-composer');
  await prior.fill('Keep this draft');
  const workspace = page.getByTestId('remote-workspace');
  await workspace.click();
  await page.getByPlaceholder('Switch workspace…').fill(beta);
  await page.locator('.ctx-menu').getByText(beta, { exact: true }).click();
  await expect(workspace).toContainText(beta);
  await expect.poll(() => page.evaluate(() => localStorage.getItem('otto_workspace'))).toBe(second);
  await page.getByTestId('threads-new-btn').click();
  const stage = page.getByTestId('new-thread-stage');
  await expect(stage).toBeVisible();
  await stage.getByTestId('picker-agent').click();
  await page.getByTestId('model-picker-provider-codex').click();
  await page.keyboard.press('Escape');
  const input = stage.getByTestId('new-thread-input');
  await expect(input).toHaveValue('');
  await input.fill('Remote check');
  await taskEvidence(page, 'new-thread');
  await page.setViewportSize({ width: 390, height: 844 });
  await expectFullyInViewport(page, page.getByTestId('remote-workspace'));
  await taskEvidence(page, 'threads-phone');
  await page.setViewportSize({ width: 1240, height: 800 });
  const created = page.waitForResponse(r => r.request().method() === 'POST' && r.url().endsWith('/runtime-sessions'));
  await stage.getByTestId('new-thread-send-btn').click();
  const response = await created;
  expect(response.ok()).toBeTruthy();
  expect(response.url()).toContain('/workspaces/' + second + '/runtime-sessions');
  await expect(page.getByText('echo: Remote check', { exact: true })).toBeVisible();
  await row.locator('.tr-main').click();
  await expect(prior).toHaveValue('Keep this draft');
});

test('foreign initial routes, sign-out and expiry stay on this computer', async ({ page }) => {
  // Log in with a fresh test-daemon session. Keep the shared fixture signed in.
  await page.addInitScript(() => {
    if (!sessionStorage.getItem('remote-signin-test')) {
      localStorage.removeItem('otto_token');
      sessionStorage.setItem('remote-signin-test', '1');
    }
  });
  await page.goto('/?ottoPane=sessions#/home');
  await expect(page).toHaveURL(/ottoPane=sessions#\/agents$/);
  const host = new URL(page.url()).host;
  const bar = page.getByRole('group', { name: 'Remote computer', exact: true });
  const workspace = page.getByTestId('remote-workspace');
  const signIn = page.getByRole('button', { name: 'Sign In', exact: true });
  const signOut = page.getByRole('button', { name: 'Sign out', exact: true });
  const connectOther = page.getByRole('button', { name: /Connect to another/ });
  await expect(signIn).toBeVisible();
  await expect(connectOther).toHaveCount(0);
  await taskEvidence(page, 'login');
  await page.getByLabel('Username').fill('root');
  await page.getByLabel('Password').fill('otto-e2e-password');
  await signIn.click();
  await expect(signOut).toBeVisible();
  await expect(signOut).toHaveAttribute('title', `Sign out root on ${host}`);
  await expect(bar).toContainText(host);
  await expect(workspace).toContainText(alpha);
  await expect(page.getByTestId('agents-row-' + sessionId)).toBeVisible();
  await expect(signIn).toHaveCount(0);
  const tokenBeforeReload = await page.evaluate(() => localStorage.getItem('otto_token'));
  expect(tokenBeforeReload).toBeTruthy();
  await taskEvidence(page, 'before-reload-signed-in');

  // Verify a valid existing sign-in survives reload cleanly before explicit sign-out.
  const localHosts = new Set(['127.0.0.1', 'localhost', '[::1]']);
  const reloadWrites: string[] = [];
  const reloadOutbound: string[] = [];
  const reloadAuthStatuses: number[] = [];
  const reload401s: string[] = [];
  const onReloadRequest = (req: { url: () => string; method: () => string }) => {
    const url = new URL(req.url());
    if (['http:', 'https:', 'ws:', 'wss:'].includes(url.protocol) && !localHosts.has(url.hostname)) {
      reloadOutbound.push(`${req.method()} ${req.url()}`);
    }
    if (!['GET', 'HEAD', 'OPTIONS'].includes(req.method())) {
      reloadWrites.push(`${req.method()} ${url.pathname}`);
    }
  };
  const onReloadResponse = (resp: { url: () => string; status: () => number; request: () => { method: () => string } }) => {
    const url = new URL(resp.url());
    if (url.pathname === '/api/v1/auth/me') reloadAuthStatuses.push(resp.status());
    if (resp.status() === 401) reload401s.push(`${resp.request().method()} ${url.pathname}`);
  };
  page.on('request', onReloadRequest);
  page.on('response', onReloadResponse);
  try {
    const reloadMe = page.waitForResponse(r => new URL(r.url()).pathname === '/api/v1/auth/me');
    await page.reload();
    expect((await reloadMe).status()).toBe(200);
    await expect(page).toHaveURL(/ottoPane=sessions#\/agents(?:\/|$)/);
    await expect(page.locator('html')).toHaveAttribute('data-otto-pane', 'sessions');
    await expect(signOut).toBeVisible();
    await expect(signOut).toHaveAttribute('title', `Sign out root on ${host}`);
    await expect(bar).toContainText(host);
    await expect(workspace).toBeVisible();
    await expect(workspace).toContainText(alpha);
    await expect(page.getByTestId('agents-row-' + sessionId)).toBeVisible();
    await expect(page.getByTestId('agents-row-' + threadId)).toBeVisible();
    await expect(signIn).toHaveCount(0);
    await expect(connectOther).toHaveCount(0);
    expect(await page.evaluate(() => localStorage.getItem('otto_token'))).toBe(tokenBeforeReload);
    expect(reloadAuthStatuses.length).toBeGreaterThanOrEqual(1);
    expect(reloadAuthStatuses.every(status => status === 200)).toBe(true);
    expect(reload401s).toEqual([]);
    expect(reloadWrites).toEqual([]);
    expect(reloadOutbound).toEqual([]);
  } finally {
    page.off('request', onReloadRequest);
    page.off('response', onReloadResponse);
  }
  await taskEvidence(page, 'after-valid-reload');

  await signOut.click();
  await expect(signIn).toBeVisible();
  await expect(workspace).toHaveCount(0);
  await expect(signOut).toHaveCount(0);
  await expect(connectOther).toHaveCount(0);
  expect(await page.evaluate(() => localStorage.getItem('otto_token'))).toBeNull();
  await taskEvidence(page, 'after-sign-out');

  await page.getByLabel('Username').fill('root');
  await page.getByLabel('Password').fill('otto-e2e-password');
  await signIn.click();
  await expect(signOut).toBeVisible();
  await expect(signOut).toHaveAttribute('title', `Sign out root on ${host}`);
  await expect(workspace).toContainText(alpha);
  await expect(page.getByTestId('agents-row-' + sessionId)).toBeVisible();
  await taskEvidence(page, 'after-re-sign-in');

  await page.route('**/api/v1/auth/me', route => route.fulfill({ status: 401, json: { code: 'unauthorized', message: 'Expired' } }));
  await page.reload();
  await expect(signIn).toBeVisible();
  await expect(workspace).toHaveCount(0);
  await expect(signOut).toHaveCount(0);
  await expect(connectOther).toHaveCount(0);
  expect(await page.evaluate(() => localStorage.getItem('otto_token'))).toBeNull();
  await taskEvidence(page, 'after-simulated-401-expiry');
});

test('ordinary pages keep normal navigation when the pane parameter is unknown', async ({ page }) => {
  await page.goto('/?ottoPane=unknown#/agents');
  await expect(page.locator('.shell-main > .sidebar')).toBeVisible();
  await expect(page.getByTestId('remote-workspace')).toHaveCount(0);
  await page.evaluate(() => { location.hash = '#/home'; });
  await expect(page).toHaveURL(/#\/home$/);
});

for (const mode of ['sessions', 'threads'] as const) {
  test(mode + ' distinguishes two workspaces with the same name by folder', async ({ page }) => {
    // Reuse the temporary workspace IDs. Change only the displayed names.
    const roots = new Map<string, string>();
    const shared = 'Design ' + randomUUID().slice(-12);
    const writes: string[] = [];
    await page.route('**/api/v1/workspaces', async route => {
      if (route.request().method() !== 'GET') return route.continue();
      const response = await route.fetch();
      const workspaces: { id: string; name: string; root_path: string }[] = await response.json();
      for (const row of workspaces) if (row.id === first || row.id === second) {
        roots.set(row.id, row.root_path);
        row.name = shared;
      }
      await route.fulfill({ response, json: workspaces });
    });
    page.on('request', r => {
      if (r.method() === 'POST' && /\/(runtime-)?sessions$/.test(new URL(r.url()).pathname)) writes.push(r.url());
    });
    const target = mode === 'sessions' ? 'agents' : 'threads';
    await page.goto('/?ottoPane=' + mode + '#/' + target);
    const workspace = page.getByTestId('remote-workspace');
    const header = page.getByRole('group', { name: 'Remote computer', exact: true });
    await expect(workspace).toContainText(shared);
    const folder = (id: string) => roots.get(id)!.split('/').at(-1)!;
    await expect(workspace).toContainText(folder(first));
    await expect(header).toContainText(new URL(page.url()).host);
    await workspace.press('Enter');
    const menu = page.getByRole('menu');
    await expectFullyInViewport(page, menu);
    const filter = page.getByPlaceholder('Switch workspace…');
    await filter.fill(shared);
    await expect(menu.getByRole('menuitemcheckbox')).toHaveCount(2);
    const item = (id: string) => menu.getByRole('menuitemcheckbox').filter({ hasText: folder(id) });
    await expect(item(first)).toHaveAttribute('aria-checked', 'true');
    await expect(item(second)).toHaveAttribute('aria-checked', 'false');
    await taskEvidence(page, 'workspace-paths');
    await filter.fill(roots.get(second)!);
    await expect(item(first)).toHaveCount(0);
    await expect(item(second)).toBeVisible();
    await page.keyboard.press('Enter');
    await expect(workspace).toContainText(folder(second));
    await expect(workspace).toBeEnabled();
    await page.setViewportSize({ width: 390, height: 844 });
    await expectFullyInViewport(page, workspace);
    await expectFullyInViewport(page, header.getByRole('button', { name: 'Sign out', exact: true }));
    await taskEvidence(page, 'chosen-workspace');
    await page.reload();
    await expect(workspace).toContainText(folder(second));
    expect(await page.evaluate(() => localStorage.getItem('otto_workspace'))).toBe(second);
    expect(writes).toEqual([]);
  });
}

test('workspace menu waits for fixed placement and reports unavailable styles', async ({ page }) => {
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  await page.route('**/api/v1/runtime-sessions', async route => {
    if (route.request().method() === 'GET') await gate;
    await route.continue();
  });
  const trigger = page.getByTestId('remote-workspace');
  const pause = () => page.addStyleTag({ content: '.ctx-menu { position: static !important; }' });
  const menu = page.locator('.ctx-menu');
  try {
    await page.goto('/?ottoPane=threads#/threads');
    await expect(trigger).toBeEnabled();
    // Simulate the interval between a WebKit lazy import and its CSS taking effect.
    const delayed = await pause();
    await trigger.press('Enter');
    await expect(menu).toBeAttached();
    await menu.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
    await expect(menu).toBeHidden();
    await delayed.evaluate(el => el.parentNode?.removeChild(el));
    await expectFullyInViewport(page, menu);
    await expect(page.getByPlaceholder('Switch workspace…')).toBeFocused();
    await expect(page.getByTestId('runtime-composer')).toHaveCount(0);
  } finally { release(); }
  // Late composer autofocus must not take keyboard input away from search.
  await expect(page.getByTestId('runtime-composer').first()).toBeVisible();
  await expect(page.getByPlaceholder('Switch workspace…')).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(trigger).toBeFocused();

  const absent = await pause();
  await trigger.press('Enter');
  await expect(menu).toBeAttached();
  await expect(page.getByText('Menu unavailable', { exact: true })).toBeVisible();
  await expect(menu).toHaveCount(0);
  await expect(trigger).toBeFocused();
  await absent.evaluate(el => el.parentNode?.removeChild(el));
  await trigger.press('Enter');
  await expectFullyInViewport(page, menu);
  await page.keyboard.press('Escape');
  await expect(trigger).toBeFocused();
});

test('workspace search retries a dropped focus without taking focus from another row', async ({ page }) => {
  await page.goto('/?ottoPane=threads#/threads');
  await expect(page.getByTestId('runtime-composer').first()).toBeVisible();
  const trigger = page.getByTestId('remote-workspace');
  const menu = page.locator('.ctx-menu');
  const search = menu.getByPlaceholder('Switch workspace…');
  const row = menu.getByRole('menuitemcheckbox').first();
  for (const moveToRow of [false, true]) {
    const hold = await page.addStyleTag({ content: '.ctx-menu { position: static !important; }' });
    await trigger.press('Enter');
    // WebKit sometimes blurs the trigger without focusing a newly visible
    // input. Simulate just that one request, or a move to a different row.
    await search.evaluate((input, chooseRow) => {
      const focus = input.focus.bind(input);
      input.focus = () => {
        input.focus = focus;
        if (chooseRow) input.closest('.ctx-menu')!.querySelector<HTMLButtonElement>('[role="menuitemcheckbox"]')!.focus();
        else if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
      };
    }, moveToRow);
    await hold.evaluate(el => el.parentNode?.removeChild(el));
    await expectFullyInViewport(page, menu);
    await expect(moveToRow ? row : search).toBeFocused();
    await page.keyboard.press('Escape');
    await expect(trigger).toBeFocused();
  }
});
