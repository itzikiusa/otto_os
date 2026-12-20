import { expect, test, type Page } from '@playwright/test';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';
import { taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block' });

test('another Otto signs in at its own origin and leaves this computer intact', async ({ page, context, request, baseURL }, info) => {
  test.setTimeout(90_000);
  const remote = 'https://studio.example.invalid:5173';
  const peer = 'https://studio.tail42.ts.net';
  let requests = 0;
  let signIns = 0;
  const user = { id: 'other-user', username: 'fixture', display_name: 'Other account', is_root: false };
  // No network access to the fixture host. Serve the same UI under a second
  // origin, with its own fake daemon. Block Vite HMR and app sockets there.
  await context.routeWebSocket(/^wss:\/\/studio\.example\.invalid[:/]/, () => {});
  // A regression of the 5173 special case must never hit an installed daemon.
  await context.route(/^https?:\/\/(?:localhost|127\.0\.0\.1):7700\//, r => r.abort());
  await context.routeWebSocket(/^wss?:\/\/(?:localhost|127\.0\.0\.1):7700\//, () => {});
  await context.route(peer + '/**', async (route) => {
    requests++;
    await route.abort();
  });
  await context.route(remote + '/**', async (route) => {
    requests++;
    const req = route.request();
    const { pathname, search } = new URL(req.url());
    if (pathname === '/') {
      // Playwright WebKit exposes a suppressed referrer as an empty value.
      expect(req.headers().referer ?? '').toBe('');
      expect(req.headers().authorization).toBeUndefined();
    }
    if (pathname.startsWith('/api/')) {
      if (pathname === '/api/v1/meta') return route.fulfill({ json: { needs_onboarding: false, version: 'fixture', tools: [], providers: [] } });
      if (pathname === '/api/v1/auth/login') {
        signIns++;
        expect(req.headers().authorization).toBeUndefined();
        expect(req.postDataJSON()).toEqual({ username: 'fixture', password: 'fixture-only' });
        return route.fulfill({ json: { user, token: 'other-fixture-token' } });
      }
      if (pathname === '/api/v1/auth/capabilities') {
        expect(req.headers().authorization).toBe('Bearer other-fixture-token');
        return route.fulfill({ json: { capabilities: {} } });
      }
      if (pathname === '/api/v1/auth/me') return route.fulfill({ json: { user, real_user: user } });
      return route.fulfill({ json: [] });
    }
    const local = new URL(baseURL!);
    local.pathname = pathname;
    local.search = search;
    const response = await request.get(local.href, { maxRedirects: 0 });
    await route.fulfill({ response });
    await response.dispose();
  });
  await page.route('**/api/v1/phone/device/me', (r) => r.fulfill({ json: { device: null } }));
  await page.route('**/api/v1/phone/status', (r) => r.fulfill({ json: {
    installed: true, logged_in: true, self_name: 'local.tail42.ts.net',
    devices: [{ name: 'studio', dns_name: 'studio.tail42.ts.net', online: true, os: 'macOS' }],
  } }));
  await page.goto('/#/settings/remote-computers');
  const address = page.getByLabel('Otto address', { exact: true });
  await expect(address).toBeVisible({ timeout: 20_000 });
  const localIdentity = () => page.evaluate(() => [localStorage.getItem('otto_base'), localStorage.getItem('otto_token')]);
  const before = await localIdentity();
  expect(before[1]).toBeTruthy();

  await address.fill(remote + '/#/pair/never-store');
  await address.press('Enter');
  await expect(address).toHaveAttribute('aria-invalid', 'true');
  await page.getByText('Find a Mac on Tailscale').click();
  await page.getByLabel('Online Macs').selectOption(peer);
  await expect(address).toHaveValue(peer);
  await address.press('Enter');
  const dialog = page.getByRole('dialog', { name: 'Connect to another Otto?' });
  await expect(dialog).toContainText(peer);
  await page.keyboard.press('Escape');
  await expect(dialog).toBeHidden();
  expect(requests).toBe(0);

  await expect(page.getByLabel('Online Macs')).toHaveValue(peer);
  await address.fill(remote + '/settings');
  await expect(page.getByLabel('Online Macs')).toHaveValue('');
  await page.getByRole('button', { name: 'Use ' + remote }).click();
  await expect(address).toHaveValue(remote);
  expect(requests).toBe(0);
  await address.press('Enter');
  await dialog.getByRole('checkbox').check();
  const opened = context.waitForEvent('page');
  await dialog.getByRole('button', { name: 'Open in browser' }).click();
  const other = await opened;
  await expect(other.locator('.login-sub')).toContainText(remote, { timeout: 35_000 });
  expect(await other.evaluate(() => [window.opener, localStorage.getItem('otto_base'), localStorage.getItem('otto_token')])).toEqual([null, null, null]);
  await other.getByLabel('Username').fill('fixture');
  await other.getByLabel('Password', { exact: true }).fill('fixture-only');
  await other.getByLabel('Password', { exact: true }).press('Enter');
  await expect(other.locator('.shell')).toBeVisible({ timeout: 25_000 });
  expect(signIns).toBe(1);
  expect(await other.evaluate(() => localStorage.getItem('otto_token'))).toBe('other-fixture-token');
  await other.close();

  expect(await localIdentity()).toEqual(before);
  await expect(address).toHaveValue(remote);
  await page.reload();
  const list = page.getByRole('list', { name: 'Saved computers' });
  await expect(list.getByRole('button', { name: remote, exact: true })).toBeVisible();
  await list.getByRole('button', { name: 'Rename ' + remote }).click();
  await page.getByRole('dialog').getByRole('textbox').fill('Studio');
  await page.getByRole('button', { name: 'Save', exact: true }).click();
  await page.reload();
  await expect(list).toContainText('Studio');
  await expect(list).toContainText(remote);
  await page.screenshot({ path: info.outputPath('remote-computers.png') });
  await page.evaluate(({ remote, peer }) => {
    const key = Object.keys(localStorage).find(k => k.startsWith('otto.remoteComputers:') && !k.endsWith('.labels'))!;
    localStorage.setItem(key, JSON.stringify([remote, peer]));
    localStorage.setItem(key + '.labels', JSON.stringify({[remote]:'Studio', [peer]:'Studio 2'}));
  }, { remote, peer });
  await page.setViewportSize({ width: 390, height: 844 });
  await page.reload();
  await expect(list).toContainText('Studio 2');
  await page.addStyleTag({ content: 'html { font-size: 125% !important }' });
  const review = page.getByRole('button', { name: 'Review address…' });
  await address.fill(peer);
  await review.scrollIntoViewIfNeeded();
  await expectFullyInViewport(page, review);
  const inputBox = (await address.boundingBox())!;
  const reviewBox = (await review.boundingBox())!;
  expect(reviewBox.y >= inputBox.y + inputBox.height || reviewBox.x >= inputBox.x + inputBox.width).toBeTruthy();
  await review.click();
  await expect(dialog).toContainText(peer);
  await page.keyboard.press('Escape');
  const beforeReview = requests;
  for (const origin of [remote, peer]) {
    await list.getByRole('button').filter({hasText: origin}).click();
    await expect(dialog).toContainText(origin);
    await page.keyboard.press('Escape');
    await expect(dialog).toBeHidden();
  }
  expect(requests).toBe(beforeReview);
  await list.getByRole('button', { name: 'Forget ' + peer }).click();
  await page.getByRole('button', { name: 'Forget', exact: true }).click();
  await expect(list).not.toContainText(peer);
  await expect(list).toContainText(remote);
  await list.getByRole('button', { name: 'Forget ' + remote }).click();
  await page.getByRole('button', { name: 'Forget', exact: true }).click();
  await expect(list).toBeHidden();
  await expect(address).toBeFocused();
});

for (const state of ['offline', 'login']) {
  test('connect without a local sign-in from ' + state, async ({ page }) => {
    await page.setViewportSize({ width: 375, height: 667 });
    await page.addInitScript(() => localStorage.removeItem('otto_token'));
    await page.route('**/api/v1/meta', r => state === 'offline' ? r.abort() : r.fulfill({ json: { needs_onboarding: false, tools: [], version: 'fixture' } }));
    await page.goto('/#/home');
    if (state === 'offline') {
      await expect(page.getByTestId('announcer-assertive')).toContainText('Can’t reach Otto at');
      await expect(page.getByRole('button', { name: 'Restart daemon' })).toHaveCount(0);
    }
    const trigger = page.getByRole('button', { name: 'Connect to another Otto…' });
    await trigger.click();
    const dialog = page.getByRole('dialog', { name: 'Connect to another Otto' });
    await dialog.getByLabel('Otto address').fill('https://studio.example.invalid');
    await expect(dialog).toContainText('Sign in separately at https://studio.example.invalid');
    await expectFullyInViewport(page, dialog);
    await page.keyboard.press('Escape');
    await expect(trigger).toBeFocused();
  });
}

test('desktop recovery keeps Retry available and reports failed supervisor actions', async ({ page }) => {
  // No calls to an installed daemon. Simulate the Rune IPC bridge and an
  // unavailable local daemon, including its independent reconnect loop.
  // Restrict the outage to daemon routes. Vite also serves source modules
  // under /src/lib/api/ that this test needs in order to boot the shell.
  await page.route('**/api/v1/**', r => r.abort());
  await page.routeWebSocket(/.*/, socket => socket.close());
  await page.addInitScript(() => {
    let id = 0;
    Object.assign(window, {
      __OTTO_EVENTS__: { unregisterListener() {} },
      __OTTO_DESKTOP__: {
        metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } },
        transformCallback() { return ++id; },
        unregisterCallback() {},
        convertFileSrc: (p: string) => p,
        async invoke(command: string) {
          if (command === 'daemon_status') return { installed: true, healthy: false, detail: 'install failed during setup' };
          if (command === 'daemon_restart') throw new Error('restart unavailable');
          if (command === 'daemon_install') throw new Error('install unavailable');
          return null;
        },
      },
    });
  });
  await page.goto('/#/home');
  await expect(page.getByText('install failed during setup', { exact: true })).toBeVisible();
  await page.getByRole('button', { name: 'Restart daemon' }).click();
  await expect(page.getByText('Restart failed: restart unavailable', { exact: true }).first()).toBeVisible();
  await page.getByRole('button', { name: 'Reinstall daemon' }).click();
  await expect(page.getByText('Reinstall failed: install unavailable', { exact: true }).first()).toBeVisible();
  await expect(page.getByRole('button', { name: 'Retry now' })).toBeEnabled();
  await expect(page.getByRole('button', { name: 'Connect to another Otto…' })).toBeVisible();
});

async function installPairingFixture(page: Page) {
  await page.addInitScript(() => {
    let id = 0;
    Object.assign(window, {
      __OTTO_EVENTS__: { unregisterListener() {} },
      __OTTO_DESKTOP__: {
        metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } },
        transformCallback() { return ++id; },
        unregisterCallback() {},
        convertFileSrc: (p: string) => p,
        async invoke(command: string, args: unknown) {
          if (command === 'keep_awake_state') return { active: false, until_ms: null };
          if (command === 'windows_registry') return ['main'];
          if (command === 'check_tailscale_dns') return false;
          if (command === 'open_tailscale_otto' || command === 'open_remote_otto' || command === 'forget_remote_profile' || command === 'plugin:opener|open_url') {
            const fixture = window as Window & { fixtureOpen?: (cmd: string, args: unknown) => Promise<boolean> };
            if (!await fixture.fixtureOpen!(command, args)) {
              throw new Error(command === 'forget_remote_profile' ? 'Close this computer first.' : 'Certificate mismatch.');
            }
          }
          return null;
        },
      },
    });
  });
}

