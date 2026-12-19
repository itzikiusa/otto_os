import { test, expect, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { at, mockThread } from './threadsReadingFixture';

test.use({ serviceWorkers: 'block' });

const id = 'rt_history_scale';
async function fixture(page: Page, total: number, options: {
  commands?: boolean; failures?: number; delay?: { cursor: number; wait: Promise<void> };
} = {}) {
  const { commands, failures = 0, delay } = options;
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Paged history');
  await ctx.dispose();
  await mockThread(page, workspace, id, [], []);
  const reads: number[] = [];
  await page.route('**/api/v1/runtime-sessions/' + id + '/events**', async route => {
    const params = new URL(route.request().url()).searchParams;
    if (Number(params.get('after_sequence')) >= 3) {
      await route.fulfill({ json: { kind: 'events', events: [], last_sequence: 3 } });
      return;
    }
    const end = Number(params.get('before_turn_ordinal')) || total + 1;
    const count = commands && end === total + 1 ? 1 : Number(params.get('limit_turns') || params.get('tail_turns'));
    const from = Math.max(1, end - count);
    if (end <= total) {
      reads.push(end);
      if (delay && end === delay.cursor) await delay.wait;
      if (reads.length <= failures) {
        // Avoid the automatic daemon warm-up retries for a 503. This
        // fixture verifies a manual retry of the same bounded cursor.
        await route.fulfill({ status: 429, json: { code: 'rate_limited', message: 'Try again later' } });
        return;
      }
    }
    const turns = [], items = [];
    for (let n = from; n < end; n++) {
      const common = { status: 'completed', started_at: at(0), completed_at: at(1) };
      const turn_id = 't' + n;
      turns.push({ ...common, id: turn_id, ordinal: n, origin: 'user' });
      const row = { ...common, turn_id, title: null, updated_at: at(1) };
      items.push({ ...row, id: 'u' + n, ordinal: n * 3, type: 'user_message', text: 'Question ' + n });
      if (commands && n === total) items.push({ ...row, id: 'cmd', ordinal: n * 3 + 1, type: 'command_execution',
        input: 'cat log', output: Array.from({ length: 120 }, (_, i) => 'Line ' + i).join('\n'), exit_code: 0 });
      items.push({ ...row, id: 'a' + n, ordinal: n * 3 + 2, type: 'assistant_message', message_id: 'm' + n,
        text: 'Answer ' + n + '. ' + 'A line in the conversation. '.repeat(n % 8), streaming: false });
    }
    await route.fulfill({ json: { kind: 'snapshot', snapshot_sequence: 3, snapshot: {
      provider_session: { status: 'ready', cwd: '/tmp/harbor', model: null, updated_at: at(1), last_error: null },
      turns, turn_items: items, runtime_requests: [], plans: [], has_older: from > 1,
      oldest_turn_ordinal: from, older_turns: from - 1,
    } } });
  });
  await page.goto('/#/threads/' + id);
  const thread = page.getByTestId('runtime-thread-' + id);
  await expect(thread.locator('[data-rt-msg="a' + total + '"]')).toBeInViewport();
  return { thread, reads };
}

test('scrolling inside command output never requests history', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 1100 });
  const { thread, reads } = await fixture(page, 80, { commands: true });
  const summary = thread.locator('details.rf > summary');
  if (await summary.count()) await summary.first().click();
  const row = thread.getByTestId('runtime-item-cmd');
  await row.locator('button.rw-line').click();
  const output = row.locator('.rw-pre');
  await output.evaluate(el => { el.scrollTop = 600; });
  await output.hover();
  await page.mouse.wheel(0, -90);
  await expect.poll(() => output.evaluate(el => el.scrollTop)).toBeLessThan(600);
  const scroller = thread.locator('.rt-scroll');
  await expect(scroller).toHaveAttribute('data-at-bottom', '1');
  expect(reads).toHaveLength(0);
  // Exercise a second inner wheel while the outer timeline is itself
  // scrollable and already inside the 240px history trigger band.
  const before = await output.evaluate(el => el.scrollTop);
  await scroller.evaluate(el => {
    const content = el.querySelector<HTMLElement>('[data-runtime-stream]')!;
    el.style.maxBlockSize = (content.offsetHeight - 100) + 'px';
    el.scrollTop = 100;
  });
  const top = () => scroller.evaluate(el => el.scrollTop);
  await expect.poll(top).toBe(100);
  await output.hover();
  await page.mouse.wheel(0, -60);
  await expect.poll(() => output.evaluate(el => el.scrollTop)).toBeLessThan(before);
  expect(await top()).toBe(100);
  expect(reads).toHaveLength(0);
  const box = (await scroller.boundingBox())!;
  await page.mouse.move(box.x + 48, box.y + box.height / 2);
  await page.mouse.wheel(0, -60);
  await expect(thread.locator('[data-rt-msg="u79"]')).toBeAttached();
  expect(reads).toEqual([80]);
});

