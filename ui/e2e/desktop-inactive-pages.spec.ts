import { test, expect } from '@playwright/test';
import { apiCtx, seedShellSession } from './seed';
import { mockDbRoutes, seedMockDbConnection } from './db-mock';
import { offlineReview, navigate } from './offlineReviewFixture';

test.use({ serviceWorkers: 'block' });

type Counts = { intervals: number; editors: number; subscriptions: number };
declare global {
  interface Window {
    observeReviewEditors(): void;
    reviewResources(): Promise<Counts>;
  }
}

test('inactive pages stay bounded through ten file, stream and database round trips', async ({ page, browserName }, info) => {
  test.skip(browserName !== 'chromium', 'CDP heap counters');
  test.setTimeout(120_000);
  const project = await offlineReview(page);
  const name = 'Review database';
  const { ctx, base } = await apiCtx();
  const shell = await seedShellSession(ctx, base, project.workspace);
  const db = await seedMockDbConnection(ctx, base, project.workspace, name);
  await mockDbRoutes(page, db);
  await page.setViewportSize({ width: 1440, height: 900 });
  const cdp = await page.context().newCDPSession(page);
  let streams = 0;
  page.on('websocket', (ws) => {
    if (!ws.url().includes('/ws/term/' + shell)) return;
    streams++;
    ws.once('close', () => { streams--; });
  });
  // Keep no DOM nodes alive in the probe. Track both active intervals
  // and actual listeners in Otto's event fanout, even on hidden pages.
  await page.addInitScript(() => {
    const ids = new Set<number>();
    window.setInterval = new Proxy(window.setInterval, {
      apply(target, self, args) {
        const id = Reflect.apply(target, self, args);
        ids.add(id);
        return id;
      },
    });
    for (const key of ['clearTimeout', 'clearInterval'] as const) {
      window[key] = new Proxy(window[key], {
        apply(target, self, args) {
          ids.delete(args[0]);
          return Reflect.apply(target, self, args);
        },
      });
    }
    const seen = new WeakSet<Element>();
    const refs = new Set<WeakRef<Element>>();
    window.observeReviewEditors = () => {
      for (const editor of document.querySelectorAll('.cm-editor')) {
        if (seen.has(editor)) continue;
        seen.add(editor);
        refs.add(new WeakRef(editor));
      }
    };
    window.reviewResources = async () => {
      const path = '/src/lib/live.ts';
      const { appLive } = await import(/* @vite-ignore */ path);
      const listeners: Set<unknown>[] = [...appLive.byType.values(), appLive.resyncFns, appLive.connFns];
      for (const ref of refs) if (!ref.deref()) refs.delete(ref);
      return {
        subscriptions: listeners.reduce((count, set) => count + set.size, 0),
        editors: refs.size, intervals: ids.size,
      };
    };
  });
  const editor = page.locator('.ide-editor-area .cm-content').first();
  const query = page.locator('.query-editor .cm-content').first();
  const ide = 'ide?' + new URLSearchParams({ root: project.root, file: project.path });
  const thread = 'threads/' + project.thread;
  await page.goto('/#/' + thread);
  const composer = page.getByTestId('runtime-composer');
  const settle = async () => {
    await expect(composer).toBeVisible();
    await page.evaluate(() => new Promise<void>((done) =>
      requestAnimationFrame(() => requestAnimationFrame(() => done()))));
    await cdp.send('HeapProfiler.collectGarbage');
    const counts = await page.evaluate(() => window.reviewResources());
    const { usedSize } = await cdp.send('Runtime.getHeapUsage');
    return { ...counts, streams, heap: usedSize };
  };
  await expect(composer).toBeVisible();
  const cycle = async (first = false) => {
    await navigate(page, ide);
    await expect(editor).toContainText(project.text);
    await page.evaluate(() => window.observeReviewEditors());
    await navigate(page, 'agents/' + shell);
    await expect(page.locator('.term-host .xterm-screen')).toBeVisible();
    await expect.poll(() => streams).toBe(1);
    await navigate(page, 'database');
    if (first) await page.locator('.conn-list .tr-title', { hasText: name }).first().dblclick();
    await expect(query).toBeVisible();
    await page.evaluate(() => window.observeReviewEditors());
    await navigate(page, thread);
    return settle();
  };
  const warm = await cycle(true);
  const rounds = [];
  for (let i = 0; i < 10; i++) rounds.push(await cycle());
  await navigate(page, 'database');
  await page.getByRole('button', { name: 'Close connection tab ' + name }).click();
  await expect(query).toBeHidden();
  await navigate(page, ide);
  await expect(editor).toContainText(project.text);
  await page.getByRole('button', { name: 'Close ' + project.file }).click();
  await expect(editor).toBeHidden();
  await navigate(page, thread);
  await expect(composer).toBeVisible();
  try {
    // Closing the disposable session must release the parked PTY as well.
    expect((await ctx.delete(base + '/api/v1/sessions/' + shell)).ok()).toBeTruthy();
    await expect.poll(() => streams).toBe(0);
  } finally { await ctx.dispose(); }
  const closed = await settle();
  await info.attach('resource counts', { body: JSON.stringify({ warm, rounds, closed }, null, 2), contentType: 'application/json' });
  expect(warm.subscriptions).toBeGreaterThan(0);
  for (const key of ['intervals', 'subscriptions', 'editors', 'streams'] as const) {
    const samples = [warm, ...rounds].map((row) => row[key]);
    expect(samples.slice(1).every((count, i) => count > samples[i]), key).toBe(false);
    expect(Math.max(...samples, closed[key]), key).toBeLessThanOrEqual(warm[key] + (key === 'streams' ? 0 : 2));
  }
  // V8 compiles additional code on repeat visits. Allow 20% plus 4 MiB
  // for those caches; compare collected heaps on the same foreground page.
  expect(closed.heap).toBeLessThan(warm.heap * 1.20 + 4 * 1024 * 1024);
});
