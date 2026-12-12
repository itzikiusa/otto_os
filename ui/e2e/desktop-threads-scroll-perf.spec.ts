import { test, expect } from '@playwright/test';

interface RuntimeMock {
  seed(row: { id: string; title: string }): void;
  exchange(id: string, prompt: string, answer: string): void;
  stream(id: string, messageId: string, text: string): void;
}

test.use({ viewport: { width: 1440, height: 900 } });

test.beforeEach(async ({ page }) => {
  await page.addInitScript(() => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_workspace', 'wsp_otto');
    localStorage.removeItem('otto_threads_v1');
  });
  await page.goto('/');
  await page.waitForFunction(() => !!(window as unknown as { __mockRuntime?: RuntimeMock }).__mockRuntime?.seed);
  await page.evaluate(() => {
    const mock = (window as unknown as { __mockRuntime: RuntimeMock }).__mockRuntime;
    mock.seed({ id: 'rt_jitter', title: 'Reading while streaming' });
    for (let i = 1; i <= 8; i++) {
      mock.exchange('rt_jitter', 'Question ' + i, 'Answer ' + i + '. ' + 'Reading through the answer at my own pace. '.repeat(24));
    }
    location.hash = '#/threads/rt_jitter';
  });
});

test('the first small wheel up never reverses when earlier content resizes and the agent streams', async ({ page }) => {
  const thread = page.getByTestId('runtime-thread-rt_jitter');
  const scroller = thread.locator('.rt-scroll');
  await expect(scroller.locator('.rt-assistant')).toHaveCount(8);
  const gap = () => scroller.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop);
  await expect.poll(gap).toBeLessThan(1);
  await scroller.hover();
  // Measure screen position, not scrollTop. The latter MUST change to compensate
  // when an image above the viewport finishes laying out.
  const trace = await scroller.evaluateHandle(el => {
    const rows = el.querySelectorAll<HTMLElement>('.rt-assistant');
    const line = rows[7];
    const ys: number[] = [];
    let frame: number;
    function sample() {
      ys.push(line.getBoundingClientRect().top);
      frame = requestAnimationFrame(sample);
    }
    sample();
    return {
      async reflow() {
        // Mutate after sampling so ResizeObserver runs before the next sample.
        await new Promise(requestAnimationFrame);
        rows[4].style.paddingBlockStart = '34px';
        await new Promise(requestAnimationFrame);
        await new Promise(requestAnimationFrame);
      },
      async finish() {
        await new Promise(requestAnimationFrame);
        await new Promise(requestAnimationFrame);
        cancelAnimationFrame(frame);
        return ys;
      },
    };
  });
  await page.mouse.wheel(0, -12);
  await expect(scroller).toHaveAttribute('data-at-bottom', '0');
  await trace.evaluate(t => t.reflow());
  await page.evaluate(() => (window as unknown as { __mockRuntime: RuntimeMock }).__mockRuntime.stream('rt_jitter', 'tail', 'New words from the agent.'));
  await expect(scroller.getByText('New words from the agent.')).toBeAttached();
  const ys = await trace.evaluate(t => t.finish());
  const backward = ys.slice(1).map((y, i) => ys[i] - y);
  expect(Math.max(...backward), 'line y per frame: ' + ys.join(', ')).toBeLessThanOrEqual(1);
  expect(ys.at(-1)! - ys[0]).toBeCloseTo(12, 0);
  await page.mouse.wheel(0, -67);
  await expect.poll(gap).toBeGreaterThan(100);
  await thread.getByTestId('runtime-new-pill').click();
  await expect.poll(gap).toBeLessThan(1);
  await expect(scroller).toHaveAttribute('data-at-bottom', '1');
});

for (const touch of [false, true]) {
  test.describe(touch ? 'phone touchmove' : 'desktop wheel', () => {
    if (touch) test.use({ viewport: { width: 390, height: 844 }, hasTouch: true });
    test('a queued bottom pin yields before the browser reports the scroll', async ({ page }) => {
      const scroller = page.getByTestId('runtime-thread-rt_jitter').locator('.rt-scroll');
      await expect(scroller.locator('.rt-assistant')).toHaveCount(8);
      await expect.poll(() => scroller.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop)).toBeLessThan(1);
      const delta = await scroller.evaluate(async (el, touch) => {
        const frame = () => new Promise(requestAnimationFrame);
        await frame();
        const start = el.scrollTop;
        // The observer schedules a pin for the next frame. Deliver the gesture
        // immediately before that pin, with the scroll event still outstanding.
        el.querySelectorAll<HTMLElement>('.rt-assistant')[7].style.paddingBlockEnd = '50px';
        await frame();
        el.dispatchEvent(touch
          ? Object.assign(new Event('touchmove', { bubbles: true }), { touches: [{ clientX: 195, clientY: 350 }] })
          : new WheelEvent('wheel', { deltaY: -12, bubbles: true }));
        el.scrollTop -= 12;
        await frame();
        await frame();
        return el.scrollTop - start;
      }, touch);
      expect(delta).toBe(-12);
      await expect(scroller).toHaveAttribute('data-at-bottom', '0');
    });
  });
}
