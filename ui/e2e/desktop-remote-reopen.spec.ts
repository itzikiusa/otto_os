import { expect, test, type BrowserContext, type Page } from '@playwright/test';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';
import { apiCtx, seedWorkspace } from './seed';

test.use({ serviceWorkers: 'block' });

// Two synthetic Macs on documentation-only ranges (RFC 5737). Each keeps its
// certificate pin when the network hands it a new address between launches.
// No native profile, remote endpoint, credential or sign-in is involved: the
// desktop bridge is a recorder, and every non-local request is refused.
const studio = { name: 'Studio Mac', fingerprint: '5a'.repeat(32), before: 'https://192.0.2.10:7701', after: 'https://192.0.2.44:7701' };
const lab = { name: 'Lab Mac', fingerprint: '6b'.repeat(32), before: 'https://198.51.100.20:7701', after: 'https://198.51.100.77:7701' };
type Native = { command: string; args: { origin?: string; fingerprint?: string; profile?: string | null; mode?: string; instance?: string; bounds?: unknown } };
const uuid = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;
const local = (url: URL) => url.hostname === 'localhost' || url.hostname === '127.0.0.1';

let workspace: string;
test.beforeAll(async () => {
  // Fixture setup on the throwaway daemon, outside the browser context, so
  // the empty Sessions inbox can offer the computer picker.
  const { ctx, base } = await apiCtx();
  try { workspace = await seedWorkspace(ctx, base, 'Reopen'); } finally { await ctx.dispose(); }
});

// Context-wide, so every relaunch (a fresh page or a reload) shares the same
// browser storage, the same recorders and the same refusal of remote hosts.
async function desktop(context: BrowserContext) {
  const native: Native[] = [], outbound: string[] = [], writes: string[] = [];
  await context.route(url => !local(url), route => {
    outbound.push(route.request().url());
    return route.abort();
  });
  await context.routeWebSocket(url => !local(url), ws => {
    outbound.push(ws.url());
    return ws.close();
  });
  context.on('request', req => {
    if (!['GET', 'HEAD', 'OPTIONS'].includes(req.method())) writes.push(req.method() + ' ' + new URL(req.url()).pathname);
  });
  // Hide workers that other specs seed on the same daemon.
  await context.route(/\/api\/v1\/(?:workspaces\/[^/]+\/)?(?:runtime-)?sessions(?:\?|$)/, route =>
    route.request().method() === 'GET' ? route.fulfill({ json: [] }) : route.continue());
  await context.exposeFunction('fixtureNative', (command: string, args: Native['args']) => {
    native.push({ command, args });
    return true;
  });
  await context.addInitScript(workspace => {
    localStorage.setItem('otto_workspace', workspace);
    localStorage.setItem('otto_firstrun_dismissed', '1');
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
          if (/^(?:open_remote_otto|forget_remote_profile|(?:open|update|close)_remote_pane)$/.test(command)) {
            const fixture = window as Window & { fixtureNative?: (cmd: string, args: unknown) => Promise<boolean> };
            await fixture.fixtureNative!(command, args);
          }
          return null;
        },
      },
    });
  }, workspace);
  // Pane geometry updates are not edits. Keep the log to decisions.
  const decisions = () => native.filter(c => c.command !== 'update_remote_pane');
  return { native, decisions, outbound, writes };
}