test('desktop pairing requires a verified certificate before saving and refuses changed identities', async ({ page }, info) => {
  test.setTimeout(90_000);
  const origin = 'https://studio.example.invalid:7701';
  const fingerprint = 'ab'.repeat(32);
  const commands: unknown[] = [];
  let reject = true;
  await page.exposeFunction('fixtureOpen', (command: string, args: unknown) => {
    commands.push({ command, args });
    return !reject;
  });
  await installPairingFixture(page);
  const workspace = { id: 'pair-spec', name: 'Example workspace', my_role: 'admin', root_path: '/fixture', settings: {} };
  await page.route('**/api/v1/workspaces', route => route.fulfill({ json: [workspace] }));
  const added: unknown[] = [];
  await page.route('**/api/v1/workspaces/pair-spec/mcp-servers', route => {
    if (route.request().method() !== 'POST') return route.fulfill({ json: [] });
    added.push(route.request().postDataJSON());
    return route.fulfill({ json: { id: 'fixture-server' } });
  });
  await page.goto('/#/settings/remote-computers');
  const address = page.getByLabel('Otto address', { exact: true });
  const list = page.getByRole('list', { name: 'Saved computers' });
  const dialog = page.getByRole('dialog', { name: 'Verify this computer' });
  const pair = dialog.getByRole('button', { name: 'Pair and open' });
  await address.fill(origin + '/');
  await address.press('Enter');
  await expect(dialog).toContainText(origin);
  await dialog.getByRole('textbox').fill('1234');
  await pair.click();
  await expect(dialog).toContainText('Paste all 64');
  expect(commands).toHaveLength(0);
  await dialog.getByRole('textbox').fill(fingerprint);
  await pair.click();
  await expect(page.locator('#remote-error')).toContainText('Certificate mismatch');
  await expect(list).toBeHidden();

  reject = false;
  await address.press('Enter');
  await dialog.getByRole('textbox').fill(Array(32).fill('AB').join(':'));
  await pair.click();
  await expect(list).toContainText('Paired');
  await expect(page.getByRole('button', {name: 'Browser…'})).toHaveCount(0);
  await page.screenshot({ path: info.outputPath('paired-remote-light.png'), animations: 'disabled' });
  await page.evaluate(() => localStorage.setItem('otto_scheme', 'dark'));
  await page.reload();
  await expect(list).toContainText('Paired');
  expect(commands).toHaveLength(2);
  await list.getByRole('button', { name: /MCP setup for/ }).click();
  const setup = page.getByRole('dialog', { name: 'Remote MCP setup' });
  await expect(setup.locator('pre')).toContainText(origin);
  await setup.getByRole('combobox').selectOption('codex');
  await expect(setup.locator('pre')).toContainText(fingerprint.toUpperCase());
  await expectFullyInViewport(page, setup);
  await page.screenshot({ path: info.outputPath('mcp-setup.png') });
  await setup.getByRole('combobox').selectOption('workspace');
  await setup.getByLabel('Workspace', { exact: true }).selectOption(workspace.id);
  const tokenBox = setup.getByLabel('Remote MCP token', { exact: true });
  await expectFullyInViewport(page, setup);
  await page.screenshot({ path: info.outputPath('workspace-mcp.png'), animations: 'disabled' });
  await tokenBox.fill(fingerprint);
  await setup.getByRole('button', { name: 'Enable for workspace' }).click();
  await expect(setup.getByRole('alert')).toContainText('fingerprint');
  expect(added).toHaveLength(0);
  const dummy = 'cd'.repeat(32);
  await tokenBox.fill(dummy);
  await setup.getByRole('button', { name: 'Enable for workspace' }).click();
  await expect.poll(() => added.length).toBe(1);
  expect(added).toEqual([{
    name: 'otto_remote_abababababababab', command: '/Applications/Otto.app/Contents/MacOS/ottod',
    args: ['mcp-server', '--remote', origin, '--fingerprint', fingerprint.toUpperCase()],
    env: {}, secret_env: { OTTO_REMOTE_MCP_TOKEN_ABABABABABABABAB: dummy }, enabled: true,
  }]);
  expect(await page.evaluate(() => JSON.stringify(localStorage))).not.toContain(dummy);
  await expect(setup).toBeHidden();
  await page.screenshot({ path: info.outputPath('paired-remote-dark.png'), animations: 'disabled' });
  await list.getByRole('button', { name: /Paired/ }).click();
  await expect.poll(() => commands.length).toBe(3);
  reject = true;
  await list.getByRole('button', { name: /Paired/ }).click();
  await expect(list.locator('#remote-error')).toContainText('Certificate mismatch');
  await expect(list).toContainText('Paired');
  expect(commands).toEqual(Array(4).fill({ command: 'open_remote_otto', args: { origin, fingerprint, profile: null } }));
  await list.getByRole('button', { name: 'Forget ' + origin }).click();
  await page.getByRole('button', { name: 'Forget', exact: true }).click();
  await expect(list).toBeHidden();
  await page.reload();
  await address.fill(origin);
  await address.press('Enter');
  await expect(dialog).toBeVisible();
  expect(commands).toHaveLength(4);
});