for (const width of [390, 1440]) {
  test('1,000 turns stay bounded through earlier and newer pages at width ' + width, async ({ page }) => {
    test.setTimeout(120_000);
    await page.setViewportSize({ width, height: 860 });
    const resizeErrors: string[] = [];
    page.on('pageerror', e => { if (e.message.includes('ResizeObserver loop')) resizeErrors.push(e.message); });
    const { thread, reads } = await fixture(page, 1000);
    const scroller = thread.locator('.rt-scroll');
    const trace = await scroller.evaluate(async el => {
      const frame = () => new Promise(requestAnimationFrame);
      const head = () => el.querySelector<HTMLElement>('[data-rt-msg]')!;
      const seen = new Set<string>();
      let maxRows = 0;
      let maxShift = 0;
      const record = () => {
        const rows = el.querySelectorAll<HTMLElement>('[data-rt-msg]');
        maxRows = Math.max(maxRows, rows.length);
        if (maxRows > 200) throw new Error('Mounted ' + maxRows + ' rows');
        for (const row of rows) seen.add(row.dataset.rtMsg!);
      };
      const settle = async (first: HTMLElement, retained: HTMLElement) => {
        const top = retained.getBoundingClientRect().top;
        let stable = 0;
        for (let f = 0; f < 240 && stable < 4; f++) {
          await frame();
          const shift = Math.abs(retained.getBoundingClientRect().top - top);
          maxShift = Math.max(maxShift, shift);
          if (!retained.isConnected || shift > 4) throw new Error('Row ' + retained.dataset.rtMsg + ' shifted ' + shift + ' px in frame ' + f);
          if (head() !== first) stable++;
        }
        if (head() === first) throw new Error('Failed to page from ' + first.dataset.rtMsg);
      };
      await frame();
      await frame();
      for (let pages = 0; pages < 125; pages++) {
        record();
        const first = head();
        if (first.dataset.rtMsg === 'u1') break;
        el.dispatchEvent(new WheelEvent('wheel', { deltaY: -10 }));
        el.scrollTop = 40;
        await settle(first, first);
      }
      const oldest = head().dataset.rtMsg;
      for (let pages = 0; pages < 30 && el.querySelector('.rt-newer'); pages++) {
        const first = head();
        el.dispatchEvent(new WheelEvent('wheel', { deltaY: 12 }));
        el.scrollTop = el.scrollHeight - el.clientHeight - 50;
        const box = el.getBoundingClientRect();
        const retained = Array.from(el.querySelectorAll<HTMLElement>('[data-rt-msg]')).findLast(row => {
          const rect = row.getBoundingClientRect();
          return rect.top >= box.top && rect.bottom <= box.bottom;
        });
        if (!retained) throw new Error('Expected a visible message above Show newer');
        await settle(first, retained);
        record();
      }
      return { oldest, seen: seen.size, maxRows, maxShift };
    });
    expect(resizeErrors).toEqual([]);
    expect(trace.oldest).toBe('u1');
    expect(trace.seen).toBe(2000);
    expect(trace.maxRows).toBeLessThanOrEqual(200);
    expect(trace.maxShift).toBeLessThanOrEqual(4);
    expect(new Set(reads).size).toBe(reads.length);
    await expect(thread.locator('.rt-newer')).toHaveCount(0);
    await expect(thread.locator('[data-rt-msg="a1000"]')).toBeAttached();
    await thread.getByTestId('runtime-new-pill').click();
    await expect(scroller).toHaveAttribute('data-at-bottom', '1');
    await expect(thread.locator('[data-rt-msg="a1000"]')).toBeInViewport();
  });
}