function settings(page: Page) {
  const list = page.getByRole('list', { name: 'Saved computers' });
  const address = page.getByLabel('Otto address', { exact: true });
  const row = (origin: string) => list.getByRole('listitem').filter({
    has: page.getByRole('button', { name: 'Forget ' + origin, exact: true }),
  });
  // One owner, one list. A second key would be a duplicate profile store.
  const stored = () => page.evaluate(() => {
    const keys = Object.keys(localStorage).filter(k => k.startsWith('otto.remoteComputers:')).sort();
    return { keys, entries: JSON.parse(localStorage.getItem(keys[0]) ?? 'null'), labels: JSON.parse(localStorage.getItem(keys[1]) ?? 'null') };
  });
  async function expectSaved(computers: { name: string; origin: string }[], gone: string[]) {
    await expect(list.locator('.open strong')).toHaveText(computers.map(c => c.name));
    await expect(list.locator('.open bdi')).toHaveText(computers.map(c => c.origin));
    for (const { origin } of computers) await expect(row(origin)).toContainText('Remembered profile');
    for (const origin of gone) await expect(list).not.toContainText(origin);
  }
  async function pair(computer: typeof studio, origin: string) {
    await address.fill(origin);
    await address.press('Enter');
    const verify = page.getByRole('dialog', { name: 'Verify this computer' });
    await verify.getByRole('checkbox', { name: /Remember sign-in/ }).check();
    await verify.getByRole('textbox').fill(computer.fingerprint);
    await verify.getByRole('button', { name: 'Pair and open' }).click();
    await expect(row(origin)).toContainText('Remembered profile');
    await row(origin).getByRole('button', { name: 'Rename ' + origin, exact: true }).click();
    const name = page.getByRole('dialog', { name: 'Name this computer on this device' });
    await name.getByRole('textbox').fill(computer.name);
    await name.getByRole('button', { name: 'Save', exact: true }).click();
    await expect(name).toBeHidden();
    await expect(row(origin)).toContainText(computer.name);
  }
  async function forget(origin: string) {
    await row(origin).getByRole('button', { name: 'Forget ' + origin, exact: true }).click();
    const confirm = page.getByRole('dialog', { name: 'Forget computer?' });
    await expect(confirm).toContainText(origin);
    await confirm.getByRole('button', { name: 'Forget', exact: true }).click();
    await expect(row(origin)).toHaveCount(0);
  }
  return { list, address, row, stored, expectSaved, pair, forget };
}

async function launch(context: BrowserContext, hash: string) {
  const page = await context.newPage();
  await page.goto('/#/' + hash);
  return page;
}

