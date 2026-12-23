import { expect, test, type Page } from '@playwright/test';
import type { RuntimeSession } from '../src/lib/api/types';
import { dist, scrollFrameWork, watchFatalUiErrors, useDefaultTerminalRenderer } from './perf';
import { taskEvidence, taskTheme } from './task-evidence';
import { environment, PERF_DIR, saveEvidence } from './perfEvidence';
import { apiCtx, seedWorkspace } from './seed';

// A fixed-size in-memory history, with the real event handlers, projection
// and UI. No prompts, external services, terminal commands or provider calls.
interface RuntimeMock {
  seed(row: Partial<RuntimeSession>): void;
  exchange(id: string, prompt: string, answer: string): void;
  stream(id: string, messageId: string, text: string, streaming?: boolean): void;
  say(id: string, text: string[]): void;
}
type Scope = Window & { __mockRuntime: RuntimeMock; burst?: number; stopBurst?: boolean };

test.use({ viewport: { width: 1440, height: 900 }, serviceWorkers: 'block' });

async function history(page: Page) {
  await taskTheme(page);
  await page.addInitScript(() => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_workspace', 'wsp_otto');
    localStorage.removeItem('otto_threads_v1');
  });
  await page.goto('/');
  await page.waitForFunction(() => !!(window as unknown as Scope).__mockRuntime?.seed);
  await page.evaluate(() => {
    const mock = (window as unknown as Scope).__mockRuntime;
    for (let s = 0; s < 100; s++) {
      const id = 'load-' + s;
      mock.seed({
        id, title: s === 0 ? 'Release notes' : s === 1 ? 'Check migrations' : 'Review module ' + s,
        status: 'working', provider: s % 2 ? 'codex' : 'claude',
        last_active_at: new Date(Date.UTC(2030, 0, 1) - s * 1000).toISOString(),
        parent_id: s === 1 || s === 2 ? 'load-' + (s - 1) : undefined,
      });
      for (let i = 1; i <= 500; i++) {
        mock.exchange(id, 'Inspect module ' + i, 'Report ' + i + ' for ' + id + '. All local checks completed.');
      }
    }
    location.hash = '#/threads/load-0';
  });
}

