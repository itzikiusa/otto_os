import { test, expect } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { isDesktopProject, watchFatalUiErrors } from './perf';
import { daemonSample, environment, PERF_DIR, saveEvidence } from './perfEvidence';
import { distribution } from './perfPolicy';
import { catalogRepos, rareTerm } from './command-search-fixture';

type Mark = { readyMs: number; stableMs: number };
type Probe = { home: Mark | null; open: Mark | null; result: Mark | null; stale: boolean };
type ProbeWindow = Window & { __reference: Probe };

test.use({ serviceWorkers: 'block', viewport: { width: 1440, height: 900 } });

test('first usable Home, focused command bar and local result from user input', async ({ page }, info) => {
  test.skip(!PERF_DIR || !isDesktopProject(info.project.name), 'only run in the reference performance job');
  test.setTimeout(120_000);
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Search fixture').finally(() => ctx.dispose());
  const fatal = watchFatalUiErrors(page);
  const size = 1_000;
  const repos = catalogRepos(size).map(row => ({ ...row, workspace_id: workspace }));
  await page.route('**/workspaces/*/repos', route => route.fulfill({ json: repos }));
  await page.route('**/workspaces/*/search?*', route => route.fulfill({ json: [] }));
  await page.addInitScript(({ workspace, size, rareTerm }) => {
    localStorage.setItem('otto_workspace', workspace);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_orch_fallback', '0');
    performance.setResourceTimingBufferSize(10_000);
    const probe: Probe = { home: null, open: null, result: null, stale: false };
    Object.assign(window, { __reference: probe });
    const bar = '[data-testid="floating-bar"] [role="combobox"]';
    const visible = (node: Element | null) => !!node?.getClientRects().length;
    // Each input starts its own in-browser clock. Require a usable destination
    // and a second frame with unchanged focus. No Playwright round trip is timed.
    const measure = (name: 'home' | 'open' | 'result', start: number) => {
      probe[name] = null;
      let first = -1;
      const frame = () => {
        const elapsed = performance.now() - start;
        if (elapsed > 40_000) return;
        const input = document.querySelector<HTMLInputElement>(bar);
        const ready = name === 'home'
          ? visible(document.querySelector('[aria-label="Today"] .hello')) && visible(input) && !input?.disabled
          : document.activeElement === input && visible(input) && (name === 'open' || (
            input?.value === rareTerm && visible(document.querySelector('#fb-listbox [data-cmd="repo.sample-' + (size - 1) + '"]'))
          ));
        if (ready && first >= 0) {
          probe[name] = { readyMs: first, stableMs: elapsed };
          if (document.querySelector('[data-testid="load-stale"]')) probe.stale = true;
          return;
        }
        first = ready ? elapsed : -1;
        requestAnimationFrame(frame);
      };
      requestAnimationFrame(frame);
    };
    measure('home', 0);
    window.addEventListener('keydown', event => {
      if (event.metaKey && event.key.toLowerCase() === 'k') measure('open', performance.now());
    }, true);
    window.addEventListener('input', event => {
      if (event.target instanceof HTMLInputElement && event.target.matches(bar) && event.target.value === rareTerm) {
        measure('result', performance.now());
      }
    }, true);
  }, { workspace, size, rareTerm });
  const rows: { open: Mark; result: Mark }[] = [];
  const resources: { trial: number; rssMiB: number; cpuPct: number }[] = [];
  const read = async (key: 'home' | 'open' | 'result'): Promise<Mark> => {
    const handle = await page.waitForFunction(k => (window as unknown as ProbeWindow).__reference[k], key, { timeout: 45_000 });
    const value = await handle.jsonValue();
    await handle.dispose();
    return value!;
  };
  const input = page.getByRole('combobox', { name: 'Ask Otto or search commands' });
  await page.goto('/#/home');
  const home = await read('home');
  const startup = await page.evaluate(() => {
    const list = performance.getEntriesByType('resource') as PerformanceResourceTiming[];
    const received = (entries: PerformanceResourceTiming[]) => ({
      count: entries.length, lastMs: Math.max(0, ...entries.map(e => e.responseEnd)),
      transferBytes: entries.reduce((n, e) => n + e.transferSize, 0),
    });
    return {
      shellMs: performance.getEntriesByName('otto:shell-mounted')[0]?.startTime ?? null,
      paintMs: performance.getEntriesByName('otto:page-painted')[0]?.startTime ?? null,
      api: received(list.filter(e => new URL(e.name).pathname.startsWith('/api/v1/'))),
      modules: received(list.filter(e => /\/(src|assets|node_modules)\//.test(new URL(e.name).pathname))),
    };
  });
  let current = 0;
  try {
    for (; current <= 30; current++) {
      await page.evaluate(() => {
        const p = (window as unknown as ProbeWindow).__reference;
        p.open = p.result = null;
      });
      await page.keyboard.press('Meta+k');
      const open = await read('open');
      await expect(input).toBeFocused();
      await input.fill(rareTerm);
      const result = await read('result');
      await expect(input).toBeFocused();
      await expect(page.locator('#fb-listbox [data-cmd^="repo.sample-"]')).toHaveCount(1);
      rows.push({ open, result });
      await input.press('Escape');
      await expect(input).toHaveValue('');
      await input.press('Escape');
      await expect(input).not.toBeFocused();
      if (current % 3 === 0) resources.push({ trial: current, ...daemonSample() });
    }
    expect(fatal).toEqual([]);
  } finally {
    const repeat = rows.slice(1);
    const stats = repeat.length ? {
      open: distribution(repeat.map(r => r.open.stableMs)),
      result: distribution(repeat.map(r => r.result.stableMs)),
    } : null;
    const stale = await page.evaluate(() => (window as unknown as ProbeWindow).__reference.stale);
    saveEvidence(info, 'palette', {
      env: await environment(page, info), size, startup, home, first: rows[0], repeat, stats, resources,
      stale, completed: current, fatalCount: fatal.length,
    });
    console.log('[palette-reference]', JSON.stringify({ home, first: rows[0], stats, stale }));
    expect(stale).toBe(false);
  }
});

test('command bar requests repository names once even when idle work is delayed', async ({ page }, info) => {
  test.skip(!isDesktopProject(info.project.name), 'desktop keyboard shortcut');
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Deferred lookup').finally(() => ctx.dispose());
  let lists = 0;
  let statuses = 0;
  await page.route('**/workspaces/*/repos', route => {
    lists++;
    return route.fulfill({ json: catalogRepos(10).map(row => ({ ...row, workspace_id: workspace })) });
  });
  page.on('request', req => { if (/\/repos\/sample-\d+\/status/.test(req.url())) statuses++; });
  await page.route('**/workspaces/*/search?*', route => route.fulfill({ json: [] }));
  await page.addInitScript(id => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_orch_fallback', '0');
    let key = 0;
    const queue = new Map<number, IdleRequestCallback>();
    window.requestIdleCallback = fn => { queue.set(++key, fn); return key; };
    window.cancelIdleCallback = n => { queue.delete(n); };
    window.addEventListener('release-idle', () => {
      for (const [n, fn] of [...queue]) {
        if (queue.delete(n)) fn({ didTimeout: false, timeRemaining: () => 50 });
      }
    });
  }, workspace);
  await page.goto('/#/home');
  await expect(page.locator('[aria-label="Today"] .hello')).toBeVisible();
  const input = page.getByRole('combobox', { name: 'Ask Otto or search commands' });
  await expect(input).toBeVisible();
  expect(lists).toBe(0);
  for (const repeat of [false, true]) {
    if (repeat) await page.evaluate(() => window.dispatchEvent(new Event('release-idle')));
    await page.keyboard.press('Meta+k');
    await expect(input).toBeFocused();
    await input.fill(rareTerm);
    await expect(page.locator('#fb-listbox [data-cmd="repo.sample-9"]')).toBeVisible();
    await input.press('Escape');
    await input.press('Escape');
    await expect(input).not.toBeFocused();
    expect(lists).toBe(1);
    expect(statuses).toBe(0);
  }
});