test('two failed pages retry the same cursor and restore the bounded reading window', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 860 });
  const { thread, reads } = await fixture(page, 1000, { failures: 2 });
  const rows = thread.locator('[data-rt-msg]');
  const scroller = thread.locator('.rt-scroll');
  await expect(rows).toHaveCount(24);
  await scroller.evaluate(el => {
    el.dispatchEvent(new WheelEvent('wheel', { deltaY: -10 }));
    el.scrollTop = 40;
  });
  const retry = thread.locator('.rt-older').getByRole('button', { name: /retry/i });
  for (let n = 1; n <= 2; n++) {
    await expect.poll(() => reads.length).toBe(n);
    await expect(retry).toBeEnabled();
    await expect(rows).toHaveCount(24);
    await retry.click();
  }
  await expect(rows).toHaveCount(48);
  expect(reads).toEqual([989, 989, 989]);
  await expect(thread.locator('[data-rt-msg="u989"]')).toBeInViewport();
  await thread.getByTestId('runtime-new-pill').click();
  await expect(thread.locator('[data-rt-msg="a1000"]')).toBeInViewport();
});

test('jumping to live cancels a delayed earlier page without leaving holes or shifting the last message', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 860 });
  let release!: () => void;
  const wait = new Promise<void>(resolve => { release = resolve; });
  const { thread, reads } = await fixture(page, 60, { delay: { cursor: 25, wait } });
  const scroller = thread.locator('.rt-scroll');
  const rows = thread.locator('[data-rt-msg]');
  const pageUp = async () => {
    await scroller.evaluate(el => {
      el.dispatchEvent(new WheelEvent('wheel', { deltaY: -10 }));
      el.scrollTop = 40;
    });
  };
  await expect(rows).toHaveCount(24);
  for (const count of [48, 72]) {
    await pageUp();
    await expect(rows).toHaveCount(count);
  }
  await pageUp();
  await expect.poll(() => reads).toEqual([49, 37, 25]);
  try {
    await thread.getByTestId('runtime-new-pill').click();
    await expect(rows).toHaveCount(48);
  } finally {
    release();
  }
  await expect(scroller).toHaveAttribute('data-at-bottom', '1');
  await expect(thread.locator('[data-rt-msg="a60"]')).toBeInViewport();
  for (const count of [72, 96, 120]) {
    await pageUp();
    await expect(rows).toHaveCount(count);
  }
  expect(reads).toEqual([49, 37, 25, 37, 25, 13]);
  expect(await rows.evaluateAll(els => els.map(el => el.getAttribute('data-rt-msg'))))
    .toEqual(Array.from({ length: 60 }, (_, i) => ['u' + (i + 1), 'a' + (i + 1)]).flat());
});

test('Jump in Working keeps a saved Reading line beyond the live tail', async ({ page }) => {
  await page.setViewportSize({ width: 1680, height: 920 });
  const { thread } = await fixture(page, 180);
  const toggle = async (reading: boolean) => {
    await page.getByTestId('threads-thread-menu').click();
    await page.locator('.ctx-menu').first().getByRole('menuitem', { name: 'View', exact: true }).click();
    await page.locator('.ctx-submenu').getByRole('menuitemcheckbox', { name: reading ? 'Reading layout' : 'Leave reading layout' }).click();
    await expect(page.locator('.tc-canvas.reading')).toHaveCount(reading ? 1 : 0);
  };
  const scroll = thread.locator('.rt-scroll');
  const up = () => scroll.evaluate(el => {
    el.dispatchEvent(new WheelEvent('wheel', { deltaY: -10 }));
    el.scrollTop = 40;
  });
  await up();
  await expect(thread.locator('[data-rt-msg="u101"]')).toBeAttached();
  await toggle(true);
  await up();
  await expect(thread.locator('[data-rt-msg="u61"]')).toBeAttached();
  const saved = thread.locator('[data-rt-msg="u74"]');
  await saved.evaluate(el => el.scrollIntoView({ block: 'center' }));
  await expect(saved).toBeInViewport();
  const top = await saved.evaluate(el => el.getBoundingClientRect().top);
  await toggle(false);
  await thread.getByTestId('runtime-new-pill').click();
  await expect(thread.locator('[data-rt-msg="a180"]')).toBeInViewport();
  await toggle(true);
  await expect(saved).toBeInViewport();
  await expect.poll(async () => Math.abs((await saved.evaluate(el => el.getBoundingClientRect().top)) - top)).toBeLessThanOrEqual(4);
});
