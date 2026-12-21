import { test, expect, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { expectNoHorizontalOverflow } from './helpers';

test.use({ serviceWorkers: 'block', reducedMotion: 'reduce' });
let saved: string;
test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  saved = await seedWorkspace(ctx, base, 'Build tools');
  await ctx.dispose();
});

test.beforeEach(async ({ page }) => {
  await page.addInitScript(id => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_rail_expanded', '1');
    localStorage.setItem('otto_firstrun_dismissed', '1');
    // Catch even transient startup errors which disappear before the final paint.
    const flashes: string[] = [];
    Object.assign(window, { flashes });
    new MutationObserver(() => {
      const text = document.body?.innerText || '';
      if (/couldn.t load (workspaces|sessions|your permissions)|can.t reach Otto|Restart daemon|Transient boot outage/i.test(text)) flashes.push(text.slice(0, 120));
    }).observe(document, { childList: true, subtree: true, characterData: true });
  }, saved);
});

type Bridge = { reportDaemon: (ready: boolean, emit?: boolean, detail?: string) => void; probes: number; listening: boolean };
async function desktop(page: Page, silent = false) {
  await page.addInitScript(silent => {
    let id = 0, healthy = false, event = 0, detail = 'updating daemon…';
    const handlers = new Map<number, (e: unknown) => void>();
    const snapshot = () => ({ installed: true, healthy, detail: healthy ? 'daemon healthy' : detail });
    const bridge = {
      probes: 0, listening: false,
      reportDaemon(ready: boolean, emit = true, reason = 'updating daemon…') {
        detail = reason;
        healthy = ready;
        if (emit) handlers.get(event)?.({ payload: snapshot() });
      },
    };
    Object.assign(window, {
      bridge,
      __OTTO_EVENTS__: { unregisterListener() {} },
      __OTTO_DESKTOP__: {
        metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } },
        transformCallback(cb: (e: unknown) => void) { handlers.set(++id, cb); return id; },
        unregisterCallback() {}, convertFileSrc: (p: string) => p,
        async invoke(command: string, args: { event?: string; handler?: number }) {
          if (command === 'plugin:event|listen' && args.event === 'otto://daemon-state') {
            event = args.handler!;
            bridge.listening = true;
            return event;
          }
          if (command === 'daemon_status') {
            bridge.probes++;
            if (silent) return new Promise(() => {});
            return snapshot();
          }
          if (command === 'keep_awake_state') return { active: false, until_ms: null };
          if (command === 'windows_registry') return ['main'];
          return null;
        },
      },
    });
  }, silent);
}

const ready = async (page: Page) => {
  await expect(page.locator('.navigator .active-ws')).toContainText('Build tools');
  expect(await page.evaluate(() => localStorage.getItem('otto_workspace'))).toBe(saved);
  expect(await page.evaluate(() => (window as Window & { flashes?: string[] }).flashes)).toEqual([]);
};