test('two remembered computers survive relaunches while their addresses change', async ({ context }, info) => {
  test.setTimeout(120_000);
  const { native, decisions, outbound, writes } = await desktop(context);
  const before = [{ name: lab.name, origin: lab.before }, { name: studio.name, origin: studio.before }];
  const after = [{ name: lab.name, origin: lab.after }, { name: studio.name, origin: studio.after }];

  // Launch 1: pair both Macs at their first addresses and remember sign-in.
  let page = await launch(context, 'settings/remote-computers');
  let view = settings(page);
  await expect(view.address).toBeVisible({ timeout: 20_000 });
  await expect(view.list).toBeHidden();
  await view.pair(studio, studio.before);
  await view.pair(lab, lab.before);
  // A newly paired computer is listed first.
  await view.expectSaved(before, []);
  const first = await view.stored();
  const [p1, p2] = native.map(c => c.args.profile);
  expect(p1).toMatch(uuid);
  expect(p2).toMatch(uuid);
  expect(p1).not.toBe(p2);
  expect(first.entries).toEqual([
    { origin: lab.before, fingerprint: lab.fingerprint, profile: p2 },
    { origin: studio.before, fingerprint: studio.fingerprint, profile: p1 },
  ]);
  await page.close();

  // Launch 2: a fresh window restores the same order, names and profiles
  // without contacting either Mac. Then both addresses change.
  page = await launch(context, 'settings/remote-computers');
  view = settings(page);
  await view.expectSaved(before, []);
  expect(await view.stored()).toEqual(first);
  expect(native).toHaveLength(2);
  for (const [computer, profile] of [[studio, p1], [lab, p2]] as const) {
    await view.forget(computer.before);
    expect(native.at(-1)).toEqual({ command: 'forget_remote_profile', args: { origin: computer.before, fingerprint: computer.fingerprint, profile } });
    await view.pair(computer, computer.after);
  }
  await view.expectSaved(after, [studio.before, lab.before]);
  const second = await view.stored();
  const p3 = native[3].args.profile, p4 = native[5].args.profile;
  expect(new Set([p1, p2, p3, p4]).size).toBe(4);
  expect(second.keys).toEqual(first.keys);
  expect(second.entries).toEqual([
    { origin: lab.after, fingerprint: lab.fingerprint, profile: p4 },
    { origin: studio.after, fingerprint: studio.fingerprint, profile: p3 },
  ]);
  // Forgetting prunes the old aliases, so no stale name follows an old address.
  expect(second.labels).toEqual({ [lab.after]: lab.name, [studio.after]: studio.name });
  await page.close();

  // Launch 3: the changed addresses are restored, in the same order, and are
  // the ones the desktop opens. Opening a saved computer never rewrites it.
  page = await launch(context, 'settings/remote-computers');
  view = settings(page);
  await view.expectSaved(after, [studio.before, lab.before]);
  expect(await view.stored()).toEqual(second);
  expect(native).toHaveLength(6);
  for (const [computer, profile] of [[lab, p4], [studio, p3]] as const) {
    const count = native.length;
    await view.row(computer.after).getByRole('button', { name: /Paired/ }).click();
    await expect.poll(() => native.length).toBe(count + 1);
    expect(native.at(-1)).toEqual({ command: 'open_remote_otto', args: { origin: computer.after, fingerprint: computer.fingerprint, profile } });
  }
  expect(await view.stored()).toEqual(second);
  await expectNoHorizontalOverflow(page);
  await page.screenshot({ path: info.outputPath('reopened-settings.png'), animations: 'disabled' });

  // The Sessions picker offers the same computers, in the same order, at the
  // new addresses, and attaches the chosen one with its remembered profile.
  await page.goto('/#/agents');
  const picker = page.getByTestId('sessions-computer');
  const menu = page.getByRole('menu');
  const items = page.getByRole('menuitemcheckbox');
  await expect(page.getByText('No sessions yet', { exact: true })).toBeVisible({ timeout: 30_000 });
  await picker.press('Enter');
  await expect(items).toHaveText([/This Mac/, /Lab Mac/, /Studio Mac/]);
  await expect(menu).toContainText(new URL(lab.after).host);
  await expect(menu).toContainText(new URL(studio.after).host);
  for (const old of [lab.before, studio.before]) await expect(menu).not.toContainText(new URL(old).host);
  await expectFullyInViewport(page, menu);
  await items.filter({ hasText: studio.name }).press('Enter');
  await expect(page.getByRole('region', { name: 'Remote sessions' })).toContainText(studio.name);
  await expect.poll(() => decisions().length).toBe(9);
  const pane = decisions()[8].args;
  expect(pane).toEqual({ origin: studio.after, fingerprint: studio.fingerprint, profile: p3, mode: 'sessions', bounds: pane.bounds, instance: pane.instance });
  await page.getByRole('button', { name: 'Local', exact: true }).press('Enter');
  await expect.poll(() => decisions().at(-1)).toEqual({ command: 'close_remote_pane', args: { instance: pane.instance } });
  await expect(picker).toBeFocused();

  // Launch 4: a reload restores the list but never the ephemeral pane, and
  // reopening sends nothing to the desktop or to either Mac.
  const settled = decisions().length;
  await page.reload();
  await expect(page.getByText('No sessions yet', { exact: true })).toBeVisible({ timeout: 30_000 });
  await expect(page.getByRole('region', { name: 'Remote sessions' })).toHaveCount(0);
  await picker.press('Enter');
  await expect(items).toHaveText([/This Mac/, /Lab Mac/, /Studio Mac/]);
  await page.keyboard.press('Escape');
  await expect(menu).toHaveCount(0);
  await page.goto('/#/settings/remote-computers');
  view = settings(page);
  await view.expectSaved(after, [studio.before, lab.before]);
  expect(await view.stored()).toEqual(second);
  expect(decisions()).toHaveLength(settled);

  // Every edit was an intended desktop call. Nothing reached a remote host
  // and the page sent no write to any service.
  expect(decisions().map(c => c.command)).toEqual([
    'open_remote_otto', 'open_remote_otto',
    'forget_remote_profile', 'open_remote_otto', 'forget_remote_profile', 'open_remote_otto',
    'open_remote_otto', 'open_remote_otto', 'open_remote_pane', 'close_remote_pane',
  ]);
  expect(native.filter(c => c.args.origin && [studio.before, lab.before].includes(c.args.origin)).map(c => c.command))
    .toEqual(['open_remote_otto', 'open_remote_otto', 'forget_remote_profile', 'forget_remote_profile']);
  expect(outbound).toEqual([]);
  expect(writes).toEqual([]);
});
