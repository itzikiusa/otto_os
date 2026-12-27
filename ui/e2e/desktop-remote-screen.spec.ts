import { expect, test } from '@playwright/test';
import { holdPicture, mockNativeScreen, macSays, screenCalls } from './native-screen-mock';
import { computer, control, PAIR_AGAIN, saysInFull, shot, standIn } from './remote-work-fixture';

// Rooms → My computers and another Mac open in a window, with the shell and the
// other Mac acted out. The rules a person relies on: every screen is one click
// away, a menu is never behind the picture, Stop there means stopped here, and
// nothing about this Mac is allowed without their yes.

test.use({ serviceWorkers: 'block' });
test.describe.configure({ timeout: 60_000 });
let errors: string[] = [];
test.beforeEach(async ({ page }) => {
  errors = [];
  page.on('pageerror', (e) => errors.push(e.message));
  await page.route('**/api/v1/rooms', (r) => r.fulfill({ json: [] }));
});
test.afterEach(() => expect(errors, errors.join('\n')).toEqual([]));

const SCREEN = '/remote-work/computers/c1/screen';

test('one click opens a Mac; its screens are tabs, and a menu takes the picture\'s place', async ({ page }) => {
  await mockNativeScreen(page);
  const w = await standIn(page);
  await page.goto('/#/rooms');
  const row = page.getByTestId('computer-row');
  await expect(row).toContainText('Studio', { timeout: 20_000 });
  await expect(row).toContainText('Direct');
  await shot(page, 'rooms-lobby');
  await row.getByRole('button', { name: 'Open Studio' }).click();
  // Its own window is asked for first; this shell has none, so it opens here.
  await expect.poll(() => screenCalls(page, 'open_popout')).toEqual([{ route: 'rooms/computer/c1', title: 'Studio' }]);
  await expect(page).toHaveURL(/#\/rooms\/computer\/c1$/);

  const tabs = page.getByRole('tablist', { name: 'Screens of Studio' });
  await expect(tabs.getByRole('tab')).toHaveText(['LG HDR 4K', 'Built-in Display', 'Sidecar Display']);
  await expect(tabs.getByRole('tab', { name: 'Built-in Display' })).toHaveAttribute('aria-selected', 'true');
  await expect(page.getByTestId('computer-status')).toHaveText('60 fps · 35 ms · Direct');
  expect(w.calls).toEqual([{ method: 'POST', path: SCREEN, body: { take_over: false } }]);
  await expect(async () => {
    const at = (await screenCalls(page, 'screen_bounds')).at(-1)!;
    const box = (await page.getByTestId('computer-screen').boundingBox())!;
    expect(Math.round(Number(at.y))).toBe(Math.round(box.y));
    expect(Math.round(Number(at.width))).toBe(Math.round(box.width));
  }).toPass({ timeout: 5000 });
  await expect.poll(async () => (await screenCalls(page, 'screen_focus')).length).toBeGreaterThan(0);

  await tabs.getByRole('tab', { name: 'LG HDR 4K' }).click();
  await expect.poll(() => screenCalls(page, 'screen_show')).toEqual([{ session: 's1', target: 'screen:2' }]);
  await expect(tabs.getByRole('tab', { name: 'LG HDR 4K' })).toHaveAttribute('aria-selected', 'true');

  // One app is a tab too, and closing it leads back to the main screen.
  await page.getByRole('button', { name: 'Show one app' }).click();
  await expect.poll(async () => (await screenCalls(page, 'screen_visible')).at(-1)?.visible).toBe(false);
  await expect(page.getByTestId('computer-screen').locator('img')).toBeVisible();
  await page.getByRole('menuitemcheckbox', { name: 'GoLand' }).click();
  await expect.poll(async () => (await screenCalls(page, 'screen_visible')).at(-1)?.visible).toBe(true);
  await expect(page.getByRole('tab', { name: 'GoLand' })).toHaveAttribute('aria-selected', 'true');
  await shot(page, 'rooms-computer');
  await page.getByRole('button', { name: 'Close GoLand' }).click();
  await expect(tabs.getByRole('tab', { name: 'Built-in Display' })).toHaveAttribute('aria-selected', 'true');

  await page.getByRole('button', { name: 'Send…' }).click();
  await page.getByRole('menuitem', { name: /Force Quit/ }).click();
  await expect.poll(() => screenCalls(page, 'screen_send')).toEqual([{ session: 's1', shortcut: 'force_quit' }]);

  await page.getByTestId('page-header').getByRole('button', { name: 'More actions' }).click();
  await page.getByRole('menuitem', { name: 'Disconnect' }).click();
  await expect(page).toHaveURL(/#\/rooms$/);
  await expect.poll(() => w.calls.at(-1)).toMatchObject({ method: 'DELETE', path: `${SCREEN}/s1` });
  // What was used last is one click away the next time.
  await expect(page.getByTestId('computer-row').getByRole('button', { name: 'Built-in Display' })).toBeVisible();
});

test('a screen that is unplugged leads to the main one with a note, never to an empty window', async ({ page }) => {
  await mockNativeScreen(page, { showing: 'screen:2' });
  await standIn(page);
  await page.goto('/#/rooms/computer/c1');
  const tabs = page.getByRole('tablist', { name: 'Screens of Studio' });
  await expect(tabs.getByRole('tab', { name: 'LG HDR 4K' })).toHaveAttribute('aria-selected', 'true', { timeout: 20_000 });
  await macSays(page, {
    kind: 'state', showing: 'screen:1', note: 'LG HDR 4K was disconnected. This is the main screen.',
    screens: [{ id: 'screen:1', name: 'Built-in Display', x: 0, y: 0, width: 1512, height: 982, main: true }],
  });
  await expect(tabs.getByRole('tab')).toHaveText(['Built-in Display']);
  await expect(page.getByTestId('computer-note')).toContainText('LG HDR 4K was disconnected');
  await expect(tabs.getByRole('tab')).toHaveAttribute('aria-selected', 'true');
  await expect(page.getByTestId('computer-problem')).toHaveCount(0);
});

test('Stop on the other Mac is not answered by asking again and again', async ({ page }) => {
  await mockNativeScreen(page);
  const w = await standIn(page);
  await page.goto('/#/rooms/computer/c1');
  await expect(page.getByTestId('computer-status')).toContainText('60 fps', { timeout: 20_000 });
  const asks = (): number => w.calls.filter((c) => c.method === 'POST' && c.path === SCREEN).length;
  w.fail[`POST ${SCREEN}`] = { status: 409, message: 'Stopped on Studio' };
  w.computers = [computer({ control: { allowed: true, state: 'stopped', used_by: null, view_only: false, screens: 3 } })];
  await macSays(page, { kind: 'link', phase: 'ended', why: 'Stopped on Studio', code: null });
  const card = page.getByTestId('computer-problem');
  await expect(card).toContainText('Stopped there');
  await expect(card).toContainText('Allow again');
  await shot(page, 'rooms-computer-stopped');
  expect(asks()).toBe(2);
  await page.waitForTimeout(2500); // ui-guards: allow — a second try by itself would have been sent by now
  expect(asks(), 'only a person asks again now').toBe(2);
  // Allowed there again: one click here.
  w.fail = {};
  w.computers = [computer()];
  await card.getByRole('button', { name: 'Connect again' }).click();
  await expect(page.getByTestId('computer-status')).toContainText('60 fps');
});

test('until there is a picture it connects; a reason instead of one is said once, with what helps', async ({ page }) => {
  await mockNativeScreen(page, { screens: [], showing: 'app:com.google.Chrome' });
  await standIn(page);
  await page.goto('/#/rooms');
  await expect(page.getByTestId('computer-row')).toBeVisible({ timeout: 20_000 });
  await holdPicture(page, true);
  await page.evaluate(() => { location.hash = '#/rooms/computer/c1'; });
  await expect.poll(async () => (await screenCalls(page, 'screen_open')).length).toBe(1);
  await expect(page.getByText('Connecting to Studio…')).toBeVisible();
  const blank = page.getByTestId('computer-blank');
  await page.waitForTimeout(300); // ui-guards: allow — the first, empty state has long been heard
  await expect(page.getByText('Connecting to Studio…')).toBeVisible();
  await expect(blank).toHaveCount(0);

  const NONE = 'None of the apps you may use is open on that Mac.';
  await macSays(page, { kind: 'state', showing: '', note: NONE });
  await expect(blank).toContainText('Choose an app');
  await expect(blank).toContainText(NONE);
  await expect(page.getByTestId('computer-note'), 'said once').toHaveCount(0);
  await shot(page, 'rooms-computer-choose');
  await blank.getByRole('button', { name: 'GoLand' }).click();
  await expect.poll(() => screenCalls(page, 'screen_show')).toEqual([{ session: 's1', target: 'app:com.jetbrains.goland' }]);
  await expect(blank).toHaveCount(0);
  await expect.poll(async () => (await screenCalls(page, 'screen_visible')).at(-1)?.visible).toBe(true);

  await expect(page.getByRole('button', { name: 'Send…' }), 'that Mac would ignore them').toHaveCount(0);

  // Locked with that limit: its lock screen is not shown either.
  await macSays(page, { kind: 'state', showing: '', locked: true, note: 'That Mac is locked. Someone has to unlock it there.' });
  await expect(blank).toContainText('Studio is locked');
  await expect(blank.getByRole('button')).toHaveCount(0);
  await expect(page.getByText(/Type (its|the) password/)).toHaveCount(0);
  await expect(page.getByTestId('computer-status')).toHaveText('Locked');
});

test('two windows never fight: the one that lost it waits for a person', async ({ page, context }) => {
  await mockNativeScreen(page);
  const w = await standIn(page);
  await page.goto('/#/rooms/computer/c1');
  await expect(page.getByTestId('computer-status')).toContainText('60 fps', { timeout: 20_000 });
  const asks = (): number => w.calls.filter((c) => c.method === 'POST' && c.path === SCREEN).length;
  await macSays(page, { kind: 'link', phase: 'ended', why: 'Opened again.', code: 'replaced' });
  const card = page.getByTestId('computer-problem');
  await expect(card).toContainText('Open in another window');
  await shot(page, 'rooms-computer-elsewhere');
  await page.waitForTimeout(2500); // ui-guards: allow — a second try by itself would have been sent by now
  expect(asks()).toBe(1);
  await card.getByRole('button', { name: 'Show it here' }).click();
  await expect(page.getByTestId('computer-status')).toContainText('60 fps');
  expect(asks()).toBe(2);

  // Opened in the page of another window: this one gives it up at once.
  const other = await context.newPage();
  await other.route('**/api/v1/rooms', (r) => r.fulfill({ json: [] }));
  await mockNativeScreen(other);
  await standIn(other);
  await other.goto('/#/rooms');
  await other.getByRole('button', { name: 'More for Studio' }).click({ timeout: 20_000 });
  await other.getByRole('menuitem', { name: 'Open in this window' }).click();
  await expect(card).toContainText('Open in another window');
  await expect(other.getByTestId('computer-status')).toContainText('60 fps');
  await other.close();
});

test('a window of its own closes when the Mac moves to the main one', async ({ page, context }) => {
  await mockNativeScreen(page);
  const w = await standIn(page);
  await page.goto('/?popout=1#/rooms/computer/c1');
  await expect(page.getByTestId('computer-status')).toContainText('60 fps', { timeout: 20_000 });
  const main = await context.newPage();
  await main.route('**/api/v1/rooms', (r) => r.fulfill({ json: [] }));
  await mockNativeScreen(main);
  await standIn(main);
  await main.goto('/#/rooms');
  await main.getByRole('button', { name: 'More for Studio' }).click({ timeout: 20_000 });
  await main.getByRole('menuitem', { name: 'Open in this window' }).click();
  await expect.poll(async () => (await screenCalls(page, 'window_close')).length).toBe(1);
  await expect.poll(() => w.calls.at(-1)).toMatchObject({ method: 'DELETE', path: `${SCREEN}/s1` });
  await main.close();
});

test('settings changed outside Otto: control is off, and the switch is the way back', async ({ page }) => {
  await mockNativeScreen(page);
  const w = await standIn(page);
  w.host = { ...w.host, control: control({ changed_outside: true }) };
  await page.goto('/#/rooms');
  const mine = page.getByTestId('let-control');
  await expect(mine).toContainText('something other than Otto changed these settings', { timeout: 20_000 });
  await expect(mine.getByRole('switch', { name: 'Let my other Macs control this one' })).toBeEnabled();
  // Staying awake is no step, so it does not stand in the way of "Ready".
  w.host = { ...w.host, control: control({ enabled: true, permissions: { ...w.host.control.permissions!, capture: true, control: true, network: false } }) };
  await page.reload();
  await expect(mine).toContainText('Ready over Tailscale', { timeout: 20_000 });
  await expect(mine.getByTestId('check-network')).toBeVisible();
  await expect(mine.getByTestId('check-awake')).toBeHidden();
  await mine.getByText('More options').click();
  await expect(mine.getByTestId('check-awake')).toContainText('Optional');
});

test('macOS here keeps Otto off the network: the page says where to allow it, and goes on by itself', async ({ page }) => {
  await mockNativeScreen(page);
  const w = await standIn(page);
  await page.goto('/#/rooms/computer/c1');
  await expect(page.getByTestId('computer-status')).toContainText('60 fps', { timeout: 20_000 });
  await macSays(page, { kind: 'link', phase: 'reconnecting', why: null, code: 'network' });
  const said = page.getByTestId('computer-no-network');
  await expect(said).toContainText('macOS keeps Otto off your network');
  await expect.poll(async () => (await screenCalls(page, 'screen_visible')).at(-1)?.visible).toBe(false);
  await said.getByRole('button', { name: 'Allow…' }).click();
  await expect.poll(() => w.calls.at(-1)).toEqual({ method: 'POST', path: '/remote-work/host/control/ask', body: { what: 'network' } });
  await macSays(page, { kind: 'link', phase: 'connected', why: null, code: null });
  await expect(said).toHaveCount(0);
  await expect.poll(async () => (await screenCalls(page, 'screen_visible')).at(-1)?.visible).toBe(true);
});

test('what this Mac has to say stands above the picture, not behind it', async ({ page }) => {
  await mockNativeScreen(page);
  await standIn(page);
  await page.goto('/#/rooms/computer/c1');
  await expect(page.getByTestId('computer-status')).toContainText('60 fps', { timeout: 20_000 });
  await page.getByTestId('page-header').getByRole('button', { name: 'More actions' }).click();
  await page.getByRole('menuitemcheckbox', { name: 'Send all shortcuts' }).click();
  await macSays(page, { kind: 'grab', on: false });
  const notice = page.getByTestId('computer-no-grab');
  await expect(notice).toContainText('stay on this Mac');
  await expect.poll(async () => (await screenCalls(page, 'screen_options')).at(-1)?.all_shortcuts).toBe(false);
  await shot(page, 'rooms-computer-no-grab');
  await notice.getByRole('button', { name: 'Allow…' }).click();
  await expect.poll(async () => (await screenCalls(page, 'screen_ask_shortcuts')).length).toBe(1);
  const box = (await notice.boundingBox())!, picture = (await page.getByTestId('computer-screen').boundingBox())!;
  expect(box.y + box.height).toBeLessThanOrEqual(picture.y + 1);
});

test('a Mac in use is taken over only after a yes', async ({ page }) => {
  await mockNativeScreen(page);
  const w = await standIn(page, { computers: [computer({ control: { allowed: true, state: 'in_use', used_by: 'Laptop', view_only: false, screens: 3 } })] });
  w.fail[`POST ${SCREEN}`] = { status: 409, message: 'In use by Laptop' };
  await page.goto('/#/rooms/computer/c1');
  const card = page.getByTestId('computer-problem');
  await expect(card).toContainText('In use by Laptop', { timeout: 20_000 });
  w.fail = {};
  await card.getByRole('button', { name: 'Take over…' }).click();
  const ask = page.getByRole('dialog', { name: 'Take over Studio?' });
  await expect(ask).toContainText('Their connection to Studio ends');
  await ask.getByRole('button', { name: 'Cancel' }).click();
  expect(w.calls.map((c) => c.body)).toEqual([{ take_over: false }]);
  await card.getByRole('button', { name: 'Take over…' }).click();
  await ask.getByRole('button', { name: 'Take over' }).click();
  await expect(page.getByTestId('computer-status')).toContainText('60 fps');
  expect(w.calls.at(-1)?.body).toEqual({ take_over: true });
});

test('each Mac that can\'t be opened says why and what to do', async ({ page }) => {
  await mockNativeScreen(page);
  const off = { allowed: false, state: 'off' as const, used_by: null, view_only: false, screens: 0 };
  await standIn(page, { computers: [
    computer({ id: 'old', name: 'Mini', control: null }),
    computer({ id: 'off', name: 'Loft', control: off }),
    computer({ id: 'gone', name: 'Office', state: 'offline', control: null, path: null }),
    computer({ id: 'other', name: 'Attic', state: 'identity_changed', control: null, path: null }),
  ] });
  await page.goto('/#/rooms');
  const rows = page.getByTestId('computer-row');
  await expect(rows).toHaveCount(4, { timeout: 20_000 });
  await expect(rows.nth(0)).toContainText('Update Otto on Mini');
  await expect(rows.nth(1)).toContainText('turn on “Let my other Macs control this one”');
  await expect(rows.nth(2)).toContainText('Not reachable');
  await expect(rows.nth(3)).toContainText('Nothing was sent');
  await expect(page.getByRole('button', { name: /^Open (Mini|Loft|Office|Attic)$/ })).toHaveCount(0);
  await shot(page, 'rooms-lobby-states');
});

test('this Mac is controlled only after a yes, a checklist and a compared code', async ({ page }) => {
  await mockNativeScreen(page);
  const w = await standIn(page, { computers: [] });
  await page.goto('/#/rooms');
  const mine = page.getByTestId('let-control');
  const toggle = mine.getByRole('switch', { name: 'Let my other Macs control this one' });
  await expect(toggle).toHaveAttribute('aria-checked', 'false', { timeout: 20_000 });
  await toggle.click();
  const ask = page.getByRole('dialog', { name: 'Let your other Macs control this one?' });
  await ask.getByRole('button', { name: 'Cancel' }).click();
  expect(w.calls).toEqual([]);
  await toggle.click();
  await ask.getByRole('button', { name: 'Turn on' }).click();
  await expect(toggle).toHaveAttribute('aria-checked', 'true');
  expect(w.calls).toEqual([{ method: 'PUT', path: '/remote-work/host', body: { control_enabled: true } }]);

  await expect(mine.getByTestId('check-reach')).toHaveAttribute('data-done', 'true');
  await expect(mine.getByTestId('check-control')).toContainText('System & App Protection Override');
  await mine.getByTestId('check-capture').getByRole('button').click();
  await expect.poll(() => w.calls.at(-1)).toEqual({ method: 'POST', path: '/remote-work/host/control/ask', body: { what: 'capture' } });
  await shot(page, 'rooms-checklist');
  // Allowed in System Settings: the list notices by itself, and goes when all is done.
  w.host = { ...w.host, control: control({ enabled: true, permissions: { ...w.host.control.permissions!, capture: true, control: true, stays_awake: true } }) };
  await expect(mine.getByTestId('check-capture')).toHaveCount(0);
  await expect(mine).toContainText('Ready');

  w.host = { ...w.host, pending: [{ id: 'q1', name: 'Laptop', peer_ip: '192.168.1.7', code: '042917', expires_at: new Date(Date.now() + 200_000).toISOString() }] };
  await page.reload();
  const request = mine.getByTestId('remote-ask');
  await expect(request).toContainText('042 917', { timeout: 20_000 });
  for (const box of await request.getByRole('checkbox').all()) await expect(box).not.toBeChecked();
  await expect(request.getByRole('button', { name: 'The codes match, approve' })).toBeDisabled();
  await request.getByRole('checkbox', { name: /Control this Mac/ }).check();
  await request.getByRole('button', { name: 'The codes match, approve' }).click();
  await expect(mine.getByRole('list', { name: 'Macs allowed here' })).toContainText('Laptop');
  expect(w.calls.at(-1)).toEqual({ method: 'POST', path: '/remote-work/host/pairings/q1/approve', body: { control: true, commands: false } });

  w.host = { ...w.host, control: { ...w.host.control, session: { client_id: 'k1', client_name: 'Laptop', since: new Date().toISOString() } } };
  await page.reload();
  await expect(mine.getByTestId('controlled-now')).toContainText('Laptop controls this Mac', { timeout: 20_000 });
  await mine.getByRole('button', { name: 'Stop', exact: true }).click();
  await expect(mine.getByTestId('controlled-now')).toHaveCount(0);
  await mine.getByRole('button', { name: 'Allow again' }).click();
  await expect(mine.getByRole('button', { name: 'Allow again' })).toHaveCount(0);
  expect(w.calls.slice(-2).map((c) => c.path)).toEqual(['/remote-work/host/control/stop', '/remote-work/host/control/allow']);
});

test('why a Mac can\'t be allowed yet stays beside it, in full', async ({ page }) => {
  await page.clock.install();
  await mockNativeScreen(page);
  const w = await standIn(page, { computers: [] });
  const seen = new Date().toISOString();
  const client = { created_at: seen, last_seen_at: seen, last_ip: null, can_work: true, can_control: false };
  w.host = { ...w.host, control: control({ enabled: true }), clients: [{ id: 'k1', name: 'Laptop', ...client }, { id: 'k2', name: 'Mini', ...client }] };
  w.fail['PATCH /remote-work/host/clients/k1'] = { status: 409, message: PAIR_AGAIN };
  await page.goto('/#/rooms');
  const rows = page.getByRole('list', { name: 'Macs allowed here' }).getByRole('listitem');
  await rows.getByRole('button', { name: 'Allow Laptop' }).click({ timeout: 20_000 });
  await saysInFull(page, rows.filter({ hasText: 'Laptop' }), 'Couldn’t allow Laptop');
  await shot(page, 'rooms-pair-again');
  // Another Mac is allowed meanwhile: this advice is not about that one.
  await rows.getByRole('button', { name: 'Allow Mini' }).click();
  await expect(rows.filter({ hasText: 'Mini' })).toContainText('May control this Mac');
  await expect(page.getByTestId('mac-problem')).toContainText(PAIR_AGAIN);
  w.fail = {};
  await rows.getByRole('button', { name: 'Allow Laptop' }).click();
  await expect(rows.filter({ hasText: 'Laptop' })).toContainText('May control this Mac');
  await expect(page.getByTestId('mac-problem')).toHaveCount(0);
});

test('control is limited to chosen apps in one step, and never to none', async ({ page }) => {
  await mockNativeScreen(page);
  const w = await standIn(page);
  w.host = { ...w.host, control: control({ enabled: true, apps: ['com.apple.Terminal', 'com.gone.App'] }) };
  w.fail['GET /remote-work/host/apps'] = { status: 500, message: 'the apps could not be read' };
  await page.goto('/#/rooms');
  await page.getByTestId('let-control').getByText('More options').click({ timeout: 20_000 });
  const limit = page.getByTestId('app-limit');
  await expect(limit).toContainText('Couldn’t load the apps on this Mac');
  w.fail = {};
  await limit.getByRole('button', { name: 'Retry' }).click();
  const list = limit.getByRole('group', { name: 'Apps other Macs may use' });
  const boxes = list.getByRole('checkbox');
  await expect(boxes).toHaveCount(44);
  // The chosen ones come first, also one that is not installed any more.
  await expect(list.locator('label').nth(0)).toContainText('com.gone.App');
  await expect(list.locator('label').nth(1)).toContainText('Terminal');
  await expect(boxes.nth(1)).toBeChecked();
  await expect(boxes.nth(2)).not.toBeChecked();
  expect((await list.boundingBox())!.height).toBeLessThanOrEqual(280);
  await list.scrollIntoViewIfNeeded();
  await shot(page, 'rooms-app-limit');

  const save = limit.getByRole('button', { name: 'Save' });
  await expect(save).toHaveCount(0);
  await boxes.nth(0).uncheck();
  await boxes.nth(1).uncheck();
  await expect(save).toBeDisabled();
  await limit.getByRole('searchbox', { name: 'Find an app' }).fill('goland');
  await expect(boxes).toHaveCount(1);
  await boxes.first().check();
  await limit.getByRole('searchbox', { name: 'Find an app' }).fill('no such app');
  await expect(limit).toContainText('No app matches “no such app”');
  expect(w.calls, 'nothing is sent before Save').toEqual([]);
  await save.click();
  await expect(save).toHaveCount(0);
  expect(w.calls).toEqual([{ method: 'PUT', path: '/remote-work/host', body: { control_apps: ['com.jetbrains.goland'] } }]);

  await limit.getByRole('radio', { name: 'Everything' }).check();
  await save.click();
  await expect.poll(() => w.calls.at(-1)?.body).toEqual({ control_apps: null });
  await expect(limit.getByRole('radio', { name: 'Everything' })).toBeChecked();
});

test('a Mac that can\'t share its screens says so and stays off', async ({ page }) => {
  await mockNativeScreen(page);
  const w = await standIn(page);
  w.host = { ...w.host, control: control({ permissions: { ...control().permissions!, supported: false } }) };
  await page.goto('/#/rooms');
  const mine = page.getByTestId('let-control');
  await expect(mine).toContainText('built-in video encoder', { timeout: 20_000 });
  await expect(mine.getByRole('switch', { name: 'Let my other Macs control this one' })).toBeDisabled();
  // It may still open the others.
  await expect(page.getByRole('button', { name: 'Open Studio' })).toBeEnabled();
});

test('in a browser a Mac can be added, and opening it needs the app', async ({ page }) => {
  const w = await standIn(page, { computers: [] });
  await page.goto('/#/rooms');
  await page.getByRole('button', { name: 'Add a Mac…' }).click({ timeout: 20_000 });
  const dialog = page.getByRole('dialog', { name: 'Add a Mac' });
  await dialog.getByRole('button', { name: 'Add Studio' }).click();
  await expect(dialog.getByRole('img', { name: 'Code 0 4 2 9 1 7' })).toBeVisible();
  await shot(page, 'rooms-add-code');
  // Its yes alone adds nothing.
  w.asking = { ...w.asking, status: 'allowed' };
  await expect(dialog).toContainText('Does Studio show this code?');
  await dialog.getByRole('button', { name: 'The codes match' }).click();
  await expect(dialog).toContainText('Adding Studio…');
  w.computers = [computer()];
  w.asking = { ...w.asking, status: 'approved', computer_id: 'c1' };
  await expect(dialog).toContainText('Studio was added');
  await dialog.getByRole('button', { name: 'Done' }).click();
  await expect(page.getByTestId('computer-row')).toContainText('Studio');
  await expect(page.getByTestId('needs-app')).toContainText('use the Otto app');
  await expect(page.getByRole('button', { name: 'Open Studio' })).toHaveCount(0);
  await page.goto('/#/rooms/computer/c1');
  await expect(page.getByText('This needs the Otto app')).toBeVisible();
  expect(w.calls.filter((c) => c.path === SCREEN)).toEqual([]);
});