test('host pairing copies the active identity while a different port is pending', async ({ page }, info) => {
  const origin = 'https://192.168.20.12:7701';
  const fingerprint = '0123456789abcdef'.repeat(4);
  const second = 'https://10.22.0.5:7701';
  let pem: string | undefined = '-----BEGIN CERTIFICATE-----\n' + 'A'.repeat(64) + '\n-----END CERTIFICATE-----\n';
  await page.route('**/api/v1/security-posture', route => route.fulfill({ json: {
    network_listener: true, network_listener_port: 7701, network_certificate_sha256: fingerprint,
    network_origins: [origin, second], network_certificate_pem: pem, loopback_only: false, network_listener_restart_required: true, active_api_tokens: 0,
  } }));
  await page.route('**/api/v1/settings', route => route.fulfill({ json: { network_listener: { enabled: true, port: 8800 } } }));
  await page.addInitScript(() => {
    Object.defineProperty(navigator, 'clipboard', { value: {
      writeText: async (value: string) => { document.documentElement.dataset.copied = value; },
    } });
  });
  await page.goto('/#/settings/daemon');
  await expect(page.getByLabel('Port', { exact: true })).toHaveValue('8800');
  const copyPin = page.getByRole('button', { name: 'Copy fingerprint' });
  await expect(page.getByText(fingerprint, { exact: true })).toBeVisible();
  await page.getByRole('button', { name: origin }).click();
  await expect(page.locator('html')).toHaveAttribute('data-copied', origin);
  await copyPin.click();
  await expect(page.locator('html')).toHaveAttribute('data-copied', fingerprint);
  const cert = page.getByRole('button', { name: 'Copy certificate' });
  await cert.click();
  await expect(page.locator('html')).toHaveAttribute('data-copied', pem);
  await page.getByText('Use Claude Code directly on the LAN').click();
  await expect(page.getByText('~/otto-lan.pem', { exact: true })).toBeVisible();
  const config = page.getByRole('button', { name: 'Copy MCP configuration' });
  for (const address of [origin, second]) {
    if (address === second) await page.getByLabel('Address developers can reach').selectOption(second);
    await config.click();
    const copied = JSON.parse((await page.locator('html').getAttribute('data-copied'))!);
    expect(copied.mcpServers['otto-remote']).toEqual({
      type: 'http', url: address + '/api/v1/mcp/http', headers: { Authorization: 'Bearer ${OTTO_REMOTE_TOKEN}' },
    });
  }
  const launch = page.getByRole('button', { name: 'Copy zsh command' });
  await launch.click();
  await expect(page.locator('html')).toHaveAttribute('data-copied', /NODE_EXTRA_CA_CERTS="\$HOME\/otto-lan.pem" claude/);
  await page.getByText('View public certificate').click();
  for (const width of [1360, 768, 390, 320]) {
    await page.setViewportSize({ width, height: 860 });
    for (const action of [cert, config, launch]) {
      await action.scrollIntoViewIfNeeded();
      await expectFullyInViewport(page, action, 'Copy host setup');
    }
    await copyPin.scrollIntoViewIfNeeded();
    await expectFullyInViewport(page, copyPin, 'Copy host identity');
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(width);
    if (width === 390 || width === 1360) {
      await page.emulateMedia({ colorScheme: width === 390 ? 'dark' : 'light' });
      await page.screenshot({ path: info.outputPath('host-' + width + '.png'), animations: 'disabled' });
    }
  }
  // An older daemon has a pin but no PEM. Never leave a stale export.
  pem = undefined;
  await page.reload();
  await expect(copyPin).toBeVisible();
  await expect(cert).toHaveCount(0);
  await expect(config).toHaveCount(0);
});

