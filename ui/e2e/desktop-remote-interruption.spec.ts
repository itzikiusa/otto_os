import { randomUUID } from 'node:crypto';
import { expect, test, type Locator, type Page, type WebSocketRoute } from '@playwright/test';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';
import { apiCtx, seedWorkspace } from './seed';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block' });

const studio = {
  name: 'Studio Mac',
  origin: 'https://studio.example.invalid:7701',
  fingerprint: 'ab'.repeat(32),
  profile: '11111111-1111-4111-8111-111111111111',
};

const lab = {
  name: 'Lab Mac',
  origin: 'https://lab.example.invalid:7701',
  fingerprint: 'cd'.repeat(32),
  profile: '22222222-2222-4222-8222-222222222222',
};

type NativeCall = {
  command: string;
  args: {
    origin?: string;
    fingerprint?: string;
    profile?: string | null;
    mode?: string;
    instance?: string;
    bounds?: { x: number; y: number; width: number; height: number };
    visible?: boolean;
  };
};

const isLocalUrl = (url: URL) => url.hostname === 'localhost' || url.hostname === '127.0.0.1';

let primaryWorkspace: string;
let secondaryWorkspace: string;
let alphaName: string;
let betaName: string;
let ownerId: string;
let daemonOrigin: string;

test.beforeAll(async ({}, info) => {
  const { ctx, base } = await apiCtx();
  try {
    daemonOrigin = new URL(base).origin;
    const me = await ctx.get(base + '/api/v1/auth/me');
    expect(me.ok(), await me.text()).toBeTruthy();
    ownerId = (await me.json()).user.id;
    // Fully parallel tests can run beforeAll again in the same worker.
    const suffix = `${info.project.name}-${randomUUID().slice(-12)}`;
    alphaName = `Remote Alpha ${suffix}`;
    betaName = `Remote Beta ${suffix}`;
    primaryWorkspace = await seedWorkspace(ctx, base, alphaName);
    secondaryWorkspace = await seedWorkspace(ctx, base, betaName);
  } finally {
    await ctx.dispose();
  }
});

/**
 * Purely local stub for `/ws/events` that lets each test deterministically
 * drop the local daemon socket, hold it disconnected (forcing StatusBar into
 * `Reconnecting…`), and restore it with a new `boot_id` + `boot_restore`.
 */
async function installEventsStub(page: Page, bootPrefix: string) {
  let available = true;
  let connections = 0;
  let activeSockets: WebSocketRoute[] = [];

  await page.routeWebSocket(/\/ws\/events/, socket => {
    if (!available) {
      socket.close();
      return;
    }
    const generation = ++connections;
    activeSockets.push(socket);
    socket.onMessage(raw => {
      if (typeof raw !== 'string') return;
      let parsed: { type?: string } | null = null;
      try {
        parsed = JSON.parse(raw) as { type?: string };
      } catch {
        return;
      }
      if (parsed?.type === 'hello') {
        socket.send(JSON.stringify({
          type: 'hello_ack',
          conn_id: `${bootPrefix}-conn-${generation}`,
          boot_id: `${bootPrefix}-boot-${generation}`,
          ...(generation > 1 ? { boot_restore: { kept_running: 1, suspended: 0 } } : {}),
        }));
      }
    });
  });

  return {
    get connections() { return connections; },
    disconnect() {
      available = false;
      const open = activeSockets;
      activeSockets = [];
      for (const s of open) {
        try { s.close(); } catch { /* already closed */ }
      }
    },
    allowReconnect() {
      available = true;
    },
  };
}

/**
 * Install strictly local guards + Tauri desktop IPC bridge with two saved
 * paired computers (`Studio Mac` and `Lab Mac`). Never touches a real host,
 * real account, or real network.
 */