test('an active split keeps its draft and reading position through a burst and a missed sequence', async ({ page, browserName }, info) => {
  test.setTimeout(90_000);
  const fatal = watchFatalUiErrors(page);
  await history(page);
  const primary = page.getByTestId('runtime-thread-load-0');
  const secondary = page.getByTestId('runtime-thread-load-1');
  const scroll = primary.locator('.rt-scroll');
  const composer = primary.getByTestId('runtime-composer');
  await expect(primary.getByText('Report 500 for load-0.', { exact: false })).toBeVisible();
  await page.getByTestId('thread-family-fold-load-0').click();
  const child = page.getByTestId('thread-row-load-1');
  await child.hover();
  const splitStart = performance.now();
  await child.getByTestId('thread-split-load-1').click();
  await expect(secondary.getByText('Report 500 for load-1.', { exact: false })).toBeVisible();
  const splitMs = performance.now() - splitStart;
  const cdp = browserName === 'chromium' ? await page.context().newCDPSession(page) : null;
  const heap = async () => {
    if (!cdp) return null;
    await cdp.send('HeapProfiler.collectGarbage');
    return Math.round((await cdp.send('Runtime.getHeapUsage')).usedSize / 1024 / 1024);
  };
  const heapStart = await heap();

  await page.evaluate(() => {
    const scope = window as unknown as Scope;
    const update = () => {
      if (scope.stopBurst) return;
      const step = scope.burst = (scope.burst ?? 0) + 1;
      for (let i = 1; i < 100; i++) {
        const id = 'load-' + i;
        scope.__mockRuntime.stream(id, 'live-' + id, 'Reading module ' + step + ' in ' + id);
      }
      if (step < 600) requestAnimationFrame(update);
    };
    update();
  });
  await expect(secondary.getByText(/Reading module \d+ in load-1/)).toBeVisible();
  // Measure each input separately. rAF timestamps include the wait for a
  // frame, while the posted task also includes style, layout and paint.
  const samples = await composer.evaluateHandle(node => {
    const values: { frame: number; posted: number }[] = [];
    node.addEventListener('input', () => {
      const start = performance.now();
      requestAnimationFrame(() => {
        const frame = performance.now() - start;
        const channel = new MessageChannel();
        channel.port1.onmessage = () => {
          values.push({ frame, posted: performance.now() - start });
          channel.port1.close();
          channel.port2.close();
        };
        channel.port2.postMessage(0);
      });
    }, true);
    return values;
  });
  const draft = 'Keep this local release draft';
  await composer.pressSequentially(draft, { delay: 12 });
  await expect(composer).toHaveValue(draft);
  await expect.poll(async () => await samples.evaluate(values => values.length)).toBeGreaterThanOrEqual(draft.length);
  const inputs = await samples.jsonValue();
  const inputMs = dist(inputs.map(v => v.frame));
  const inputPostedMs = dist(inputs.map(v => v.posted));
  // Pair the wheel intent and movement in the same event turn. Native
  // WebKit can defer the first scroll until after the next render.
  await scroll.evaluate(el => {
    el.dispatchEvent(new WheelEvent('wheel', { deltaY: -130, bubbles: true }));
    el.scrollTop -= 130;
    el.dispatchEvent(new Event('scroll'));
  });
  await expect(scroll).toHaveAttribute('data-at-bottom', '0');
  const scrolling = await scrollFrameWork(page, '[data-testid="runtime-thread-load-0"] .rt-scroll', -40, 12);
  const scrollMs = dist(scrolling);
  await expect(scroll).toHaveAttribute('data-at-bottom', '0');
  const anchor = await scroll.evaluate(el => {
    const { top, bottom } = el.getBoundingClientRect();
    const row = Array.from(el.querySelectorAll<HTMLElement>('[data-rt-msg]')).find(n => {
      const rect = n.getBoundingClientRect();
      return rect.top > top + 50 && rect.bottom < bottom - 40;
    })!;
    return { id: row.dataset.rtMsg!, offset: row.getBoundingClientRect().top - top };
  });
  const search = page.getByTestId('threads-search');
  const searchStart = performance.now();
  await search.fill('Review module 98');
  const result = page.getByTestId('thread-row-load-98');
  await expect(result).toBeVisible();
  const searchMs = performance.now() - searchStart;
  await search.fill('');
  await composer.focus();

  // Seed missing events without dispatch, then use the app's online handler.
  // Deliver live events while it catches up and request a duplicate replay.
  await page.evaluate(() => {
    const mock = (window as unknown as Scope).__mockRuntime;
    for (let i = 0; i < 4; i++) mock.exchange('load-0', 'offline ' + i, 'Recovered item ' + i);
    window.dispatchEvent(new Event('online'));
    mock.say('load-0', ['Live item 1', 'Live item 2']);
    window.dispatchEvent(new Event('online'));
  });
  await expect(primary.getByTestId('runtime-new-pill')).toBeVisible();
  const offset = await scroll.locator('[data-rt-msg="' + anchor.id + '"]').evaluate(node =>
    node.getBoundingClientRect().top - node.closest('.rt-scroll')!.getBoundingClientRect().top);
  expect(Math.abs(anchor.offset - offset)).toBeLessThanOrEqual(2);
  await expect(composer).toHaveValue(draft);
  await taskEvidence(page, 'reading');
  await primary.getByTestId('runtime-new-pill').click();
  await expect(primary.getByText('Live item 2', { exact: true })).toBeVisible();
  const rounds = await page.evaluate(() => {
    const scope = window as unknown as Scope;
    scope.stopBurst = true;
    return scope.burst!;
  });
  await expect(secondary.getByText('Reading module ' + rounds + ' in load-1', { exact: true })).toBeVisible();
  const expected = ['Recovered item 0', 'Recovered item 1', 'Recovered item 2', 'Recovered item 3', 'Live item 1', 'Live item 2'];
  await expect(primary.locator('.rt-user').filter({ hasText: /offline [0-3]/ })).toHaveCount(4);
  await expect(primary.locator('.rt-assistant p').filter({ hasText: /^(Recovered|Live) item/ })).toHaveText(expected);
  await expect(composer).toHaveValue(draft);
  const mounted = await page.locator('[data-rt-msg]').count();
  const heapEnd = await heap();
  await cdp?.detach();
  const summary = { browserName, sessions: 100, messages: 100_000, events: rounds * 99,
    splitMs, inputMs, inputPostedMs, scrollMs, searchMs, anchorDrift: offset - anchor.offset, mounted, heapMiB: [heapStart, heapEnd] };
  console.log('THREAD_LOAD', JSON.stringify(summary));
  if (PERF_DIR) saveEvidence(info, 'threads', { env: await environment(page, info), component: 'threads', summary, inputs, scrolling });
  expect(rounds).toBeGreaterThan(5);
  expect(fatal).toEqual([]);
  await taskEvidence(page, 'recovered');
});