test('desktop sign-in is opt-in, isolated, reusable and removed only after confirmation and native success', async ({ page }, info) => {
  test.setTimeout(90_000);
  const first = 'https://studio.example.invalid:7701';
  const second = 'https://lab.example.invalid:7701';
  const fingerprint = 'cd'.repeat(32);
  const commands: { command: string; args: { origin: string; fingerprint: string; profile: string | null } }[] = [];
  let reject = false;
  await page.exposeFunction('fixtureOpen', (command: string, args: typeof commands[number]['args']) => {
    commands.push({ command, args });
    return !reject;
  });
  await installPairingFixture(page);
  await taskTheme(page);
  const capture = async (tag: string, narrow = false) => {
    const theme = process.env.OTTO_TASK_THEME;
    const size = page.viewportSize()!;
    if (narrow) await page.setViewportSize({ width: 390, height: 844 });
    if (theme) await expect(page.locator('html')).toHaveAttribute('data-scheme', theme);
    await expectNoHorizontalOverflow(page);
    if (narrow) {
      const dialog = page.getByRole('dialog');
      if (await dialog.count()) {
        await expectFullyInViewport(page, dialog);
        expect(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth + 1)).toBe(true);
      } else {
        await options(first).scrollIntoViewIfNeeded();
        await expectFullyInViewport(page, options(first));
        await expectFullyInViewport(page, savedRow(first).locator('.pairing-status'));
      }
    }
    await page.screenshot({ path: info.outputPath(tag + (narrow ? '-phone' : '') + '.png'), animations: 'disabled' });
    if (narrow) await page.setViewportSize(size);
  };
  await page.route('https://**', route => route.abort());
  await page.addInitScript(() => {
    window.addEventListener('otto:computers-changed', () => {
      document.documentElement.dataset.computersChanged = 'true';
    });
  });
  await page.goto('/#/settings/remote-computers');
  const list = page.getByRole('list', { name: 'Saved computers' });
  const savedRow = (origin: string) => list.getByRole('listitem').filter({ hasText: origin });
  const options = (origin: string) => savedRow(origin).getByRole('button', { name: /^(Sign-in options|Remembered profile) for / });
  const confirm = (name: string) => page.getByRole('dialog').getByRole('button', { name, exact: true });
  const address = page.getByLabel('Otto address', { exact: true });
  async function pair(origin: string) {
    await address.fill(origin);
    await address.press('Enter');
    const dialog = page.getByRole('dialog', { name: 'Verify this computer' });
    const remember = dialog.getByRole('checkbox', { name: /Remember sign-in/ });
    await expect(remember).not.toBeChecked();
    await remember.check();
    await dialog.getByRole('textbox').fill(fingerprint);
    if (origin === first && !commands.length) {
      await capture('remember-prompt');
      await capture('remember-prompt', true);
    }
    await confirm('Pair and open').click();
  }
  reject = true;
  await pair(first);
  await expect(page.locator('#remote-error')).toContainText('Certificate mismatch');
  await expect(list).toBeHidden();
  reject = false;
  await pair(first);
  await expect(savedRow(first)).toContainText('Remembered profile');
  await expect(page.locator('html')).toHaveAttribute('data-computers-changed', 'true');
  await pair(second);
  await expect(savedRow(second)).toContainText('Remembered profile');
  const firstProfile = commands[1].args.profile;
  const secondProfile = commands[2].args.profile;
  const validId = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
  expect(firstProfile).toMatch(validId);
  expect(secondProfile).toMatch(validId);
  expect(new Set(commands.map(command => command.args.profile)).size).toBe(3);
  await capture('remember');
  await capture('remember', true);
  if (!process.env.OTTO_TASK_THEME) await page.evaluate(() => localStorage.setItem('otto_scheme', 'dark'));
  await page.reload();
  await expect(savedRow(first)).toContainText('Remembered profile');
  await savedRow(first).getByRole('button', { name: /Paired/ }).click();
  await expect.poll(() => commands.length).toBe(4);
  expect(commands.at(-1)).toEqual({ command: 'open_remote_otto', args: { origin: first, fingerprint, profile: firstProfile } });
  await options(first).click();
  await expect(page.getByRole('dialog')).toContainText('sign out or your session expires');
  await capture('remember-options');
  await capture('remember-options', true);
  await confirm('Open privately').click();
  await expect.poll(() => commands.length).toBe(5);
  expect(commands.at(-1)?.args.profile).toBeNull();
  await expect(savedRow(first)).toContainText('Remembered profile');

  reject = true;
  await address.fill(second);
  await list.getByRole('button', { name: 'Forget ' + first }).click();
  await confirm('Cancel').click();
  expect(commands.length).toBe(5);
  await list.getByRole('button', { name: 'Forget ' + first }).click();
  await confirm('Forget').click();
  const problem = savedRow(first).locator('#remote-error');
  await expect(problem).toContainText('Close this computer first');
  await expect(savedRow(first)).toHaveAccessibleDescription(/Close this computer first/);
  await expect(savedRow(second).locator('#remote-error')).toHaveCount(0);
  await expect(address).toHaveValue(second);
  await expect(address).toHaveAttribute('aria-invalid', 'false');
  await expect(address).toHaveAttribute('aria-describedby', 'remote-help');
  await expect(savedRow(first)).toContainText('Remembered profile');
  expect(commands.at(-1)).toEqual({ command: 'forget_remote_profile', args: { origin: first, fingerprint, profile: firstProfile } });
  await capture('remember-failure');
  const desktop = page.viewportSize()!;
  await page.setViewportSize({ width: 390, height: 844 });
  await options(first).click();
  await confirm('Forget profile…').click();
  await confirm('Forget profile').click();
  await expect.poll(() => commands.length).toBe(7);
  await expect(problem).toContainText('Close this computer first');
  await expectFullyInViewport(page, problem, 'saved computer failure');
  await expectNoHorizontalOverflow(page);
  await page.screenshot({ path: info.outputPath('remember-failure-phone.png'), animations: 'disabled' });
  await page.setViewportSize(desktop);
  reject = false;
  await page.reload();
  await expect(savedRow(first)).toContainText('Remembered profile');
  await options(first).click();
  await confirm('Forget profile…').click();
  await confirm('Forget profile').click();
  await expect(savedRow(first)).toContainText('Sign-in…');
  expect(commands.at(-1)).toEqual(commands.at(-2));
  await savedRow(first).getByRole('button', { name: /Paired/ }).click();
  await expect.poll(() => commands.length).toBe(9);
  expect(commands.at(-1)?.args.profile).toBeNull();
  await options(first).click();
  await confirm('Remember and open').click();
  await expect(savedRow(first)).toContainText('Remembered profile');
  const next = commands.at(-1)?.args.profile;
  expect(next).toMatch(validId);
  expect(next).not.toBe(firstProfile);
  await list.getByRole('button', { name: 'Forget ' + first }).click();
  await confirm('Forget').click();
  await expect(savedRow(first)).toHaveCount(0);
  expect(commands.at(-1)).toEqual({ command: 'forget_remote_profile', args: { origin: first, fingerprint, profile: next } });
  await expect(savedRow(second)).toContainText('Remembered profile');
  await page.setViewportSize({ width: 790, height: 760 });
  await expectFullyInViewport(page, options(second));
  const chip = savedRow(second).locator('.chip');
  await expectFullyInViewport(page, chip);
  await expectFullyInViewport(page, list.getByRole('button', { name: 'Forget ' + second }));
  expect(await chip.evaluate(el => el.scrollHeight <= el.clientHeight + 1)).toBe(true);
  await capture('remember-tablet');
});