async function setupDesktopHost(page: Page, bootPrefix: string) {
  await taskTheme(page);
  await page.setViewportSize({ width: 1280, height: 800 });

  const calls: NativeCall[] = [];
  const outbound: string[] = [];
  const writes: string[] = [];
  const pageErrors: string[] = [];
  const unavailableOrigins = new Set<string>();
  const unavailableInstances = new Set<string>();
  let localApiOutage = false;

  page.on('pageerror', err => pageErrors.push(err.message));
  page.on('request', req => {
    if (!['GET', 'HEAD', 'OPTIONS'].includes(req.method())) {
      writes.push(`${req.method()} ${new URL(req.url()).pathname}`);
    }
  });

  // Refuse every non-local HTTP or WebSocket attempt so nothing can leave loopback.
  await page.route(url => !isLocalUrl(url), route => {
    outbound.push(route.request().url());
    return route.abort();
  });
  await page.routeWebSocket(url => !isLocalUrl(url), ws => {
    outbound.push(ws.url());
    ws.close();
  });

  // Keep local sessions/threads clean and allow deterministic transient 503s
  // on local API endpoints during simulated local daemon reconnects.
  await page.route('**/api/v1/meta', route => {
    if (localApiOutage) {
      return route.fulfill({ status: 503, json: { code: 'unavailable', message: 'Simulated local daemon restart' } });
    }
    return route.continue();
  });
  await page.route(/\/api\/v1\/(?:workspaces\/[^/]+\/)?(?:runtime-)?sessions(?:\?|$)/, route => {
    if (route.request().method() !== 'GET') return route.continue();
    if (localApiOutage) {
      return route.fulfill({ status: 503, json: { code: 'unavailable', message: 'Simulated local daemon restart' } });
    }
    return route.fulfill({ json: [] });
  });

  const wsStub = await installEventsStub(page, bootPrefix);

  await page.exposeFunction('fixtureRemoteIpc', (command: string, args: NativeCall['args']) => {
    calls.push({ command, args });
    if (command === 'open_remote_pane' || command === 'open_remote_otto') {
      if (args.origin && unavailableOrigins.has(args.origin)) {
        return { ok: false, message: 'Host unreachable (simulated 503)' };
      }
    }
    if (command === 'update_remote_pane') {
      if (args.instance && unavailableInstances.has(args.instance)) {
        return { ok: false, message: 'Remote pane disconnected (simulated 503)' };
      }
    }
    return { ok: true };
  });

  const storageKey = `otto.remoteComputers:${daemonOrigin}:${ownerId}`;
  await page.addInitScript(({ storageKey, studio, lab, workspace }) => {
    localStorage.setItem('otto_workspace', workspace);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem(storageKey, JSON.stringify([
      { origin: studio.origin, fingerprint: studio.fingerprint, profile: studio.profile },
      { origin: lab.origin, fingerprint: lab.fingerprint, profile: lab.profile },
    ]));
    localStorage.setItem(storageKey + '.labels', JSON.stringify({
      [studio.origin]: studio.name,
      [lab.origin]: lab.name,
    }));
    let cbId = 0;
    Object.assign(window, {
      __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} },
      __TAURI_INTERNALS__: {
        metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } },
        transformCallback() { return ++cbId; },
        unregisterCallback() {},
        convertFileSrc: (p: string) => p,
        async invoke(command: string, args: unknown) {
          if (command === 'keep_awake_state') return { active: false, until_ms: null };
          if (command === 'windows_registry') return ['main'];
          if (['open_remote_pane', 'update_remote_pane', 'close_remote_pane', 'open_remote_otto', 'forget_remote_profile'].includes(command)) {
            const bridge = window as Window & {
              fixtureRemoteIpc?: (cmd: string, payload: unknown) => Promise<{ ok: boolean; message?: string }>;
            };
            const res = await bridge.fixtureRemoteIpc!(command, args);
            if (!res.ok) throw new Error(res.message || 'Simulated remote failure');
          }
          return null;
        },
      },
    });
  }, { storageKey, studio, lab, workspace: primaryWorkspace });

  const openedPanes = () => calls.filter(c => c.command === 'open_remote_pane');
  const closedPanes = () => calls.filter(c => c.command === 'close_remote_pane');
  const openedWindows = () => calls.filter(c => c.command === 'open_remote_otto');

  return {
    calls,
    openedPanes,
    closedPanes,
    openedWindows,
    outbound,
    writes,
    pageErrors,
    wsStub,
    setLocalApiOutage: (down: boolean) => { localApiOutage = down; },
    setOriginUnavailable: (origin: string, down: boolean) => {
      if (down) unavailableOrigins.add(origin);
      else unavailableOrigins.delete(origin);
    },
    setInstanceUnavailable: (instance: string, down: boolean) => {
      if (down) unavailableInstances.add(instance);
      else unavailableInstances.delete(instance);
    },
  };
}

