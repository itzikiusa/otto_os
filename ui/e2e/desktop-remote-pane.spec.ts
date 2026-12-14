import { test, expect, type Page } from '@playwright/test';
import { realpathSync } from 'node:fs';
import { apiCtx, seedWorkspace, tempDir } from './seed';
import { editing, prepare } from './agent-edit-fixture';
import { expectFullyInViewport } from './helpers';
import { taskEvidence } from './task-evidence';

const studio = { origin: 'https://studio.example.invalid:7701', fingerprint: 'ab'.repeat(32), profile: '12345678-1234-4789-9234-123456789abc' };
const lab = { origin: 'https://lab.example.invalid:7701', fingerprint: 'cd'.repeat(32) };
type PaneCall = { command: string; args: {
  instance: string; bounds?: { x: number; y: number; width: number; height: number }; visible?: boolean;
} };

// The local controller uses a disposable daemon. Only capture pane IPC at
// the desktop boundary. No webview, remote host or remote credentials.
async function setup(page: Page, mode: 'sessions' | 'threads', empty = false, initialThreads?: Promise<void>) {
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Design');
  const owner = (await (await ctx.get(base + '/api/v1/auth/me')).json()).user.id;
  const key = 'otto.remoteComputers:' + new URL(base).origin + ':' + owner;
  const sid = empty ? null : await editing(ctx, base + '/api/v1', workspace, realpathSync(tempDir('otto-pane-')), 'Local worker', 'const label = 2');
  await prepare(workspace, page, sid ? [sid] : []);
  if (empty) {
    // Hide other workers seeded by parallel tests on the same throwaway daemon.
    await page.route(/\/api\/v1\/(?:workspaces\/[^/]+\/)?(?:runtime-)?sessions(?:\?|$)/, async route => {
      if (route.request().method() !== 'GET') return route.continue();
      if (route.request().url().includes('/runtime-sessions')) await initialThreads;
      await route.fulfill({ json: [] });
    });
  }
  await ctx.dispose();
  const calls: PaneCall[] = [], writes: string[] = [];
  let reject = false;
  let release: (() => void) | undefined;
  let delay = false;
  await page.route(/^https:\/\/[^/]+\.example\.invalid/, route => {
    writes.push(route.request().url());
    return route.abort();
  });
  page.on('request', request => {
    if (request.method() === 'POST' && /\/(?:runtime-)?sessions(?:\/[^/]+\/(?:prompt|input))?$/.test(new URL(request.url()).pathname)) {
      writes.push(request.url());
    }
  });
  await page.exposeFunction('fixturePane', async (command: string, args: PaneCall['args']) => {
    calls.push({ command, args });
    if (delay && command === 'open_remote_pane') await new Promise<void>(resolve => { release = resolve; });
    return !reject || command !== 'open_remote_pane';
  });
  await page.addInitScript(({ studio, lab, key, theme }) => {
    localStorage.setItem(key, JSON.stringify([studio, lab, 'https://bookmark.example.invalid']));
    localStorage.setItem(key + '.labels', JSON.stringify({ [studio.origin]: 'Studio', [lab.origin]: 'Lab' }));
    localStorage.setItem(key + '-other', JSON.stringify([{ ...lab, origin: 'https://foreign.example.invalid' }]));
    localStorage.setItem('otto_scheme', theme);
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
          if (['open_remote_pane', 'update_remote_pane', 'close_remote_pane'].includes(command)) {
            const fixture = window as Window & { fixturePane?: (cmd: string, args: unknown) => Promise<boolean> };
            if (!await fixture.fixturePane!(command, args)) throw new Error('Simulated failure');
          }
          return null;
        },
      },
    });
  }, { studio, lab, key, theme: process.env.OTTO_TASK_THEME || (mode === 'sessions' ? 'light' : 'dark') });
  await page.setViewportSize({ width: 1440, height: 850 });
  await page.goto(mode === 'threads' ? '/#/threads/new' : empty ? '/#/agents' : '/#/agents/' + sid);
  const picker = page.getByTestId(mode + '-computer');
  const button = page.getByRole('button', { name: 'Local', exact: true });
  const draft = page.getByRole('textbox', { name: mode === 'sessions' ? /^Message/ : /Opening prompt/ });
  await expect(empty && mode === 'sessions' ? page.getByText('No sessions yet', { exact: true }) : draft).toBeVisible({ timeout: 30_000 });
  const note = 'Unsent local ' + mode;
  if (!empty || mode === 'threads') await draft.fill(note);
  const snap = async (name: string) => {
    if (process.env.OTTO_E2E_SHOTS) await page.screenshot({ path: process.env.OTTO_E2E_SHOTS + '/' + mode + '-' + name + '.png' });
  };
  const choose = async (target: 'Studio' | 'Lab') => {
    await picker.press('Enter');
    const item = page.getByRole('menuitemcheckbox', { name: new RegExp(target) });
    await expect(item).toBeVisible();
    await expect(page.getByText(/bookmark\.example|foreign\.example/)).toHaveCount(0);
    await expectFullyInViewport(page, page.getByRole('menu'));
    await snap(empty ? 'empty-picker' : 'picker-' + target);
    await item.press('Enter');
    await expect(button).toBeVisible();
    await expect(page.getByRole('region', { name: 'Remote ' + mode })).toContainText(target);
  };
  const opened = () => calls.filter(c => c.command === 'open_remote_pane');
  const closed = (instance: string) => calls.some(c => c.command === 'close_remote_pane' && c.args.instance === instance);
  return { picker, button, draft, choose, note, snap, opened, closed, calls, writes, key, workspace, pause: () => { delay = true; }, resume: () => { delay = false; release?.(); }, reject: (v: boolean) => { reject = v; } };
}