test('remembered profiles reopen only for the matching local account in a fresh window', async ({ context }, info) => {
  const origin = 'https://studio.example.invalid:7701';
  const fingerprint = 'cd'.repeat(32);
  const opened: { origin: string; fingerprint: string; profile: string | null }[] = [];
  const outbound: string[] = [];
  await context.route('https://**', route => {
    outbound.push(new URL(route.request().url()).origin);
    return route.abort();
  });
  async function openSettings(owner: string) {
    const view = await context.newPage();
    const user = { id: owner, username: owner, display_name: 'Example', is_root: true };
    await view.route('**/api/v1/auth/me', route => route.fulfill({ json: { user, real_user: user } }));
    await view.exposeFunction('fixtureOpen', (command: string, args: typeof opened[number]) => {
      expect(command).toBe('open_remote_otto');
      opened.push(args);
      return true;
    });
    await installPairingFixture(view);
    await view.goto('/#/settings/remote-computers');
    await expect(view.getByLabel('Otto address', { exact: true })).toBeVisible();
    return view;
  }
  async function pair(owner: string) {
    const view = await openSettings(owner);
    await expect(view.getByRole('list', { name: 'Saved computers' })).toBeHidden();
    const input = view.getByLabel('Otto address', { exact: true });
    await input.fill(origin);
    await input.press('Enter');
    const dialog = view.getByRole('dialog', { name: 'Verify this computer' });
    await dialog.getByRole('checkbox', { name: /Remember sign-in/ }).check();
    await dialog.getByRole('textbox').fill(fingerprint);
    await dialog.getByRole('button', { name: 'Pair and open' }).click();
    await expect(view.getByRole('button', { name: 'Remembered profile for ' + origin })).toBeVisible();
    await view.close();
  }
  await pair('fixture-one');
  await pair('fixture-two');
  expect(opened).toHaveLength(2);
  expect(opened[0].profile).toBeTruthy();
  expect(opened[1].profile).toBeTruthy();
  expect(opened[0].profile).not.toBe(opened[1].profile);
  const reopened = await openSettings('fixture-one');
  await expect(reopened.getByRole('button', { name: 'Remembered profile for ' + origin })).toBeVisible();
  await reopened.getByRole('list', { name: 'Saved computers' }).getByRole('button', { name: /Paired/ }).click();
  await expect.poll(() => opened.length).toBe(3);
  expect(opened[2]).toEqual(opened[0]);
  await reopened.screenshot({ path: info.outputPath('remember-reopened.png'), animations: 'disabled' });
  await reopened.close();
  expect(outbound).toEqual([]);
});

test('a remembered profile still requires sign-in when the remote account expires', async ({ page }, info) => {
  // Simulate the destination UI separately from the native profile picker.
  // The destination decides whether a previous sign-in remains valid.
  const user = { id: 'fixture', username: 'example', display_name: 'Example', is_root: true };
  let expired = false;
  let signIns = 0;
  await page.route('https://**', route => route.abort());
  await page.route('**/api/v1/auth/login', route => { signIns++; return route.abort(); });
  await page.route('**/api/v1/auth/me', route => expired
    ? route.fulfill({ status: 401, json: { code: 'unauthorized', message: 'Expired' } })
    : route.fulfill({ json: { user, real_user: user } }));
  await page.goto('/?ottoPane=sessions#/agents');
  const active = page.getByRole('button', { name: 'Sign out', exact: true });
  await expect(active).toBeVisible();
  await page.reload();
  await expect(active).toBeVisible();
  expired = true;
  await page.reload();
  await expect(page.getByRole('button', { name: 'Sign In', exact: true })).toBeVisible();
  await expect(active).toHaveCount(0);
  await expect(page.getByTestId('remote-workspace')).toHaveCount(0);
  expect(signIns).toBe(0);
  await page.screenshot({ path: info.outputPath('remember-expired.png'), animations: 'disabled' });
});