async function chooseRemote(page: Page, mode: 'sessions' | 'threads', targetName: string) {
  const picker = page.getByTestId(`${mode}-computer`);
  await expect(picker).toBeVisible({ timeout: 20_000 });
  await picker.press('Enter');
  const menu = page.getByRole('menu');
  await expectFullyInViewport(page, menu);
  const item = menu.getByRole('menuitemcheckbox', { name: new RegExp(targetName) });
  await expect(item).toBeVisible();
  await item.click();
  const region = page.getByRole('region', { name: `Remote ${mode}` });
  await expect(region).toBeVisible();
  await expect(region).toContainText(targetName);
  return region;
}

test('local app reconnect keeps the selected remote computer open and distinguishes local status from remote outage', async ({ page }) => {
  test.setTimeout(90_000);
  const bootPrefix = `m6-local-${Date.now()}`;
  const f = await setupDesktopHost(page, bootPrefix);

  await page.goto('/#/agents');
  await expect(page.getByText('No sessions yet', { exact: true })).toBeVisible({ timeout: 25_000 });

  const statusBar = page.locator('.statusbar');
  const liveBadge = statusBar.getByTitle('Event stream: live');
  const reconnectingBtn = statusBar.getByRole('button', { name: 'Reconnecting…' });
  await expect(liveBadge).toBeVisible({ timeout: 15_000 });
  await expect(reconnectingBtn).toHaveCount(0);

  // Select Remote A (Studio Mac) while both Studio Mac and Lab Mac are paired.
  const picker = page.getByTestId('sessions-computer');
  await picker.press('Enter');
  const menu = page.getByRole('menu');
  await expect(menu.getByRole('menuitemcheckbox')).toHaveText([/This Mac/, /Studio Mac/, /Lab Mac/]);
  await menu.getByRole('menuitemcheckbox', { name: /Studio Mac/ }).click();

  const remoteRegion = page.getByRole('region', { name: 'Remote sessions' });
  await expect(remoteRegion).toBeVisible();
  await expect(remoteRegion).toContainText(studio.name);
  await expect(remoteRegion).toContainText(studio.origin);
  await expect.poll(() => f.openedPanes().length).toBe(1);
  const studioInstance = f.openedPanes()[0].args.instance!;
  expect(f.openedPanes()[0].args).toMatchObject({
    origin: studio.origin,
    fingerprint: studio.fingerprint,
    profile: studio.profile,
    mode: 'sessions',
  });
  await expect(remoteRegion.getByTestId('load-error')).toHaveCount(0);
  await taskEvidence(page, 'local-reconnect-before');

  // Simulate local app disconnect + transient local 503 while Studio Mac is open.
  f.setLocalApiOutage(true);
  f.wsStub.disconnect();

  // StatusBar clearly reports the LOCAL event stream reconnecting, while the
  // unaffected remote computer selection stays open without remote errors.
  await expect(reconnectingBtn).toBeVisible({ timeout: 15_000 });
  await expect(reconnectingBtn).toBeEnabled();
  await expect(liveBadge).toHaveCount(0);
  await expect(remoteRegion).toBeVisible();
  await expect(remoteRegion).toContainText(studio.name);
  await expect(remoteRegion).toContainText(studio.origin);
  await expect(remoteRegion.getByTestId('load-error')).toHaveCount(0);
  expect(f.openedPanes()).toHaveLength(1);
  expect(f.closedPanes()).toHaveLength(0);
  await taskEvidence(page, 'local-reconnecting-remote-retained');

  // Restore local daemon availability (new boot_id + 200 on local routes) and reconnect.
  f.setLocalApiOutage(false);
  f.wsStub.allowReconnect();

  await expect(liveBadge).toBeVisible({ timeout: 15_000 });
  await expect(reconnectingBtn).toHaveCount(0);
  await expect(page.locator('.toast').filter({ hasText: 'Otto restarted' })).toContainText('1 session kept running');

  // Studio Mac remains selected with the exact same instance; no reset to Local.
  await expect(remoteRegion).toBeVisible();
  await expect(remoteRegion).toContainText(studio.name);
  await expect(remoteRegion).toContainText(studio.origin);
  await expect(remoteRegion.getByTestId('load-error')).toHaveCount(0);
  expect(f.openedPanes()).toHaveLength(1);
  expect(f.openedPanes()[0].args.instance).toBe(studioInstance);
  expect(f.closedPanes()).toHaveLength(0);
  await taskEvidence(page, 'local-reconnected-remote-retained');

  // Returning to Local explicitly closes the retained Studio Mac pane cleanly.
  await remoteRegion.getByRole('button', { name: 'Local', exact: true }).press('Enter');
  await expect(remoteRegion).toHaveCount(0);
  await expect.poll(() => f.closedPanes().some(c => c.args.instance === studioInstance)).toBe(true);
  await expect(picker).toBeFocused();
  expect(await page.evaluate(() => localStorage.getItem('otto_workspace'))).toBe(primaryWorkspace);
  await expectNoHorizontalOverflow(page);

  expect(f.outbound).toEqual([]);
  expect(f.writes).toEqual([]);
  expect(f.pageErrors).toEqual([]);
});