test('tiled terminals keep their output and restore the original renderer after zoom', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const fatal = watchFatalUiErrors(page);
  const ids: string[] = [];
  try {
    const workspace = await seedWorkspace(ctx, base, 'Rendering fixture');
    for (let n = 0; n < 2; n++) {
      const r = await ctx.post(base + '/api/v1/workspaces/' + workspace + '/sessions', { data: {
        kind: 'agent', provider: 'shell', title: 'Preview ' + n, cwd: '/tmp', meta: { origin: 'e2e' },
      } });
      expect(r.ok()).toBeTruthy();
      ids.push((await r.json()).id as string);
    }
    await taskTheme(page);
    await useDefaultTerminalRenderer(page);
    await page.addInitScript(w => {
      Object.assign(window, { __ottoTermProbe: [] });
      localStorage.setItem('otto_workspace', w);
      localStorage.setItem('otto_nav_all_ws', '0');
      localStorage.setItem('otto_firstrun_dismissed', '1');
    }, workspace);
    type Probe = { sessionId(): string; renderer(): string; text(): string; disposed: boolean };
    const read = () => page.evaluate(() => (window as unknown as { __ottoTermProbe: Probe[] }).__ottoTermProbe
      .filter(p => !p.disposed).map(p => ({ id: p.sessionId(), renderer: p.renderer(), text: p.text() })));
    await page.goto('/#/agents/' + ids[0]);
    await expect.poll(async () => (await read()).map(r => r.id)).toEqual([ids[0]]);
    const original = (await read())[0].renderer;
    await page.getByTestId('agents-view-tiles').click();
    await expect(page.locator('[data-tile-id]')).toHaveCount(2);
    await expect.poll(async () => (await read()).length).toBe(2);
    for (const id of ids) {
      const response = await ctx.post(base + '/api/v1/sessions/' + id + '/input', {
        data: { text: "printf 'preview-%s\\n' intact", submit: true },
      });
      expect(response.ok()).toBeTruthy();
    }
    await expect.poll(async () => (await read()).filter(r => r.text.includes('preview-intact')).length).toBe(2);
    const tiled = (await read()).map(r => r.renderer);
    await taskEvidence(page, 'tiled');
    const tile = page.locator('[data-tile-id="' + ids[0] + '"]');
    // A tile's header shows its zoom button to the pointer (or the keyboard).
    await tile.locator('.pane-head').hover();
    const zoom = tile.locator('button[title="Zoom in on this session"]');
    if (await zoom.isVisible()) await zoom.click();
    else {
      await tile.locator('button[title="More…"]').click();
      await page.getByRole('menuitem', { name: 'Zoom in on this session' }).click();
    }
    await expect.poll(async () => (await read()).map(r => r.renderer)).toEqual([original]);
    await expect.poll(async () => (await read())[0]?.text).toContain('preview-intact');
    console.log('RENDERERS', JSON.stringify({ original, tiled, zoom: (await read())[0].renderer }));
    expect(fatal).toEqual([]);
    await taskEvidence(page, 'zoom');
  } finally {
    await ctx.dispose();
  }
});