test('blocked storage and stale dialogs cannot attach a remembered sign-in', async ({ page }) => {
  const origin = 'https://lab.example.invalid:7701';
  const fingerprint = 'ef'.repeat(32);
  const commands: { profile: string | null }[] = [];
  await page.exposeFunction('fixtureOpen', (_command: string, args: { profile: string | null }) => {
    commands.push(args);
    return true;
  });
  await installPairingFixture(page);
  await page.route('https://**', route => route.abort());
  await page.goto('/#/settings/remote-computers');
  const address = page.getByLabel('Otto address', { exact: true });
  await address.fill(origin);
  await address.press('Enter');
  const dialog = page.getByRole('dialog', { name: 'Verify this computer' });
  await dialog.getByRole('textbox').fill(fingerprint);
  await dialog.getByRole('button', { name: 'Pair and open' }).click();
  const options = page.getByRole('button', { name: 'Sign-in options for ' + origin });
  await expect(options).toBeVisible();
  expect(commands).toEqual([{ origin, fingerprint, profile: null }]);
  await page.evaluate(() => {
    const set = Storage.prototype.setItem;
    Storage.prototype.setItem = function(key, value) {
      if (key.startsWith('otto.storageCheck.')) throw new Error('Storage blocked');
      set.call(this, key, value);
    };
  });
  await options.click();
  await page.getByRole('button', { name: 'Remember and open' }).click();
  await expect(page.getByRole('listitem').locator('#remote-error')).toContainText('Allow storage');
  expect(commands).toHaveLength(1);
  await options.click();
  await page.getByRole('button', { name: 'Open privately' }).click();
  await expect.poll(() => commands.length).toBe(2);
  expect(commands[1].profile).toBeNull();
  await expect(page.locator('#remote-error')).toHaveCount(0);
  await options.click();
  // Simulate a concurrent window writing to storage before its event arrives.
  await page.evaluate(origin => {
    const owner = Object.keys(localStorage).find(k => k.startsWith('otto.remoteComputers:') && !k.endsWith('.labels'))!;
    localStorage.setItem(owner, JSON.stringify([{ origin, fingerprint: 'ab'.repeat(32) }]));
  }, origin);
  await page.getByRole('button', { name: 'Remember and open' }).click();
  await expect(page.getByRole('listitem').locator('#remote-error')).toContainText('changed in another window');
  expect(commands).toHaveLength(2);
});

// No native profile or remote endpoint. The addresses deliberately share a
// prefix, and after renaming both rows display the same name.
async function savedComputerFixture(page: Page, hold?: Promise<void>, failFirst = false) {
  await taskTheme(page);
  await installPairingFixture(page);
  const first = { origin: 'https://studio.example.invalid', fingerprint: 'aa'.repeat(32), profile: '00000000-0000-4000-8000-000000000001' };
  const second = { origin: first.origin + ':7701', fingerprint: 'bb'.repeat(32), profile: '00000000-0000-4000-8000-000000000002' };
  const user = { id: 'fixture-owner', username: 'fixture-owner', display_name: 'Example', is_root: true };
  const calls: unknown[] = [];
  await page.route('https://**', r => r.abort());
  await page.routeWebSocket(/\/ws\/events/, () => {});
  await page.route('**/api/v1/auth/me', r => r.fulfill({ json: { user, real_user: user } }));
  await page.exposeFunction('fixtureOpen', async (command: string, args: unknown) => {
    calls.push({ command, args });
    await hold;
    return !failFirst || calls.length > 1;
  });
  await page.goto('/#/settings/remote-computers');
  const address = page.getByLabel('Otto address', { exact: true });
  await expect(address).toBeVisible();
  const key = await page.evaluate(({ first, second, owner }) => {
    const daemon = new URL(localStorage.getItem('otto_base') || location.href, location.href).origin;
    const key = 'otto.remoteComputers:' + daemon + ':' + owner;
    localStorage.setItem(key, JSON.stringify([first, second]));
    localStorage.setItem(key + '.labels', JSON.stringify({ [first.origin]: 'Studio', [second.origin]: 'Lab' }));
    window.dispatchEvent(new StorageEvent('storage', { key }));
    return key;
  }, { first, second, owner: user.id });
  const list = page.getByRole('list', { name: 'Saved computers' });
  const row = (origin: string) => list.getByRole('listitem').filter({
    has: page.getByRole('button', { name: 'Forget ' + origin, exact: true }),
  });
  const rename = row(second.origin).getByRole('button', { name: 'Rename ' + second.origin, exact: true });
  const dialog = page.getByRole('dialog');
  const action = (name: string) => dialog.getByRole('button', { name, exact: true });
  const forgetProfile = async () => {
    await row(second.origin).getByRole('button', { name: 'Remembered profile for ' + second.origin }).press('Enter');
    await action('Forget profile…').press('Enter');
    await expect(action('Forget profile')).toBeVisible();
    await expect(dialog).toContainText(second.origin);
  };
  await expect(row(first.origin)).toContainText('Studio');
  await expect(row(second.origin)).toContainText('Lab');
  return { first, second, calls, address, key, row, rename, dialog, action, forgetProfile };
}

for (const width of [390, 1280]) test('saved computer rename keeps profile removal tied to the exact address · ' + width, async ({ page }, info) => {
  await page.setViewportSize({ width, height: 844 });
  const { first, second, calls, key, row, rename, dialog, action, forgetProfile } = await savedComputerFixture(page);
  const title = page.getByRole('heading', { level: 1, name: /Remote computers/ });
  const titleTop = () => title.evaluate(el => Math.round(el.getBoundingClientRect().top));
  const initialTop = await titleTop();
  await rename.press('Enter');
  await dialog.getByRole('textbox').fill('Studio');
  await action('Save').press('Enter');
  await expect(rename).toBeFocused();
  await expect(row(second.origin)).toContainText('Studio');
  await expect(row(second.origin)).toContainText(second.origin);
  await row(second.origin).getByRole('button', { name: 'Forget ' + second.origin }).press('Enter');
  await expect(dialog).toContainText('Studio');
  await expect(dialog).toContainText(second.origin);
  await action('Cancel').press('Enter');
  await expect(dialog).toBeHidden();
  await forgetProfile();
  await expect(dialog).toContainText('Studio');
  await expectFullyInViewport(page, dialog);
  await expectNoHorizontalOverflow(page);
  await page.screenshot({ path: info.outputPath('aliased-profile-confirm.png'), animations: 'disabled' });
  expect(calls).toEqual([]);
  await action('Forget profile').press('Enter');
  const options = row(second.origin).getByRole('button', { name: 'Sign-in options for ' + second.origin });
  await expect(options).toBeFocused();
  const status = row(second.origin).getByRole('status');
  await expect(status).toContainText('Profile forgotten');
  await expect(status).toContainText('Studio');
  await expect(status).toContainText(second.origin);
  await expectFullyInViewport(page, status);
  await expectFullyInViewport(page, options);
  expect(await titleTop(), 'Only the body should scroll when revealing the result').toBe(initialTop);
  // A bottom toast can hide the focused control while it still passes toBeFocused.
  for (const target of [options, status]) {
    await expect.poll(() => target.evaluate(el => {
      const { x, y, width, height } = el.getBoundingClientRect();
      return el.contains(document.elementFromPoint(x + width / 2, y + height / 2));
    })).toBe(true);
  }
  await expectNoHorizontalOverflow(page);
  await page.screenshot({ path: info.outputPath('aliased-profile-forgotten.png'), animations: 'disabled' });
  await expect(row(first.origin)).toContainText('Remembered profile');
  await expect(row(second.origin)).toContainText('Studio');
  expect(calls).toEqual([{ command: 'forget_remote_profile', args: second }]);
  expect(await page.evaluate(key => JSON.parse(localStorage.getItem(key)!), key))
    .toEqual([first, { origin: second.origin, fingerprint: second.fingerprint }]);
});