test('remote pane keeps the local session draft and returns keyboard focus', async ({ page }) => {
  const f = await setup(page, 'sessions');
  const local = await f.draft.elementHandle();
  await f.choose('Studio');
  await expect.poll(f.opened).toHaveLength(1);
  const { instance, bounds } = f.opened()[0].args;
  expect(f.opened()[0].args).toEqual({ ...studio, instance, bounds, mode: 'sessions' });
  expect(instance).toMatch(/^[a-f0-9-]{36}$/);
  expect(bounds).toEqual(await page.getByTestId('remote-surface').boundingBox());
  expect(await local.evaluate(el => el.isConnected && !!el.closest('[inert]'))).toBeTruthy();
  await f.snap('host');
  await page.keyboard.press('Meta+k');
  const palette = page.getByRole('dialog', { name: 'Command palette' });
  await expect(palette.getByRole('combobox')).toBeFocused();
  await expect.poll(() => f.calls.at(-1)?.args.visible).toBe(false);
  await page.keyboard.press('Escape');
  await expect(palette).toHaveCount(0);
  await expect.poll(() => f.calls.at(-1)?.args.visible).toBe(true);
  await page.setViewportSize({ width: 390, height: 740 });
  await expect.poll(() => f.calls.at(-1)?.args.bounds?.width).toBeLessThanOrEqual(390);
  await expectFullyInViewport(page, f.button);
  await f.snap('narrow');
  await page.setViewportSize({ width: 1440, height: 850 });
  await expect.poll(() => f.calls.at(-1)?.args.bounds?.width).toBeGreaterThan(390);
  await f.button.press('Enter');
  await expect.poll(() => f.closed(instance)).toBeTruthy();
  await expect(f.picker).toBeFocused();
  await expect(f.draft).toHaveValue(f.note);
  expect(f.writes).toEqual([]);
});

test('remote pane handles private Threads, retry, unpairing and route changes', async ({ page }) => {
  const f = await setup(page, 'threads');
  f.reject(true);
  await f.choose('Lab');
  const retry = page.getByRole('button', { name: 'Retry' });
  await expect(retry).toBeVisible();
  await f.snap('retry');
  f.reject(false);
  await retry.click();
  await expect.poll(f.opened).toHaveLength(2);
  const { instance, bounds } = f.opened()[1].args;
  expect(f.opened()[1].args).toEqual({ ...lab, profile: null, instance, bounds, mode: 'threads' });
  expect(instance).not.toBe(f.opened()[0].args.instance);
  await page.evaluate(({ key, studio }) => {
    localStorage.setItem(key, JSON.stringify([studio]));
    window.dispatchEvent(new Event('otto:computers-changed'));
  }, { key: f.key, studio });
  await expect.poll(() => f.closed(instance)).toBeTruthy();
  await expect(f.draft).toHaveValue(f.note);
  await f.choose('Studio');
  await expect.poll(f.opened).toHaveLength(3);
  await page.evaluate(() => { location.hash = '/home'; });
  await expect.poll(() => f.closed(f.opened()[2].args.instance)).toBeTruthy();
  await expect(f.button).toHaveCount(0);
  expect(f.writes).toEqual([]);
});

test('remote pane is available without local sessions and a late open cannot take over', async ({ page }) => {
  const f = await setup(page, 'sessions', true);
  await page.setViewportSize({ width: 1210, height: 480 });
  await page.evaluate(key => {
    const extra = Array.from({ length: 48 }, (_, i) => ({
      origin: 'https://machine-' + i + '.example.invalid', fingerprint: 'cc'.repeat(32),
    }));
    localStorage.setItem(key, JSON.stringify([...JSON.parse(localStorage.getItem(key)!), ...extra]));
  }, f.key);
  await f.picker.click();
  await expectFullyInViewport(page, page.getByRole('menu'));
  await page.getByPlaceholder('Find a computer').fill('machine-47');
  await expect(page.getByRole('menuitemcheckbox', { name: /machine-47/ })).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.getByRole('menu')).toHaveCount(0);
  f.pause();
  await f.choose('Studio');
  await expect.poll(f.opened).toHaveLength(1);
  const old = f.opened()[0].args.instance;
  await f.button.click();
  await expect.poll(() => f.closed(old)).toBeTruthy();
  f.resume();
  await f.choose('Lab');
  await expect.poll(f.opened).toHaveLength(2);
  await f.button.click();
  await expect.poll(() => f.closed(f.opened()[1].args.instance)).toBeTruthy();
  expect(f.writes).toEqual([]);
});

