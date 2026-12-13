import { expect, test } from '@playwright/test';
import { expectFullyInViewport } from './helpers';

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
      expect(req.headers().referer).toBeUndefined();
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
  // No calls to an installed daemon. Simulate the Tauri IPC bridge and an
  // unavailable local daemon, including its independent reconnect loop.
  // Restrict the outage to daemon routes. Vite also serves source modules
  // under /src/lib/api/ that this test needs in order to boot the shell.
  await page.route('**/api/v1/**', r => r.abort());
  await page.routeWebSocket(/.*/, socket => socket.close());
  await page.addInitScript(() => {
    let id = 0;
    Object.assign(window, {
      __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} },
      __TAURI_INTERNALS__: {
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
  await page.addInitScript(() => {
    let id = 0;
    Object.assign(window, {
      __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} },
      __TAURI_INTERNALS__: {
        metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } },
        transformCallback() { return ++id; },
        unregisterCallback() {},
        convertFileSrc: (p: string) => p,
        async invoke(command: string, args: unknown) {
          if (command === 'keep_awake_state') return { active: false, until_ms: null };
          if (command === 'windows_registry') return ['main'];
          if (command === 'open_remote_otto' || command === 'plugin:opener|open_url') {
            const fixture = window as Window & { fixtureOpen?: (cmd: string, args: unknown) => Promise<boolean> };
            if (!await fixture.fixtureOpen!(command, args)) throw new Error('Certificate mismatch.');
          }
          return null;
        },
      },
    });
  });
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
  await expect(page.locator('#remote-error')).toContainText('Certificate mismatch');
  await expect(list).toContainText('Paired');
  expect(commands).toEqual(Array(4).fill({ command: 'open_remote_otto', args: { origin, fingerprint } }));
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