for (const width of [390, 1280]) test('saved computer delayed profile removal respects a focus change · ' + width, async ({ page }) => {
  await page.setViewportSize({ width, height: width === 390 ? 550 : 844 });
  let release!: () => void;
  const hold = new Promise<void>(resolve => { release = resolve; });
  const { address, forgetProfile, action, calls, row, first, second, rename } = await savedComputerFixture(page, hold);
  try {
    await forgetProfile();
    await action('Forget profile').press('Enter');
    await expect.poll(() => calls.length).toBe(1);
    await expect(page.locator('form')).toContainText('Removing ' + second.origin + '…');
    await expect(rename).toBeDisabled();
    await expect(row(first.origin).getByRole('button', { name: 'Rename ' + first.origin, exact: true })).toBeDisabled();
    await address.fill('https://draft.example.invalid');
    await expectFullyInViewport(page, address);
  } finally { release(); }
  await expect(row(second.origin)).toContainText('Sign-in…');
  await expect(rename).toBeEnabled();
  const status = row(second.origin).getByRole('status');
  for (const text of ['Profile forgotten', 'Lab', second.origin]) await expect(status).toContainText(text);
  await expect(address).toBeFocused();
  await expect(address).toHaveValue('https://draft.example.invalid');
  await expectFullyInViewport(page, address);
  expect(calls).toEqual([{ command: 'forget_remote_profile', args: second }]);
});

for (const width of [390, 1280]) for (const outcome of ['retry', 'removed on failure', 'removed on success']) {
  test('saved computer pending removal · ' + outcome + ' · ' + width, async ({ page }, info) => {
    await page.setViewportSize({ width, height: 844 });
    let release!: () => void;
    const hold = new Promise<void>(resolve => { release = resolve; });
    const removed = outcome !== 'retry';
    const failed = outcome !== 'removed on success';
    const { first, second, address, forgetProfile, action, calls, row, rename, key } = await savedComputerFixture(page, hold, failed);
    const command = { command: 'forget_remote_profile', args: second };
    const entries = () => page.evaluate(key => JSON.parse(localStorage.getItem(key)!), key);
    await address.fill('https://draft.example.invalid');
    try {
      await forgetProfile();
      await action('Forget profile').press('Enter');
      await expect.poll(() => calls.length).toBe(1);
      if (removed) {
        await page.evaluate(({ first, key }) => {
          localStorage.setItem(key, JSON.stringify([first]));
          localStorage.setItem(key + '.labels', JSON.stringify({ [first.origin]: 'Studio' }));
          window.dispatchEvent(new StorageEvent('storage', { key }));
        }, { first, key });
        await expect(row(second.origin)).toHaveCount(0);
      }
    } finally { release(); }

    const problem = (removed ? page.locator('form') : row(second.origin)).locator('#remote-error');
    const reason = failed ? 'Close this computer first.' : 'This computer changed in another window.';
    await expect(problem).toContainText(reason);
    await expect(problem).toContainText(second.origin);
    await expect(page.getByTestId('announcer-assertive')).toContainText(reason);
    await expectFullyInViewport(page, problem);
    await expectNoHorizontalOverflow(page);
    await expect(address).toHaveValue('https://draft.example.invalid');
    await expect(address).toHaveAttribute('aria-invalid', 'false');
    await expect(address).toHaveAttribute('aria-describedby', 'remote-help');
    await expect(row(first.origin).getByRole('button', { name: 'Rename ' + first.origin, exact: true })).toBeEnabled();
    await expect(row(first.origin)).toContainText('Studio');
    await expect(row(first.origin).locator('#remote-error')).toHaveCount(0);
    await expect(page.getByRole('status').filter({ hasText: 'Profile forgotten' })).toHaveCount(0);
    expect(calls).toEqual([command]);
    expect(await entries()).toEqual(removed ? [first] : [first, second]);
    await page.screenshot({ path: info.outputPath('profile-removal-error.png'), animations: 'disabled' });
    if (removed) {
      await expect(address).toBeFocused();
      return;
    }
    await expect(rename).toBeEnabled();
    await expect(row(second.origin)).toHaveAccessibleDescription(/Close this computer first/);
    await forgetProfile();
    await expect(problem).toHaveCount(0);
    expect(calls).toEqual([command]);
    await action('Forget profile').press('Enter');
    await expect(row(second.origin).getByRole('status')).toContainText('Profile forgotten');
    await expect(row(second.origin).getByRole('button', { name: 'Sign-in options for ' + second.origin })).toBeFocused();
    expect(calls).toEqual([command, command]);
    expect(await entries()).toEqual([first, { origin: second.origin, fingerprint: second.fingerprint }]);
  });
}

for (const notified of [false, true]) {
  test('saved computer stale rename does not restore a removed label · ' + (notified ? 'event received' : 'event pending'), async ({ page }, info) => {
    const { first, second, calls, key, row, rename, dialog, action } = await savedComputerFixture(page);
    await rename.press('Enter');
    await dialog.getByRole('textbox').fill('New label');
    await page.evaluate(({ first, key, notified }) => {
      localStorage.setItem(key, JSON.stringify([first]));
      localStorage.setItem(key + '.labels', JSON.stringify({ [first.origin]: 'Changed elsewhere' }));
      if (notified) window.dispatchEvent(new StorageEvent('storage', { key }));
    }, { first, key, notified });
    await action('Save').press('Enter');
    await expect(dialog).toBeHidden();
    expect(await page.evaluate(key => JSON.parse(localStorage.getItem(key + '.labels')!), key))
      .toEqual({ [first.origin]: 'Changed elsewhere' });
    await expect(row(second.origin)).toHaveCount(0);
    await expect(row(first.origin)).toContainText('Changed elsewhere');
    const message = page.locator('.settings-section').getByText('This computer changed in another window. Check the saved entry and try again.', { exact: true });
    await expectFullyInViewport(page, message);
    await page.screenshot({ path: info.outputPath('stale-rename.png'), animations: 'disabled' });
    expect(calls).toEqual([]);
  });
}

