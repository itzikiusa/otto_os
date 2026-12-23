import { errors, expect, test, type Request } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { expectFullyInViewport } from './helpers';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block' });

// Delay the generated cost table until the shell's environment has changed.
// Offer only Settings so an unrelated route import cannot satisfy the control.
const settings = (request: Request) =>
  /\/(?:assets\/Settings-[^/]+\.js|src\/modules\/settings\/Settings\.svelte)$/.test(new URL(request.url()).pathname);

for (const state of ['desktop', 'phone', 'hidden', 'save-data', 'pagehide'] as const) {
  test('idle prefetch after a delayed cost table · ' + state, async ({ page }) => {
    const failures: string[] = [];
    let loads = 0;
    let plans = 0;
    let release!: () => void;
    const pending = new Promise<void>(resolve => { release = resolve; });
    page.on('pageerror', error => failures.push(error.message));
    page.on('request', request => { if (settings(request)) loads++; });
    await page.route('**/idle-costs.json', async route => {
      plans++;
      await pending;
      await route.fulfill({ json: { bytes: [2048], chunks: { settings: [0] } } });
    });
    await page.addInitScript(() => {
      localStorage.setItem('otto_bar_pref', 'hidden');
      localStorage.setItem('otto_firstrun_dismissed', '1');
    });
    try {
      await page.goto('/#/home');
      await expect.poll(() => plans).toBe(1);
      expect(loads).toBe(0);
      if (state === 'phone') await page.setViewportSize({ width: 390, height: 844 });
      await page.evaluate(condition => {
        if (condition === 'hidden') {
          Object.defineProperty(document, 'visibilityState', { get: () => 'hidden', configurable: true });
          Object.defineProperty(document, 'hidden', { get: () => true, configurable: true });
          document.dispatchEvent(new Event('visibilitychange'));
        }
        if (condition === 'save-data') {
          Object.defineProperty(navigator, 'connection', { get: () => ({ saveData: true }), configurable: true });
        }
        if (condition === 'pagehide') window.dispatchEvent(new Event('pagehide'));
        return new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
      }, state);
      // Observe through the 400 ms start delay and 1 s idle deadline.
      const observed = page.waitForRequest(settings, { timeout: state === 'desktop' ? 10_000 : 2_000 })
        .catch(error => {
          if (!(error instanceof errors.TimeoutError)) throw error;
          return null;
        });
      release();
      expect(!!(await observed)).toBe(state === 'desktop');
      expect(loads).toBe(state === 'desktop' ? 1 : 0);
      expect(plans).toBe(1);
      expect(failures).toEqual([]);
    } finally {
      release();
    }
  });
}

// Run the shell's idle callbacks at the navigation boundary. The old document
// can stay visible until the replacement finishes loading in WebKit.
type IdleWindow = typeof window & { readProbe: { pending(): number[]; flush(): void } };

for (const action of ['leave', 'stay', 'restore'] as const) {
  test('speculative reads at document navigation · ' + action, async ({ page }) => {
    const failures: string[] = [];
    page.on('pageerror', error => failures.push(error.message));
    const { ctx, base } = await apiCtx();
    const workspace = await seedWorkspace(ctx, base, 'Idle navigation');
    await ctx.dispose();
    await page.addInitScript(id => {
      localStorage.setItem('otto_workspace', id);
      localStorage.setItem('otto_bar_pref', 'hidden');
      localStorage.setItem('otto_firstrun_dismissed', '1');
      const waiting = new Map<number, { callback: IdleRequestCallback; timeout: number }>();
      let next = 0;
      window.requestIdleCallback = (callback, options) => {
        waiting.set(++next, { callback, timeout: options?.timeout ?? 0 });
        return next;
      };
      window.cancelIdleCallback = key => { waiting.delete(key); };
      (window as IdleWindow).readProbe = {
        pending: () => [...waiting.values()].map(entry => entry.timeout),
        flush() {
          for (const [key, { callback, timeout }] of [...waiting]) {
            if ([1500, 2000, 15_000].includes(timeout) && waiting.delete(key)) {
              callback({ didTimeout: false, timeRemaining: () => 40 });
            }
          }
        },
      };
      // Count attempted reads, even if WebKit rejects them before dispatch.
      // This per-tab counter remains readable from the replacement document.
      const original = window.fetch;
      window.fetch = function (...args) {
        const path = String(args[0]);
        const kind = path.includes('archived=true&limit=1') ? 'archive'
          : path.endsWith('/repos') ? 'repos' : path.endsWith('/idle-costs.json') ? 'plan' : '';
        if (kind) sessionStorage.setItem('read-probe', (sessionStorage.getItem('read-probe') ?? '') + kind + ' ');
        return original.call(this, ...args);
      };
    }, workspace);
    await page.route('**/idle-costs.json', route => route.fulfill({ json: { bytes: [], chunks: {} } }));
    await page.goto('/#/home');
    await expect.poll(() => page.evaluate(() => (window as IdleWindow).readProbe.pending()))
      .toEqual(expect.arrayContaining([1500, 2000, 15_000]));
    await expect(page.getByRole('region', { name: 'Home dashboard' })).toBeVisible();
    const reads = () => page.evaluate(() => (sessionStorage.getItem('read-probe') ?? '').split(' ').filter(Boolean).sort());
    expect(await reads()).toEqual([]);

    if (action === 'stay') {
      // A gesture permits the browser's own leave prompt. Stay in the page.
      await page.getByRole('heading', { name: 'Pinned', exact: true }).click();
      await page.evaluate(() => window.addEventListener('beforeunload', e => {
        e.preventDefault();
        e.returnValue = 'stay';
      }, { once: true }));
      const prompt = page.waitForEvent('dialog');
      const reload = page.evaluate(() => location.reload());
      const dialog = await prompt;
      expect(dialog.type()).toBe('beforeunload');
      await dialog.dismiss();
      await reload;
      await page.evaluate(() => (window as IdleWindow).readProbe.flush());
      await expect.poll(reads).toEqual(['archive', 'archive', 'plan', 'repos']);
    } else if (action === 'leave') {
      await page.evaluate(() => window.addEventListener('beforeunload', () => {
        (window as IdleWindow).readProbe.flush();
        sessionStorage.setItem('read-probe-fired', 'yes');
      }, { once: true }));
      await page.reload();
      expect(await page.evaluate(() => sessionStorage.getItem('read-probe-fired'))).toBe('yes');
      expect(await reads()).toEqual([]);
    } else {
      await page.evaluate(() => {
        const departure = new Event('beforeunload', { cancelable: true });
        Object.defineProperty(departure, 'returnValue', { value: '' });
        window.dispatchEvent(departure);
        (window as IdleWindow).readProbe.flush();
      });
      expect(await reads()).toEqual([]);
      await page.evaluate(() => window.dispatchEvent(new PageTransitionEvent('pageshow', { persisted: true })));
      await expect.poll(reads).toEqual(['archive', 'archive', 'repos']);
    }
    expect(failures).toEqual([]);
  });
}

