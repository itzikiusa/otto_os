import { test, expect, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';

test.beforeEach(async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base);
  await ctx.dispose();
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_rail_expanded', '1');
    localStorage.setItem('otto_firstrun_dismissed', '1');
  }, workspace);
});

test('sidebar navigation preserves the shell and does not repeat authentication boot', async ({ page }) => {
  page.on('pageerror', error => console.error('pageerror:', error.message));
  // Boot reads the identity once. `/meta` is no measure of it: the app reads that
  // again by itself 3.5 s in while the daemon still probes for agent CLIs.
  let identityReads = 0;
  page.on('request', (request) => { if (new URL(request.url()).pathname === '/api/v1/auth/me') identityReads++; });
  await page.goto('/#/agents');
  await expect(page.locator('.navigator')).toBeVisible({ timeout: 30_000 });
  const initialReads = identityReads;
  expect(initialReads).toBeGreaterThan(0);
  await page.locator('.shell-main').evaluate((element) => {
    (window as Window & { originalShell?: Element }).originalShell = element;
  });
  for (const module of ['connections', 'rooms', 'agents']) {
    await page.locator(`.navigator [data-nav-id="${module}"]`).first().click();
    await expect(page).toHaveURL(new RegExp(`#/${module}`));
    await expect(page.locator('.shell-main')).toBeVisible();
    expect(await page.evaluate(() => (window as Window & { originalShell?: Element }).originalShell === document.querySelector('.shell-main'))).toBe(true);
    expect(identityReads).toBe(initialReads);
  }
});

const credential = { room_id: 'fixture-room', member_id: 'host-member', token: 'host-token-private-1234567890' };

type Fixture = { calls: {command: string; args: Record<string, unknown>}[]; failOpen: boolean; failRead: boolean };
async function nativeFixture(page: Page, host = false) {
  await page.addInitScript(({ host, credential }) => {
    const callbacks = new Map<number, (value: unknown) => void>();
    let id = 0;
    const fixture: Fixture = { calls: [], failOpen: false, failRead: false };
    Object.assign(window, {
      __roomNative: fixture,
      __OTTO_WIN__: host ? 'host-room-1' : 'main',
      __OTTO_EVENTS__: { unregisterListener() {} },
      __OTTO_DESKTOP__: {
        metadata: { currentWindow: {label: host ? 'host-room-1' : 'main'}, currentWebview: {label: host ? 'host-room-1' : 'main'} },
        transformCallback(callback: (value: unknown) => void) { callbacks.set(++id, callback); return id; },
        unregisterCallback(key: number) { callbacks.delete(key); },
        convertFileSrc(path: string) { return path; },
        async invoke(command: string, args: Record<string, unknown> = {}) {
          fixture.calls.push({command, args});
          if (command === 'plugin:event|listen') return ++id;
          if (command === 'windows_registry') return ['main'];
          if (command === 'plugin:window|is_focused') return true;
          if (command === 'open_host_room_window') {
            if (fixture.failOpen) throw new Error('Could not open room window');
            return 'host-room-1';
          }
          if (command === 'get_host_room_context') {
            if (fixture.failRead) throw new Error('Room context unavailable');
            return {origin: location.origin, credential};
          }
          return null;
        },
      },
    });
  }, {host, credential});
}
async function roomCalls(page: Page, command: string) {
  return page.evaluate(cmd => (window as unknown as {__roomNative: Fixture}).__roomNative.calls.filter(c => c.command === cmd), command);
}
const invitation = { invite: 'invite_1234567890', url: 'http://127.0.0.1:7700/#/room/fixture-room/invite_1234567890', expires_at: '2099-01-01T00:00:00Z', reach: 'this_mac', choices: [{reach: 'this_mac', url: 'http://127.0.0.1:7700/#/room/fixture-room/invite_1234567890'}] };
/** An empty session id is a room without a session. */
async function startSheet(page: Page, sessionId = 'fixture-session') {
  await page.route('**/api/v1/rooms/fixture-room/invites', route => route.fulfill({json: invitation}));
  await page.evaluate(async (id) => {
    const path = '/e2e/fixtures/start-room.ts';
    (await import(path)).showStartRoom(id);
  }, sessionId);
  await page.getByLabel('Your display name').fill('Maya');
}