test('independent remote outage shows recovery action without affecting local status or healthy remote, then recovers cleanly', async ({ page }) => {
  test.setTimeout(90_000);
  const bootPrefix = `m6-remote-${Date.now()}`;
  const f = await setupDesktopHost(page, bootPrefix);

  async function retryLabPane(error: Locator, mode: 'sessions' | 'threads', failedInstance: string) {
    const before = f.openedPanes().length;
    await error.getByRole('button', { name: 'Retry', exact: true }).click();
    // Remounting clears the error before the next layout frame opens the native pane.
    await expect.poll(() => f.openedPanes().length, { timeout: 15_000 }).toBe(before + 1);
    const { args } = f.openedPanes()[before];
    expect(args).toMatchObject({ origin: lab.origin, mode, instance: expect.any(String) });
    expect(args.instance).not.toBe(failedInstance);
    await expect(error).toHaveCount(0, { timeout: 15_000 });
    return args.instance!;
  }

  await page.goto('/#/agents');
  await expect(page.getByText('No sessions yet', { exact: true })).toBeVisible({ timeout: 25_000 });

  const statusBar = page.locator('.statusbar');
  const liveBadge = statusBar.getByTitle('Event stream: live');
  const reconnectingBtn = statusBar.getByRole('button', { name: 'Reconnecting…' });
  await expect(liveBadge).toBeVisible({ timeout: 15_000 });

  // Confirm Remote A (Studio Mac) is healthy.
  const studioRegion = await chooseRemote(page, 'sessions', studio.name);
  await expect.poll(() => f.openedPanes().length).toBe(1);
  await expect(studioRegion.getByTestId('load-error')).toHaveCount(0);
  await studioRegion.getByRole('button', { name: 'Local', exact: true }).click();
  await expect(studioRegion).toHaveCount(0);

  // Mark independent Remote B (Lab Mac) unavailable while local Otto and Studio Mac stay healthy.
  f.setOriginUnavailable(lab.origin, true);
  const labRegion = await chooseRemote(page, 'sessions', lab.name);
  const loadError = labRegion.getByTestId('load-error');
  await expect(loadError).toBeVisible({ timeout: 15_000 });
  await expect(loadError).toContainText('Couldn’t load remote sessions');
  await expect(loadError).toContainText('Check the connection and pairing in Remote computers, then try again.');
  const retryBtn = loadError.getByRole('button', { name: 'Retry', exact: true });
  await expect(retryBtn).toBeEnabled();
  await expect(labRegion.getByRole('button', { name: 'Local', exact: true })).toBeEnabled();

  // Local status remains live (clearly NOT a local app reconnect).
  await expect(liveBadge).toBeVisible();
  await expect(reconnectingBtn).toHaveCount(0);
  await taskEvidence(page, 'remote-b-unavailable');

  // While Lab Mac is still down, switching to Studio Mac works cleanly with zero error.
  await labRegion.getByRole('button', { name: 'Local', exact: true }).click();
  const studioWhileLabDown = await chooseRemote(page, 'sessions', studio.name);
  await expect.poll(() => f.openedPanes().filter(c => c.args.origin === studio.origin).length).toBe(2);
  await expect(studioWhileLabDown.getByTestId('load-error')).toHaveCount(0);
  await expect(liveBadge).toBeVisible();
  await taskEvidence(page, 'remote-a-unaffected');

  // Return to Lab Mac (still down), then bring Lab Mac back online and recover via Retry.
  await studioWhileLabDown.getByRole('button', { name: 'Local', exact: true }).click();
  const labRetryRegion = await chooseRemote(page, 'sessions', lab.name);
  const labRetryError = labRetryRegion.getByTestId('load-error');
  await expect(labRetryError).toBeVisible({ timeout: 15_000 });
  const failedLabInstance = f.openedPanes().at(-1)!.args.instance!;

  f.setOriginUnavailable(lab.origin, false);
  await retryLabPane(labRetryError, 'sessions', failedLabInstance);
  await expect(labRetryRegion).toContainText(lab.name);
  await expect(labRetryRegion).toContainText(lab.origin);
  await expect(liveBadge).toBeVisible();
  await taskEvidence(page, 'remote-b-recovered');

  // Also verify mid-session independent remote drop vs local reconnect on Threads.
  // The new-thread stage checks the unregistered workspace folder on mount.
  // Intercept only that workspace's lookup before it can mutate the daemon.
  // Still audit every write, including any repeat during remote recovery.
  expect(f.writes).toEqual([]);
  const detectPath = '/api/v1/workspaces/' + primaryWorkspace + '/repos/detect';
  const localStageRequests: string[] = [];
  await page.route('**' + detectPath, async route => {
    const req = route.request();
    expect(req.method()).toBe('POST');
    expect(req.postDataJSON()).toEqual({ path: expect.stringMatching(/\/otto-e2e-ws-[^/]+$/) });
    localStageRequests.push('POST ' + detectPath);
    await route.fulfill({ status: 404, json: { code: 'not_found', message: 'No fixture repository' } });
  });
  await page.goto('/#/threads/new');
  await expect(page.getByTestId('threads-computer')).toBeVisible({ timeout: 25_000 });
  // The picker can render before the local stage sends its one lookup.
  await expect.poll(() => localStageRequests.length).toBe(1);
  const threadsLab = await chooseRemote(page, 'threads', lab.name);
  await expect.poll(() => f.openedPanes().at(-1)?.args.mode).toBe('threads');
  const threadsLabInstance = f.openedPanes().at(-1)!.args.instance!;
  await expect(threadsLab.getByTestId('load-error')).toHaveCount(0);

  // Trigger mid-session remote failure on update_remote_pane (viewport resize) while local stays connected.
  f.setInstanceUnavailable(threadsLabInstance, true);
  await page.setViewportSize({ width: 1200, height: 780 });
  const threadsError = threadsLab.getByTestId('load-error');
  await expect(threadsError).toBeVisible({ timeout: 15_000 });
  await expect(threadsError).toContainText('Couldn’t load remote threads');
  // Local Threads status bar stays hidden while local socket is connected (distinct from local reconnect).
  await expect(reconnectingBtn).toHaveCount(0);

  // Recover Lab Mac on Threads via Retry.
  const threadsRecoveredInstance = await retryLabPane(threadsError, 'threads', threadsLabInstance);
  await taskEvidence(page, 'threads-remote-b-recovered');

  // Now simulate local /ws/events disconnect on Threads: StatusBar surfaces
  // `Reconnecting…`, while Lab Mac stays open with the exact same instance.
  const openCountBeforeLocalDrop = f.openedPanes().length;
  f.wsStub.disconnect();
  await expect(reconnectingBtn).toBeVisible({ timeout: 15_000 });
  await expect(reconnectingBtn).toBeEnabled();
  await expect(threadsLab).toBeVisible();
  await expect(threadsLab).toContainText(lab.name);
  await expect(threadsLab.getByTestId('load-error')).toHaveCount(0);
  expect(f.closedPanes().some(c => c.args.instance === threadsRecoveredInstance)).toBe(false);

  f.wsStub.allowReconnect();
  await expect(reconnectingBtn).toHaveCount(0, { timeout: 15_000 });
  await expect(threadsLab).toBeVisible();
  await expect(threadsLab).toContainText(lab.name);
  expect(f.openedPanes()).toHaveLength(openCountBeforeLocalDrop);
  expect(f.closedPanes().some(c => c.args.instance === threadsRecoveredInstance)).toBe(false);

  await page.setViewportSize({ width: 1280, height: 800 });
  await expectNoHorizontalOverflow(page);
  expect(f.outbound).toEqual([]);
  expect(localStageRequests).toEqual(['POST ' + detectPath]);
  expect(f.writes).toEqual(localStageRequests);
  expect(f.pageErrors).toEqual([]);
});