test('remote pane selector keeps keyboard focus when the inbox becomes empty', async ({ page }) => {
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  try {
    const f = await setup(page, 'sessions', true, gate);
    const toolbar = page.locator('.agents-toolbar').getByTestId('sessions-computer');
    await expect(toolbar).toHaveCount(0);
    await f.picker.focus();
    await expect(f.picker).toBeFocused();
    release();
    await expect(toolbar).toBeVisible();
    await expect(toolbar).toBeFocused();
    await page.keyboard.press('Enter');
    await expect(page.getByRole('menuitemcheckbox', { name: /Studio/ })).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(toolbar).toBeFocused();
    expect(f.opened()).toHaveLength(0);
  } finally { release(); }
});

for (const mode of ['sessions', 'threads'] as const) {
  test(mode + ' chooses by host despite a shared alias and follows pairing preferences', async ({ page }) => {
    const f = await setup(page, mode, true);
    const remote = page.getByRole('region', { name: 'Remote ' + mode });
    const label = 'Design';
    await page.evaluate(({ key, studio, lab, label }) => {
      const extra = Array.from({ length: 10 }, (_, i) => ({
        origin: 'https://machine-' + i + '.example.invalid', fingerprint: 'cc'.repeat(32),
      }));
      localStorage.setItem(key, JSON.stringify([studio, lab, ...extra]));
      localStorage.setItem(key + '.labels', JSON.stringify({ [studio.origin]: label, [lab.origin]: label }));
    }, { key: f.key, studio, lab, label });
    const open = async (computer: typeof lab) => {
      await f.picker.focus();
      await expect(f.picker).toBeFocused();
      await f.picker.press('Enter');
      const host = new URL(computer.origin).host;
      const filter = page.getByPlaceholder('Find a computer');
      await expect(filter).toBeVisible();
      await filter.fill(label);
      await expect(page.getByRole('menuitemcheckbox').filter({ hasText: label })).toHaveCount(computer === studio ? 2 : 1);
      if (computer === studio) {
        await expect(page.locator('.ctx-label').filter({ hasText: 'Design · ' })).toHaveCount(2);
        await taskEvidence(page, 'alias-both');
      } else {
        await filter.fill('North studio');
        await expect(page.getByRole('menuitemcheckbox').filter({ hasText: new URL(studio.origin).host })).toHaveCount(1);
      }
      await filter.fill(host);
      const item = page.getByRole('menuitemcheckbox').filter({ hasText: host });
      await expect(item).toBeVisible();
      await expectFullyInViewport(page, page.getByRole('menu'));
      await taskEvidence(page, 'alias-' + host.split('.')[0]);
      await item.press('Enter');
      await expect(remote).toContainText(computer.origin);
      await expect(f.button).toBeFocused();
    };
    await open(studio);
    await expect.poll(f.opened).toHaveLength(1);
    expect(f.opened()[0].args).toMatchObject({ ...studio, mode });
    const first = f.opened()[0].args.instance;
    await page.evaluate(({ key, origin }) => {
      const labels = JSON.parse(localStorage.getItem(key + '.labels')!);
      localStorage.setItem(key + '.labels', JSON.stringify({ ...labels, [origin]: 'North studio' }));
      window.dispatchEvent(new Event('otto:computers-changed'));
    }, { key: f.key, origin: studio.origin });
    await expect(remote).toContainText('North studio');
    expect(f.opened()).toHaveLength(1);
    expect(f.closed(first)).toBe(false);
    await page.setViewportSize({ width: 390, height: 800 });
    await expectFullyInViewport(page, f.button);
    await taskEvidence(page, 'renamed');
    await page.evaluate(({ key, studio, lab }) => {
      localStorage.setItem(key, JSON.stringify([{ ...studio, profile: undefined }, lab, ...JSON.parse(localStorage.getItem(key)!).slice(2)]));
      window.dispatchEvent(new Event('otto:computers-changed'));
    }, { key: f.key, studio, lab });
    await expect.poll(() => f.closed(first)).toBeTruthy();
    await page.setViewportSize({ width: 1440, height: 850 });
    await expect(f.picker).toBeVisible();
    await open(lab);
    await expect.poll(f.opened).toHaveLength(2);
    expect(f.opened()[1].args).toMatchObject({ ...lab, profile: null, mode });
    await f.button.press('Enter');
    await expect(f.picker).toBeFocused();
    await expect.poll(() => f.closed(f.opened()[1].args.instance)).toBeTruthy();
    expect(await page.evaluate(() => localStorage.getItem('otto_workspace'))).toBe(f.workspace);
    if (mode === 'threads') await expect(f.draft).toHaveValue(f.note);
    expect(f.writes).toEqual([]);
  });
}