test('starting and reopening a hosted room keeps the original workspace mounted', async ({ page }) => {
  await nativeFixture(page);
  let creates = 0;
  await page.route('**/api/v1/sessions/fixture-session/room', route => { creates++; return route.fulfill({json: credential}); });
  await page.route('**/api/v1/rooms', route => route.fulfill({json: [{room_id: credential.room_id, session_title: 'Build together', members: []}]}));
  await page.goto('/#/agents');
  await expect(page.locator('.shell-main')).toBeVisible({timeout: 30_000});
  await page.locator('.shell-main').evaluate(el => (window as Window & {originalShell?: Element}).originalShell = el);
  await startSheet(page);
  await page.getByRole('button', {name: 'Start room', exact: true}).click();
  await expect.poll(() => roomCalls(page, 'open_host_room_window')).toHaveLength(1);
  await expect(page).toHaveURL(/#\/agents$/);
  expect(await page.evaluate(() => (window as Window & {originalShell?: Element}).originalShell === document.querySelector('.shell-main'))).toBe(true);
  expect((await roomCalls(page, 'open_host_room_window'))[0].args.credential).toEqual(credential);
  await page.getByRole('dialog', {name: 'Your room is open'}).getByRole('button', {name: 'Done', exact: true}).click();
  await page.locator('.navigator [data-nav-id="rooms"]').click();
  await page.getByRole('button', {name: 'Open room', exact: true}).click();
  await expect.poll(() => roomCalls(page, 'open_host_room_window')).toHaveLength(2);
  await expect(page).toHaveURL(/#\/rooms$/);
  expect(creates).toBe(1);
  expect(await page.evaluate(() => JSON.stringify({...localStorage}))).not.toContain(credential.token);
});

test('retrying a failed room window does not create another room or navigate away', async ({ page }) => {
  await nativeFixture(page);
  let creates = 0;
  await page.route('**/api/v1/sessions/fixture-session/room', route => { creates++; return route.fulfill({json: credential}); });
  await page.goto('/#/agents');
  await expect(page.locator('.shell-main')).toBeVisible({timeout: 30_000});
  await startSheet(page);
  await page.evaluate(() => { (window as unknown as {__roomNative: Fixture}).__roomNative.failOpen = true; });
  await page.getByRole('button', {name: 'Start room', exact: true}).click();
  // The failure line is announced (announceShown), not a role=alert region.
  await expect(page.locator('.form-error')).toContainText('Couldn’t open the room window. Could not open room window');
  await expect(page).toHaveURL(/#\/agents$/);
  await page.evaluate(() => { (window as unknown as {__roomNative: Fixture}).__roomNative.failOpen = false; });
  await page.getByRole('button', {name: 'Open room', exact: true}).click();
  await expect.poll(() => roomCalls(page, 'open_host_room_window')).toHaveLength(2);
  expect(creates).toBe(1);
});

test('a room without a session starts with its invitation and says who can open it', async ({ page }) => {
  await nativeFixture(page);
  const bodies: unknown[] = [];
  await page.route('**/api/v1/rooms', route => {
    if (route.request().method() !== 'POST') return route.fulfill({json: []});
    bodies.push(route.request().postDataJSON());
    return route.fulfill({json: credential});
  });
  await page.goto('/#/agents');
  await expect(page.locator('.shell-main')).toBeVisible({timeout: 30_000});
  await startSheet(page, '');
  await page.getByRole('button', {name: 'Start room', exact: true}).click();
  const sheet = page.getByRole('dialog', {name: 'Your room is open'});
  await expect(sheet.getByLabel('Invitation link')).toHaveValue(invitation.url);
  await expect(sheet.getByText('Only this Mac can open this link.', {exact: true})).toBeVisible();
  expect(bodies).toEqual([{name: 'Maya'}]);
  expect(await roomCalls(page, 'open_host_room_window')).toHaveLength(1);
  await sheet.getByRole('button', {name: 'Make it reachable…'}).click();
  await expect(page).toHaveURL(/#\/settings\/daemon$/);
  await expect(sheet).toHaveCount(0);
});

test('an invitation goes to this network or to Tailscale, and the choice is remembered', async ({ page }) => {
  await nativeFixture(page);
  await page.route('**/api/v1/rooms', route => route.fulfill({json: route.request().method() === 'POST' ? credential : []}));
  await page.goto('/#/agents');
  await expect(page.locator('.shell-main')).toBeVisible({timeout: 30_000});
  await startSheet(page, '');
  let invites = 0;
  const link = (host: string) => `https://${host}:7701/#/room/fixture-room/invite_1234567890`;
  // Registered last, so it answers before the sheet's own fixture.
  await page.route('**/api/v1/rooms/fixture-room/invites', route => { invites++; return route.fulfill({json: {...invitation, reach: 'network', url: link('192.168.1.20'),
    choices: [{reach: 'network', url: link('192.168.1.20')}, {reach: 'tailscale', url: link('100.101.102.103')}]}}); });
  await page.getByRole('button', {name: 'Start room', exact: true}).click();
  const sheet = page.getByRole('dialog', {name: 'Your room is open'});
  const who = sheet.getByRole('group', {name: 'Who is it for?'});
  await expect(who.getByRole('button', {name: 'People on this network'})).toHaveAttribute('aria-pressed', 'true');
  await expect(sheet.getByLabel('Invitation link')).toHaveValue(link('192.168.1.20'));
  await who.getByRole('button', {name: 'People in my Tailscale'}).click();
  await expect(sheet.getByLabel('Invitation link')).toHaveValue(link('100.101.102.103'));
  await expect(sheet.getByText('People in your Tailscale network can open this link.', {exact: true})).toBeVisible();
  await expect(sheet.getByRole('button', {name: 'Make it reachable…'})).toHaveCount(0);
  expect(invites).toBe(1);
  await sheet.getByRole('button', {name: 'Done', exact: true}).click();

  await page.evaluate(async () => {
    const path = '/e2e/fixtures/start-room.ts';
    (await import(path)).showStartRoom('');
  });
  await page.getByLabel('Your display name').fill('Maya');
  await page.getByRole('button', {name: 'Start room', exact: true}).click();
  await expect(sheet.getByLabel('Invitation link')).toHaveValue(link('100.101.102.103'));
  await expect(who.getByRole('button', {name: 'People in my Tailscale'})).toHaveAttribute('aria-pressed', 'true');
});

for (const scheme of ['light', 'dark'] as const) {
  test(`host window loads only the room, with isolated credentials and retry (${scheme})`, async ({ page }, info) => {
    await nativeFixture(page, true);
    await page.addInitScript(scheme => {
      localStorage.setItem('otto_scheme', scheme);
      (window as unknown as {__roomNative: Fixture}).__roomNative.failRead = true;
    }, scheme);
    const chunks: string[] = [];
    page.on('request', req => { if (new URL(req.url()).pathname === '/src/shell/App.svelte') chunks.push(req.url()); });
    await page.routeWebSocket('**/ws/rooms/fixture-room', socket => {
      socket.send(JSON.stringify({type: 'snapshot', room: {room_id: 'fixture-room', member_id: 'host-member', host_member_id: 'host-member', admission: 'admitted', session_title: 'Build together', members: [], messages: []}}));
    });
    await page.goto('/#/room-host/fixture-room');
    await expect(page.getByRole('alert')).toContainText('Room context unavailable');
    await page.evaluate(() => { (window as unknown as {__roomNative: Fixture}).__roomNative.failRead = false; });
    await page.getByRole('button', {name: 'Retry', exact: true}).click();
    await expect(page.getByRole('button', {name: 'Invite someone…', exact: true})).toBeVisible();
    await expect(page.locator('.shell-main')).toHaveCount(0);
    expect(chunks).toEqual([]);
    expect(page.url()).not.toContain(credential.token);
    const storage = await page.evaluate(() => JSON.stringify({...localStorage}));
    expect(storage).not.toContain(credential.token);
    expect(storage).not.toContain('room-host');
    await page.screenshot({path: info.outputPath(`host-room-${scheme}.png`)});
  });
}

test('the people of a room without a session are offered no control', async ({ page }) => {
  await nativeFixture(page, true);
  const person = {connected: true, generation: 1, audio_joined: false, muted: true, room_muted: false, presenter_requested: false, presenter_allowed: false};
  const sent: {type: string; role?: string}[] = [];
  await page.routeWebSocket('**/ws/rooms/fixture-room', socket => {
    socket.onMessage(raw => { sent.push(JSON.parse(String(raw))); });
    socket.send(JSON.stringify({type: 'snapshot', room: {room_id: 'fixture-room', member_id: 'host-member', host_member_id: 'host-member', admission: 'admitted', session_title: 'Design talk', messages: [], members: [
      {...person, id: 'host-member', name: 'Maya', role: 'host', admission: 'admitted', control_requested: false},
      {...person, id: 'in', name: 'Alex', role: 'editor', admission: 'admitted', control_requested: true},
      {...person, id: 'waiting', name: 'Sam', role: 'editor', admission: 'pending', control_requested: false},
    ]}}));
  });
  await page.goto('/#/room-host/fixture-room');
  const people = page.getByTestId('room-people').getByRole('region', {name: 'Participants'});
  await expect(people.getByText('Guest · Connected')).toBeVisible();
  await expect(people).not.toContainText(/control|terminal|view only/i);
  await expect(people.getByRole('combobox')).toHaveCount(0);
  await people.getByRole('button', {name: 'Admit', exact: true}).click();
  await expect.poll(() => sent.find(a => a.type === 'admit')).toMatchObject({member_id: 'waiting', role: 'viewer'});
});

test('a room that ends while its host looks at it says Room closed, not that it is open elsewhere', async ({ page }) => {
  await nativeFixture(page, true);
  let end = () => {};
  await page.routeWebSocket('**/ws/rooms/fixture-room', socket => {
    end = () => socket.send(JSON.stringify({type: 'ended', reason: 'The room reached its time limit'}));
    socket.send(JSON.stringify({type: 'snapshot', room: {room_id: 'fixture-room', member_id: 'host-member', host_member_id: 'host-member', admission: 'admitted', session_title: 'Design talk', members: [], messages: []}}));
  });
  await page.goto('/#/room-host/fixture-room');
  await expect(page.getByRole('button', {name: 'Invite someone…', exact: true})).toBeVisible();
  end();
  await expect(page.getByRole('heading', {name: 'Room closed'})).toBeVisible();
  await expect(page.getByText('The room reached its time limit')).toBeVisible();
  await expect(page.getByText('Open in another window')).toHaveCount(0);
});

// Browser (no Rune): a hosted room opens in its own tab and receives the
// credential from the tab that opened it by postMessage. The credential is
// often a Svelte `$state` proxy (StartRoomModal's `created`), which
// postMessage cannot clone — the reply threw DataCloneError and the room tab
// timed out with "The Otto tab that started this room didn't answer".
test('browser room tab receives a proxied host credential from its opener', async ({ page }) => {
  await page.goto('/#/rooms');
  await expect(page.locator('.navigator')).toBeVisible({ timeout: 30_000 });
  const popupPromise = page.waitForEvent('popup');
  await page.evaluate(async (credential) => {
    // Served by Vite inside the page; paths as values so tsc does not resolve them.
    const accessPath = '/src/modules/rooms/room-access.ts', windowPath = '/src/modules/rooms/room-window.ts';
    const access = await import(/* @vite-ignore */ accessPath) as { rememberRoom(origin: string, c: unknown): void };
    const win = await import(/* @vite-ignore */ windowPath) as { openHostedRoom(id: string): Promise<void> };
    // A Proxy is exactly what postMessage refuses to clone.
    access.rememberRoom(location.origin, new Proxy({ ...credential }, {}));
    await win.openHostedRoom(credential.room_id);
  }, credential);
  const popup = await popupPromise;
  await expect(popup).toHaveURL(/#\/room-host\/fixture-room$/);
  // The tab got its credential: it goes on to connect instead of failing.
  await expect(popup.getByText(/Connecting to the room|Connection interrupted|Room closed/).first()).toBeVisible({ timeout: 15_000 });
  await expect(popup.getByText('didn’t answer', { exact: false })).toHaveCount(0);
});