test('Settings Remote computers isolates an unavailable remote error to its own row and recovers while keeping the healthy remote unaffected', async ({ page }) => {
  test.setTimeout(90_000);
  const bootPrefix = `m6-settings-${Date.now()}`;
  const f = await setupDesktopHost(page, bootPrefix);

  await page.goto('/#/settings/remote-computers');
  const list = page.getByRole('list', { name: 'Saved computers' });
  const row = (origin: string) => list.getByRole('listitem').filter({
    has: page.getByRole('button', { name: `Forget ${origin}`, exact: true }),
  });

  await expect(row(studio.origin)).toContainText(studio.name, { timeout: 25_000 });
  await expect(row(lab.origin)).toContainText(lab.name);

  const statusBar = page.locator('.statusbar');
  const liveBadge = statusBar.getByTitle('Event stream: live');
  const reconnectingBtn = statusBar.getByRole('button', { name: 'Reconnecting…' });
  await expect(liveBadge).toBeVisible({ timeout: 15_000 });

  // Local app reconnect on Settings → Remote computers keeps both saved computers intact without row errors.
  f.wsStub.disconnect();
  await expect(reconnectingBtn).toBeVisible({ timeout: 15_000 });
  await expect(reconnectingBtn).toBeEnabled();
  await expect(row(studio.origin)).toContainText(studio.name);
  await expect(row(lab.origin)).toContainText(lab.name);
  await expect(list.locator('#remote-error')).toHaveCount(0);

  f.wsStub.allowReconnect();
  await expect(liveBadge).toBeVisible({ timeout: 15_000 });
  await expect(list.locator('#remote-error')).toHaveCount(0);

  // Independent remote outage on Lab Mac only: error is scoped strictly to Lab's row.
  f.setOriginUnavailable(lab.origin, true);
  await row(lab.origin).getByRole('button', { name: /Paired/ }).click();
  await expect(row(lab.origin).locator('#remote-error')).toContainText('Host unreachable');
  await expect(row(studio.origin).locator('#remote-error')).toHaveCount(0);
  await expect(liveBadge).toBeVisible();
  await taskEvidence(page, 'settings-remote-b-unavailable');

  // Studio Mac stays healthy and opens cleanly while Lab Mac is still unavailable.
  await row(studio.origin).getByRole('button', { name: /Paired/ }).click();
  await expect.poll(() => f.openedWindows().filter(c => c.args.origin === studio.origin).length).toBe(1);
  await expect(row(studio.origin).locator('#remote-error')).toHaveCount(0);

  // Bring Lab Mac back online and retry opening it: error clears cleanly.
  f.setOriginUnavailable(lab.origin, false);
  await row(lab.origin).getByRole('button', { name: /Paired/ }).click();
  await expect.poll(() => f.openedWindows().filter(c => c.args.origin === lab.origin).length).toBe(2);
  await expect(list.locator('#remote-error')).toHaveCount(0);
  await expect(row(studio.origin)).toContainText(studio.name);
  await expect(row(lab.origin)).toContainText(lab.name);
  await taskEvidence(page, 'settings-remote-b-recovered');

  expect(f.outbound).toEqual([]);
  expect(f.writes).toEqual([]);
  expect(f.pageErrors).toEqual([]);
});

