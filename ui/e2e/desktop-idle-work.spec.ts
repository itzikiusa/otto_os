import { test, expect } from '@playwright/test';
import { apiCtx, tempDir } from './seed';
import { taskTheme } from './task-evidence';
import { expectNoHorizontalOverflow } from './helpers';

test.use({ serviceWorkers: 'block' });

test('idle work pauses hidden log reads, keeps approvals and resumes exactly once', async ({ page }, info) => {
  test.setTimeout(55_000);
  const { ctx, base } = await apiCtx();
  const root = tempDir('otto-idle-');
  const response = await ctx.post(base + '/api/v1/workspaces', { data: { name: 'Local example', root_path: root } });
  expect(response.ok()).toBeTruthy();
  const { id } = await response.json();
  let session = '';
  await taskTheme(page);
  await page.addInitScript(workspace => {
    localStorage.setItem('otto_workspace', workspace);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    // Exercise both engines with identical page lifecycle events. Native
    // background throttling is outside this browser-level regression test.
    let hidden = false;
    Object.defineProperties(document, {
      hidden: { configurable: true, get: () => hidden },
      visibilityState: { configurable: true, get: () => hidden ? 'hidden' : 'visible' },
      hasFocus: { configurable: true, value: () => !hidden },
    });
    document.addEventListener('test-visibility', e => {
      hidden = (e as CustomEvent<boolean>).detail;
      document.dispatchEvent(new Event('visibilitychange'));
      window.dispatchEvent(new Event(hidden ? 'blur' : 'focus'));
    });
  }, id);
  const hide = (hidden: boolean) => page.evaluate(value => {
    document.dispatchEvent(new CustomEvent('test-visibility', { detail: value }));
  }, hidden);
  const waiting = () => page.evaluate(() => {
    const rows = JSON.parse(localStorage.getItem('otto_runtime_waiting') ?? '[]') as { id: string }[];
    return rows.map(row => row.id);
  });

  let logs = 'Local example ready\n';
  const reads: number[] = [];
  await page.route('**/logs/daemon?*', route => {
    const q = new URL(route.request().url()).searchParams;
    const offset = Number(q.get('offset') || 0);
    reads.push(offset);
    return route.fulfill({ json: {
      log_dir: '/tmp/sample-logs', files: [{ name: 'example.log', size: logs.length, modified_ms: 1 }],
      selected: 'example.log', mode: q.get('mode'), content: logs.slice(offset), offset,
      next_offset: logs.length, truncated: false,
    } });
  });
  let release!: () => void;
  const delayed = new Promise<void>(done => { release = done; });
  let machine = 0;
  await page.route('**/machine/status', async route => {
    machine++;
    const status = await route.fetch();
    await delayed;
    await route.fulfill({ response: status });
  });
  try {
    await page.goto('/#/settings/logs');
    const view = page.getByRole('textbox', { name: 'Daemon log' });
    await expect(view).toContainText('Local example ready', { timeout: 20_000 });
    await expect.poll(() => machine).toBe(1);
    await hide(true);
    const offset = logs.length;
    const before = reads.length;
    logs += 'One update while away\n';
    // The isolated daemon launches its local fake Codex app-server. Its real
    // approval event must reach the shell even while the module is paused.
    const created = await ctx.post(base + '/api/v1/workspaces/' + id + '/runtime-sessions', {
      data: { provider: 'codex', cwd: root, title: 'Local approval example' },
    });
    expect(created.ok()).toBeTruthy();
    session = (await created.json()).id;
    const prompt = await ctx.post(base + '/api/v1/runtime-sessions/' + session + '/prompt', { data: { text: 'ask' } });
    expect(prompt.ok()).toBeTruthy();
    await expect.poll(waiting, { timeout: 15_000 }).toContain(session);
    await page.waitForTimeout(1_800); // ui-guards: allow — absence across a full 1.5 s log cadence including jitter
    expect(reads).toHaveLength(before);
    await expect(view).not.toContainText('One update while away');
    await hide(false);
    await page.evaluate(() => { for (let i = 0; i < 5; i++) window.dispatchEvent(new Event('focus')); });
    release();
    await expect(view).toContainText('One update while away');
    await expect(page.getByRole('button', { name: /^Threads ?, [1-9]\d* waiting on you/ }).first()).toBeVisible();
    await page.waitForTimeout(500); // ui-guards: allow — watch the full 50–450 ms wake stagger for duplicate reads
    expect((await waiting()).filter(x => x === session)).toHaveLength(1);
    expect(reads.slice(before)).toEqual([offset]);
    expect(machine).toBe(1);
    await expectNoHorizontalOverflow(page);
    if (process.env.OTTO_IDLE_EVIDENCE) {
      await page.screenshot({ path: info.outputPath('awake.png'), animations: 'disabled', scale: 'css' });
    }
  } finally {
    release();
    if (session) await ctx.post(base + '/api/v1/runtime-sessions/' + session + '/close');
    await ctx.dispose();
  }
});