test('Tailscale Serve opens privately without a LAN pin or a browser fallback', async ({ page }) => {
  const origin = 'https://studio.tail42.ts.net';
  const commands: unknown[] = [];
  await page.exposeFunction('fixtureOpen', (command: string, args: unknown) => {
    commands.push({ command, args });
    return commands.length > 1;
  });
  await installPairingFixture(page);
  await page.goto('/#/settings/remote-computers');
  const address = page.getByLabel('Otto address', { exact: true });
  await address.fill(origin);
  for (const attempt of [1, 2]) {
    await page.getByRole('button', { name: 'Open in Otto…' }).click();
    await expect(page.getByRole('dialog')).toContainText(origin);
    await page.getByRole('button', { name: 'Open privately' }).click();
    await expect.poll(() => commands.length).toBe(attempt);
    if (attempt === 1) await expect(page.locator('#remote-error').filter({ hasText: /Certificate mismatch/ })).toBeVisible();
  }
  expect(commands).toEqual(Array(2).fill({ command: 'open_tailscale_otto', args: { origin } }));
  await address.fill(origin + ':7701');
  await expect(page.getByRole('button', { name: 'Pair and open…' })).toBeVisible();
});

test('Tailscale setup explains system DNS and offers hosting without changing preferences', async ({ page }) => {
  await installPairingFixture(page);
  await page.route('**/api/v1/phone/status', r => r.fulfill({ json: {
    installed: true, logged_in: true, self_name: 'local.tail42.ts.net', magic_dns: true, devices: [],
  } }));
  await page.goto('/#/settings/remote-computers');
  await page.getByText('Find a Mac on Tailscale').click();
  const setup = page.getByRole('region', { name: 'Tailscale setup' });
  await expect(setup).toContainText('Couldn’t resolve https://local.tail42.ts.net');
  await expect(setup.getByRole('button', { name: 'Copy command' })).toBeVisible();
  await expect(setup.getByRole('link', { name: 'Configure serving on this Mac' })).toHaveAttribute('href', '#/settings/phone-access');
  await setup.getByRole('button', { name: 'Check again' }).click();
  await expect(setup).toContainText('tailscale set --accept-dns');
});

test('Tailscale IP pairing needs no DNS and keeps the host fingerprint and port', async ({ page }) => {
  const fingerprint = 'ab'.repeat(32);
  const origin = 'https://100.64.0.7:7701';
  const commands: unknown[] = [];
  await page.exposeFunction('fixtureOpen', (command: string, args: unknown) => {
    commands.push({ command, args });
    return true;
  });
  await installPairingFixture(page);
  await page.route('**/api/v1/security-posture', r => r.fulfill({ json: {
    network_listener: true, network_listener_port: 7811, network_certificate_sha256: fingerprint,
  } }));
  await page.route('**/api/v1/phone/status', r => r.fulfill({ json: {
    installed: true, logged_in: true, self_name: null, self_ips: ['100.64.0.6'], magic_dns: false,
    devices: [{ name: 'Studio', ips: ['100.64.0.7'], online: true, os: 'macOS' }],
  } }));
  await page.goto('/#/settings/remote-computers');
  await page.getByText('Find a Mac on Tailscale').click();
  const setup = page.getByRole('region', { name: 'Tailscale setup' });
  await expect(setup).toContainText('https://100.64.0.6:7811');
  await expect(setup).toContainText(fingerprint);
  await page.getByLabel('Online Macs').selectOption(origin);
  if (process.env.OTTO_E2E_SHOTS) {
    for (const colorScheme of ['light', 'dark'] as const) {
      await page.emulateMedia({ colorScheme });
      await page.screenshot({ animations: 'disabled', path: process.env.OTTO_E2E_SHOTS + '/tailscale-' + colorScheme + '.png' });
    }
  }
  await page.getByLabel('Otto address', { exact: true }).press('Enter');
  const dialog = page.getByRole('dialog', { name: 'Verify this computer' });
  await dialog.getByRole('textbox').fill(fingerprint);
  await dialog.getByRole('button', { name: 'Pair and open' }).click();
  await expect.poll(() => commands).toEqual([{ command: 'open_remote_otto', args: { origin, fingerprint, profile: null } }]);
});

test('Tailscale Serve remembers sign-in across reload, opens privately and forgets the profile', async ({ page }, info) => {
  const origin = 'https://studio.tail42.ts.net';
  await taskTheme(page);
  const calls: { command: string; args: { origin: string; profile?: string } }[] = [];
  await page.exposeFunction('fixtureOpen', (command: string, args: typeof calls[number]['args']) => {
    calls.push({ command, args });
    return calls.length > 1;
  });
  await installPairingFixture(page);
  await page.goto('/#/settings/remote-computers');
  const address = page.getByLabel('Otto address', { exact: true });
  const dialog = page.getByRole('dialog');
  const row = page.getByRole('listitem').filter({ hasText: origin });
  const options = row.getByRole('button', { name: 'Remembered profile for ' + origin });
  await address.fill(origin);
  for (const attempt of [1, 2]) {
    await address.press('Enter');
    await expect(dialog).toContainText(origin);
    await expectFullyInViewport(page, dialog);
    if (attempt === 1) await dialog.screenshot({ path: info.outputPath('serve-options.png'), animations: 'disabled' });
    await dialog.getByRole('button', { name: 'Remember sign-in and open' }).click();
    if (attempt === 1) {
      await expect(page.locator('#remote-error')).toContainText('Certificate mismatch');
      await expect(row).toHaveCount(0);
    }
  }
  await expect(options).toBeVisible();
  const profile = calls[1].args.profile;
  expect(profile).toMatch(/^[0-9a-f-]{36}$/);
  expect(profile).not.toBe(calls[0].args.profile);
  const open = { command: 'open_tailscale_otto', args: { origin, profile } };
  expect(calls[1]).toEqual(open);
  await page.reload();
  await row.getByRole('button', { name: origin, exact: true }).click();
  await expect.poll(() => calls.at(2)).toEqual(open);
  await options.click();
  await dialog.getByRole('button', { name: 'Open privately' }).click();
  await expect.poll(() => calls.at(3)).toEqual({ command: 'open_tailscale_otto', args: { origin } });
  await expect(options).toBeEnabled();
  await expectNoHorizontalOverflow(page);
  await row.screenshot({ path: info.outputPath('serve-remembered.png'), animations: 'disabled' });
  await options.click();
  await dialog.getByRole('button', { name: 'Forget profile…' }).click();
  await dialog.getByRole('button', { name: 'Forget profile', exact: true }).click();
  await expect(row.getByRole('status')).toContainText('Profile forgotten');
  expect(calls[4]).toEqual({ command: 'forget_remote_profile', args: { origin, fingerprint: null, profile } });
  await page.reload();
  await expect(page.getByRole('button', { name: 'Remembered profile for ' + origin })).toHaveCount(0);
  await row.getByRole('button', { name: 'Open in Otto…' }).click();
  await expect(dialog.getByRole('button', { name: 'Open privately' })).toBeVisible();
});