// First-visit suggestions must not depend on an optional module download.
// Interrupt the data read and allow a manual edit while Retry is pending.
for (const edit of [false, true]) {
  test('interrupted Home suggestions · ' + (edit ? 'retain edits during retry' : 'recover'), async ({ page }) => {
    const failures: string[] = [];
    page.on('pageerror', error => failures.push(error.message));
    await taskTheme(page);
    const { ctx, base } = await apiCtx();
    const workspace = await seedWorkspace(ctx, base, 'Home suggestions');
    await ctx.dispose();
    await page.addInitScript(id => {
      localStorage.setItem('otto_workspace', id);
      localStorage.setItem('otto_bar_pref', 'hidden');
      localStorage.setItem('otto_firstrun_dismissed', '1');
    }, workspace);
    // Right after boot a read repeats a dropped connection by itself: keep it
    // down until Retry, and count only what Retry asks for.
    let interrupted = true;
    let attempts = 0;
    const downloads: string[] = [];
    page.on('request', request => {
      // Development serves every static dependency separately. Production
      // must not start another JS chunk for the optional recommendations.
      if (/\/assets\/seed-[\w-]+\.js(?:\?.*)?$/.test(request.url())) downloads.push('seed');
    });
    await page.route('**/k8s/clusters', route => route.fulfill({ json: [] }));
    let release!: () => void;
    const held = new Promise<void>(resolve => { release = resolve; });
    const dashboards = '**/workspaces/' + workspace + '/db/dashboards';
    await page.route(dashboards, async route => {
      if (interrupted) return route.abort();
      attempts++;
      await held;
      await route.fulfill({ json: edit ? [{ id: 'example' }] : [] });
    });
    try {
      await page.goto('/#/home');
      const warning = page.getByRole('alert').filter({ hasText: 'suggested widgets' });
      const retry = warning.getByRole('button', { name: 'Retry' });
      await retry.scrollIntoViewIfNeeded();
      await expectFullyInViewport(page, retry);
      if (!edit) await taskEvidence(page, 'widget-retry', true);
      interrupted = false;
      await retry.click();
      await expect.poll(() => attempts).toBe(1);
      const layout = () => page.evaluate(() => localStorage.getItem('otto_home_views'));
      if (edit) {
        await page.locator('.quick').getByRole('button', { name: 'Agents', exact: true }).click();
        await expect.poll(layout).toContain('sessions');
      }
      const before = await layout();
      const response = page.waitForResponse(dashboards);
      release();
      await (await response).finished();
      await expect(warning).toHaveCount(0);
      await expect.poll(layout).toContain('Overview');
      if (edit) {
        await expect(page.locator('.home [data-kind="sessions"]')).toBeVisible();
        expect(await layout()).toEqual(before);
      }
      expect(attempts).toBe(1);
      expect(downloads).toEqual([]);
      expect(failures).toEqual([]);
    } finally {
      release();
    }
  });
}