test('focused remote workspace pane retains selected workspace across reconnect and recovers from transient 503 via Retry', async ({ page }) => {
  test.setTimeout(90_000);
  await taskTheme(page);
  await page.setViewportSize({ width: 1280, height: 800 });

  const outbound: string[] = [];
  const writes: string[] = [];
  const pageErrors: string[] = [];
  let alphaSessionsOutage = false;

  page.on('pageerror', err => pageErrors.push(err.message));
  page.on('request', req => {
    if (!['GET', 'HEAD', 'OPTIONS'].includes(req.method())) {
      writes.push(`${req.method()} ${new URL(req.url()).pathname}`);
    }
  });
  await page.route(url => !isLocalUrl(url), route => {
    outbound.push(route.request().url());
    return route.abort();
  });
  await page.routeWebSocket(url => !isLocalUrl(url), ws => {
    outbound.push(ws.url());
    ws.close();
  });

  await page.route(/\/api\/v1\/(?:workspaces\/[^/]+\/)?(?:runtime-)?sessions(?:\?|$)/, route => {
    if (route.request().method() !== 'GET') return route.continue();
    const pathname = new URL(route.request().url()).pathname;
    if (alphaSessionsOutage && pathname === `/api/v1/workspaces/${primaryWorkspace}/sessions`) {
      return route.fulfill({ status: 503, json: { code: 'unavailable', message: 'Simulated remote workspace outage' } });
    }
    return route.fulfill({ json: [] });
  });

  const wsStub = await installEventsStub(page, `m6-pane-${Date.now()}`);
  await page.addInitScript(wsId => {
    localStorage.setItem('otto_workspace', wsId);
    localStorage.setItem('otto_firstrun_dismissed', '1');
  }, primaryWorkspace);

  await page.goto('/?ottoPane=sessions#/agents');
  const remoteHeader = page.getByRole('group', { name: 'Remote computer', exact: true });
  const workspaceBtn = page.getByTestId('remote-workspace');
  await expect(remoteHeader).toBeVisible({ timeout: 25_000 });
  await expect(workspaceBtn).toContainText(alphaName);

  const pickWorkspace = async (name: string) => {
    await workspaceBtn.press('Enter');
    const menu = page.locator('.ctx-menu');
    await expectFullyInViewport(page, menu);
    const filter = menu.getByPlaceholder('Switch workspace…');
    if (await filter.isVisible()) await filter.fill(name);
    await menu.getByRole('menuitemcheckbox', { name, exact: true }).click();
  };

  // Switch to Remote Beta workspace inside the focused remote pane.
  await pickWorkspace(betaName);
  await expect(workspaceBtn).toContainText(betaName);

  // Simulate socket reconnect with new boot_id: Remote Beta workspace selection is preserved.
  wsStub.disconnect();
  wsStub.allowReconnect();
  await expect(page.locator('.toast').filter({ hasText: 'Otto restarted' })).toBeVisible({ timeout: 15_000 });
  await expect(workspaceBtn).toContainText(betaName);
  expect(await page.evaluate(() => localStorage.getItem('otto_workspace'))).toBe(secondaryWorkspace);

  // Switch to Remote Alpha while its sessions endpoint transiently returns 503.
  alphaSessionsOutage = true;
  await pickWorkspace(alphaName);

  await expect(workspaceBtn).toContainText(alphaName);
  const loadError = page.getByTestId('load-error');
  await expect(loadError).toBeVisible({ timeout: 15_000 });
  await expect(loadError).toContainText('Couldn’t load sessions');
  const retryBtn = loadError.getByRole('button', { name: 'Retry', exact: true });
  await expect(retryBtn).toBeEnabled();
  await taskEvidence(page, 'remote-pane-workspace-503');

  // Remote recovers (200) -> clicking Retry clears error and retains Remote Alpha.
  alphaSessionsOutage = false;
  await retryBtn.click();
  await expect(loadError).toHaveCount(0, { timeout: 15_000 });
  await expect(workspaceBtn).toContainText(alphaName);
  await expect(page.getByText('No sessions yet', { exact: true })).toBeVisible();
  await taskEvidence(page, 'remote-pane-workspace-recovered');

  expect(outbound).toEqual([]);
  expect(writes).toEqual([]);
  expect(pageErrors).toEqual([]);
});