test('tray opens one socket and one set of reads per wake with overlapping native show events', async ({ page }, info) => {
  await taskTheme(page);
  await page.setViewportSize({ width: 360, height: 520 });
  const sockets = { opened: 0, closed: 0 };
  page.on('websocket', ws => {
    if (new URL(ws.url()).pathname !== '/ws/events') return;
    sockets.opened++;
    ws.on('close', () => sockets.closed++);
  });
  // Only the tray visibility bridge is simulated. The page still opens the
  // local daemon's actual topic socket and runs its normal live queries.
  await page.addInitScript(() => {
    let hidden = true;
    let id = 0;
    const callbacks = new Map<number, (value: unknown) => void>();
    const events = new Map<string, number>();
    Object.defineProperties(document, {
      hidden: { configurable: true, get: () => hidden },
      visibilityState: { configurable: true, get: () => hidden ? 'hidden' : 'visible' },
    });
    document.addEventListener('test-tray', event => {
      const action = (event as CustomEvent<string>).detail;
      if (action === 'hide' || action === 'show') {
        hidden = action === 'hide';
        document.dispatchEvent(new Event('visibilitychange'));
      } else {
        const handler = events.get('otto://tray-' + action);
        if (!handler) throw new Error('Missing tray listener');
        callbacks.get(handler)?.({ payload: null });
      }
    });
    const panel = { label: 'otto-tray' };
    Object.assign(window, {
      __OTTO_WIN__: panel.label,
      __OTTO_EVENTS__: { unregisterListener() {} },
      __OTTO_DESKTOP__: {
        metadata: { currentWindow: panel, currentWebview: panel },
        transformCallback(fn: (value: unknown) => void) { callbacks.set(++id, fn); return id; },
        unregisterCallback(key: number) { callbacks.delete(key); },
        async invoke(cmd: string, args: Record<string, unknown> = {}) {
          if (cmd === 'plugin:event|listen') {
            events.set(String(args.event), Number(args.handler));
            if (events.has('otto://tray-shown') && events.has('otto://tray-hidden')) document.documentElement.dataset.trayReady = 'yes';
            return ++id;
          }
          return cmd === 'shortcuts_list' ? [] : null;
        },
      },
    });
  });
  const send = (action: 'hide' | 'show' | 'hidden' | 'shown') => page.evaluate(detail => {
    document.dispatchEvent(new CustomEvent('test-tray', { detail }));
  }, action);
  let release!: () => void;
  const hold = new Promise<void>(resolve => { release = resolve; });
  let approvals = 0;
  let notices = 0;
  let working = 0;
  let workspaces = 0;
  for (const [path, count] of [
    ['workspaces', () => workspaces++],
    ['sessions?archived=false&status=working', () => working++],
    ['notifications', () => notices++],
    ['mcp/approvals?status=pending', () => approvals++],
  ] as const) {
    await page.route('**/api/v1/' + path, async route => {
      count();
      const waiting = approvals >= 2 && path.startsWith('mcp');
      await hold;
      await route.fulfill({ json: waiting ? [{ id: 'item', title: 'Review example', server_name: 'Local tools' }] : [] });
    });
  }
  try {
    const signedIn = page.waitForResponse('**/api/v1/auth/me');
    await page.goto('/#/tray');
    expect((await signedIn).ok()).toBeTruthy();
    await expect(page.locator('html')).toHaveAttribute('data-tray-ready', 'yes');
    await expect(page.getByRole('button', { name: 'Ask Otto…' })).toBeVisible();
    expect(sockets.opened).toBe(0);
    await send('show');
    // The background lane admits two reads and queues the third; approvals can
    // take long, so they have a lane of their own.
    await expect.poll(() => [workspaces + working + notices, approvals]).toEqual([2, 1]);
    await send('shown');
    await send('shown');
    release();
    await expect(page.getByText('Nothing needs you.')).toBeVisible();
    await expect.poll(() => sockets.opened).toBe(1);
    await send('hidden');
    await send('hide');
    await expect.poll(() => sockets.closed).toBe(1);
    expect([workspaces, working, approvals, notices]).toEqual([1, 1, 1, 1]);
    await send('show');
    await expect(page.getByRole('button', { name: /Review example/ })).toBeVisible();
    await expect.poll(() => sockets.opened).toBe(2);
    expect([workspaces, working, approvals, notices]).toEqual([2, 2, 2, 2]);
    await expectNoHorizontalOverflow(page);
    if (process.env.OTTO_TASK_SCREENSHOTS) await page.screenshot({ path: info.outputPath('tray.png'), scale: 'css' });
    await send('hide');
    await expect.poll(() => sockets.closed).toBe(2);
  } finally {
    release();
  }
});