test('desktop update ignores a responding old daemon and attaches once to its replacement', async ({ page }) => {
  await desktop(page);
  const reads: string[] = [];
  page.on('request', r => { if (/\/api\/v1\/(meta|auth\/me|workspaces)$/.test(r.url())) reads.push(r.url()); });
  await page.goto('/#/agents');
  await page.waitForFunction(() => {
    const b = (window as Window & { bridge?: Bridge }).bridge;
    return b?.listening && b.probes;
  });
  expect(reads).toEqual([]);
  await expect(page.getByTestId('otto-starting')).toContainText('Updating Otto');
  if (process.env.OTTO_E2E_SHOTS) {
    for (const name of ['light', 'dark', 'narrow']) {
      const colorScheme = name === 'dark' ? 'dark' : 'light';
      await page.emulateMedia({ colorScheme });
      await page.setViewportSize(name === 'narrow' ? { width: 320, height: 640 } : { width: 1280, height: 800 });
      await expect(page.locator('html')).toHaveAttribute('data-scheme', colorScheme);
      await expectNoHorizontalOverflow(page);
      await page.screenshot({ path: process.env.OTTO_E2E_SHOTS + '/' + name + '.png', scale: 'css' });
    }
    await page.setViewportSize({ width: 1280, height: 800 });
  }
  await page.evaluate(() => {
    const { bridge } = window as unknown as { bridge: Bridge };
    bridge.reportDaemon(true);
    bridge.reportDaemon(true); // version enrichment must not restart boot
  });
  await ready(page);
  expect(reads).toHaveLength(3);
  await expect(page).toHaveURL(/#\/agents$/);
});

test('workspace and session reads interrupted at the same time as auth recover quietly', async ({ page }) => {
  let meta = 0, list = 0, own = 0;
  await page.route('**/api/v1/meta', r => ++meta === 1 ? r.abort() : r.continue());
  await page.route('**/api/v1/workspaces', r => ++list <= 2 ? r.fulfill({ status: 503, json: { message: 'Starting' } }) : r.continue());
  await page.route('**/api/v1/workspaces/' + saved + '/sessions?archived=false**', r => ++own <= 2 ? r.abort() : r.continue());
  await page.goto('/#/agents');
  await ready(page);
  await expect.poll(() => own).toBeGreaterThan(2);
  await ready(page);
  expect(list).toBe(3);
});

test('a refused workspace stays actionable and is never retried as startup', async ({ page }) => {
  let list = 0;
  await page.route('**/api/v1/workspaces', r => ++list === 1
    ? r.fulfill({ status: 403, json: { code: 'forbidden', message: 'Access revoked' } }) : r.continue());
  await page.goto('/#/agents');
  const error = page.getByTestId('workspace-load-error');
  await expect(error).toContainText('Access revoked');
  expect(list).toBe(1);
  await error.getByRole('button', { name: 'Retry' }).click();
  await expect(error).toHaveCount(0);
  await expect(page.locator('.navigator .active-ws')).toContainText('Build tools');
});

async function report(page: Page, ready: boolean, emit = true) {
  await page.evaluate(({ ready, emit }) => {
    (window as unknown as { bridge: Bridge }).bridge.reportDaemon(ready, emit);
  }, { ready, emit });
}

test('the supervisor poll covers a missed event', async ({ page }) => {
  await desktop(page);
  await page.goto('/#/agents');
  await expect(page.getByTestId('otto-starting')).toContainText('Updating Otto');
  await report(page, true, false);
  await ready(page);
  expect(await page.evaluate(() => (window as unknown as { bridge: Bridge }).bridge.probes)).toBeGreaterThan(1);
});

test('a silent desktop bridge falls back to HTTP', async ({ page }) => {
  await desktop(page, true);
  await page.goto('/#/agents');
  await ready(page);
});

for (const [module, endpoint] of [
  ['git', 'repos'],
  ['api', 'api-client/collections'],
  ['workflows', 'workflows'],
  ['usage', 'usage/status'],
]) {
  test(`desktop opens ${module} through a transient outage without an error flash`, async ({ page }) => {
    await desktop(page);
    let attempts = 0;
    const path = '/api/v1/' + (module === 'usage' ? '' : 'workspaces/' + saved + '/') + endpoint;
    await page.route('**' + path, r => ++attempts <= 2
      ? r.fulfill({ status: 503, json: { message: 'Transient boot outage' } }) : r.continue());
    await page.goto('/#/' + module);
    await expect(page.getByTestId('otto-starting')).toContainText('Updating Otto');
    const success = page.waitForResponse(r => new URL(r.url()).pathname === path && r.ok(), { timeout: 12_000 });
    await report(page, true);
    await success;
    await ready(page);
    await expect(page).toHaveURL(new RegExp('#/' + module));
  });
}

test('in-place restart holds reads, preserves the unsent API draft and keeps focus', async ({ page }) => {
  await desktop(page);
  await page.goto('/#/api');
  await expect(page.getByTestId('otto-starting')).toContainText('Updating Otto');
  await report(page, true);
  await ready(page);
  await page.getByRole('button', { name: 'New request', exact: true }).first().click();
  const url = page.getByRole('textbox', { name: 'Request URL', exact: true });
  const draft = 'https://fixture.invalid/unsent';
  await url.fill(draft);
  await report(page, false);
  const status = page.getByRole('button', { name: 'Restarting Otto…' });
  await expect(status).toBeVisible();
  await expect(url).toBeFocused();
  await url.press('End');
  await url.pressSequentially('/still-here');
  let attempts = 0;
  await page.route('**/api/v1/restart-fixture', r => {
    attempts++;
    return r.fulfill({ json: { ok: true } });
  });
  await page.evaluate(async () => {
    const path = '/src/lib/api/client.ts';
    const { api } = await import(/* @vite-ignore */ path);
    Object.assign(window, { waiting: Promise.all([api.get('/restart-fixture'), api.get('/restart-fixture')]) });
  });
  await expect(url).toHaveValue(draft + '/still-here');
  expect(attempts).toBe(0);
  if (process.env.OTTO_E2E_SHOTS) await page.screenshot({ path: process.env.OTTO_E2E_SHOTS + '/restart.png', scale: 'css' });
  await report(page, true);
  await expect(status).toBeHidden();
  expect(await page.evaluate(() => (window as unknown as { waiting: Promise<unknown> }).waiting)).toEqual([{ ok: true }, { ok: true }]);
  expect(attempts).toBe(1);
  await expect(url).toHaveValue(draft + '/still-here');
  await expect(url).toBeFocused();
  await ready(page);
});

test('a failed restart replaces the spinner and leaves the unsent request available for recovery', async ({ page }) => {
  await desktop(page);
  await page.goto('/#/api');
  await expect(page.getByTestId('otto-starting')).toBeVisible();
  await report(page, true);
  await ready(page);
  await page.getByRole('button', { name: 'New request', exact: true }).first().click();
  const url = page.getByRole('textbox', { name: 'Request URL', exact: true });
  await url.fill('https://fixture.invalid/draft');
  await report(page, false);
  const busy = page.getByRole('button', { name: 'Restarting Otto…' });
  await expect(busy).toBeVisible();
  await page.evaluate(() => (window as unknown as { bridge: Bridge }).bridge.reportDaemon(false, true, 'daemon loaded but not answering after 20 s'));
  await expect(busy).toHaveCount(0);
  await expect(url).toBeFocused();
  const retry = page.getByRole('button', { name: 'Otto unavailable · Check again' });
  await expect(retry).toBeInViewport({ ratio: 1 });
  if (process.env.OTTO_E2E_SHOTS) await page.screenshot({ path: process.env.OTTO_E2E_SHOTS + '/unavailable.png', scale: 'css' });
  await report(page, true, false);
  await retry.click();
  await expect(retry).toHaveCount(0);
  await expect(url).toHaveValue('https://fixture.invalid/draft');
  await ready(page);
});

test('a long desktop update offers a safe manual check before recovery actions', async ({ page }) => {
  await page.clock.install();
  await desktop(page);
  const reads: string[] = [];
  page.on('request', r => { if (/\/api\/v1\/(meta|auth\/me|workspaces)$/.test(r.url())) reads.push(r.url()); });
  await page.goto('/#/home');
  await expect(page.getByTestId('otto-starting')).toContainText('Updating Otto');
  await page.clock.fastForward(16_000);
  const check = page.getByRole('button', { name: 'Check again' });
  await expect(check).toBeVisible();
  await expect(page.getByRole('button', { name: 'Restart daemon' })).toHaveCount(0);
  expect(reads).toEqual([]);
  await report(page, true, false);
  await check.click();
  await ready(page);
});

test('a persistent desktop outage offers recovery, preserving workspace and route on retry', async ({ page }) => {
  await page.clock.install();
  await desktop(page);
  await page.goto('/#/home');
  await expect(page.getByTestId('otto-starting')).toContainText('Updating Otto');
  await page.clock.fastForward(46_000);
  const retry = page.getByRole('button', { name: 'Retry now' });
  await expect(retry).toBeVisible();
  await expect(page.getByRole('button', { name: 'Restart daemon' })).toBeEnabled();
  await report(page, true, false);
  await retry.press('Enter');
  await expect(page.locator('.navigator .active-ws')).toContainText('Build tools');
  await expect(page).toHaveURL(/#\/home$/);
});

test('slow authentication does not reuse speculative errors after discovery has recovered', async ({ page }) => {
  let reads = 0;
  let authorized!: () => void;
  const authGate = new Promise<void>(resolve => { authorized = resolve; });
  await page.route('**/api/v1/auth/me', async route => {
    await authGate;
    await route.continue();
  });
  await page.route('**/api/v1/workspaces', r => ++reads <= 5
    ? r.fulfill({ status: 503, json: { message: 'Transient boot outage' } }) : r.continue());
  const lastFailure = page.waitForResponse(r => reads === 5 && r.url().endsWith('/api/v1/workspaces'));
  await page.goto('/#/agents');
  await (await lastFailure).finished();
  // Give the failed discovery response a frame to settle before the
  // identity response releases the shell.
  await page.evaluate(() => new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
  authorized();
  await ready(page);
  expect(reads).toBe(6);
});

test('phone receipt opens the selected workspace and file once when the acknowledgement is lost', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const { mkdtempSync, writeFileSync } = await import('node:fs');
  const { tmpdir } = await import('node:os');
  const { join } = await import('node:path');
  const root = mkdtempSync(join(tmpdir(), 'otto-e2e-ws-'));
  writeFileSync(join(root, 'investigation.txt'), 'First line\nSelected investigation line\nThird line\n');
  const response = await ctx.post(base + '/api/v1/workspaces', {
    data: { name: 'Paired Mac workspace', root_path: root },
  });
  expect(response.ok()).toBeTruthy();
  const { id } = await response.json();
  await ctx.dispose();
  await desktop(page);
  const item = {
    request_id: 'location-1', machine_id: 'paired', workspace_id: id, route: 'ide/editor',
    file_path: 'investigation.txt', line: 2, consumed: false, queued_at_epoch: 1,
    desktop_url: 'https://ignored.invalid',
  };
  let acknowledgements = 0;
  await page.route('**/api/v1/phone/identity', r => r.fulfill({ json: { machine_id: 'paired', origin: 'https://phone.invalid' } }));
  await page.route('**/api/v1/phone/open-on-mac?pending=true', r => r.fulfill({ json: acknowledgements < 2 ? [item] : [] }));
  await page.route('**/api/v1/phone/open-on-mac/location-1/ack', r => {
    expect(r.request().method()).toBe('POST');
    return ++acknowledgements === 1 ? r.fulfill({ status: 409, json: { error: 'reply lost' } }) :
      r.fulfill({ json: { ...item, consumed: true } });
  });
  await page.goto('/#/usage');
  await page.evaluate(() => (window as Window & { bridge?: Bridge }).bridge?.reportDaemon(true));
  await expect.poll(() => acknowledgements, { timeout: 20_000 }).toBe(1);
  await expect.poll(() => page.evaluate(() => localStorage.getItem('otto_workspace'))).toBe(id);
  await expect(page.getByRole('textbox', { name: 'Code editor for investigation.txt' })).toContainText('Selected investigation line');
  await expect(page.getByRole('button', { name: 'Ln 2, Col 1' })).toBeVisible();
  if (process.env.OTTO_E2E_SHOTS) await page.screenshot({ path: process.env.OTTO_E2E_SHOTS + '/phone-location.png', scale: 'css' });
  await page.evaluate(() => { location.hash = '#/usage'; });
  await expect.poll(() => page.evaluate(() => location.hash)).toBe('#/usage');
  await page.evaluate(() => window.dispatchEvent(new Event('online')));
  await expect.poll(() => acknowledgements, { timeout: 15_000 }).toBe(2);
  expect(await page.evaluate(() => location.hash)).toBe('#/usage');
});
