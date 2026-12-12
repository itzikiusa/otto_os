import { expect, test } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { seedLongChat, writeChat } from './long-chat-fixture';

test.use({ serviceWorkers: 'block' });
for (const surface of ['agents', 'threads']) {
  test(`${surface} chat never reverses the first small upward wheel during tail growth`, async ({ page }) => {
    const { ctx, base } = await apiCtx();
    const ws = await seedWorkspace(ctx, base);
    const chat = writeChat();
    let id: string;
    if (surface === 'agents') id = await seedLongChat(ctx, base, ws, chat);
    else {
      const r = await ctx.post(`${base}/api/v1/workspaces/${ws}/sessions`, {
        data: {
          kind: 'agent', provider: 'shell', title: 'Legacy chat', cwd: chat.dir,
          meta: { origin: 'e2e', surface: 'threads', nested_provider: 'claude', e2e_transcript_path: chat.path },
        },
      });
      expect(r.ok(), await r.text()).toBeTruthy();
      id = (await r.json()).id;
    }
    await ctx.dispose();
    await page.addInitScript(({ ws, id }) => {
      localStorage.setItem('otto_workspace', ws);
      localStorage.setItem('otto_firstrun_dismissed', '1');
      localStorage.setItem('otto_nav_all_ws', '0');
      localStorage.setItem('otto_view_mode', 'tabs');
      localStorage.setItem(`otto_pane_view:${id}`, 'chat');
    }, { ws, id });
    await page.goto(`/#/${surface}/${id}`);
    const list = page.locator('.conv-list').first();
    await expect.poll(() => list.locator('article.turn').count(), { timeout: 15_000 }).toBeGreaterThan(15);
    const bottomGap = () => list.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop);
    await expect.poll(bottomGap).toBeLessThanOrEqual(1);

    const offsets = await list.evaluate(async el => {
      const rows = el.querySelectorAll('article.turn');
      const row = rows[rows.length - 2];
      const y = () => row.getBoundingClientRect().top - el.getBoundingClientRect().top;
      const frame = () => new Promise<void>(r => requestAnimationFrame(() => r()));
      const tail = document.createElement('div');
      el.querySelector('.conv-col')!.append(tail);
      // Let the mount pin and the corresponding scroll event finish.
      for (let i = 0; i < 5; i++) await frame();
      const before = y();
      tail.style.height = '20px';
      // ResizeObserver queues a bottom pin for the next paint. Deliver the
      // wheel and its native displacement before that paint's scroll event.
      await frame();
      el.dispatchEvent(new WheelEvent('wheel', { deltaY: -8 }));
      el.scrollTop -= 8;
      const sample = async () => {
        const frames = [y() - before];
        for (let i = 0; i < 5; i++) {
          await frame();
          frames.push(y() - before);
        }
        return frames;
      };
      const first = await sample();
      // A subsequent wheel can coincide with another live resize. Do not
      // restore the previous reading anchor over the new displacement.
      tail.style.height = '40px';
      el.dispatchEvent(new WheelEvent('wheel', { deltaY: -8 }));
      el.scrollTop -= 8;
      return { first, second: await sample() };
    });
    for (const y of offsets.first) expect(y, JSON.stringify(offsets)).toBeCloseTo(8, 0);
    for (const y of offsets.second) expect(y, JSON.stringify(offsets)).toBeCloseTo(16, 0);
    await expect(page.locator('.new-pill')).toBeVisible();
    await page.locator('.new-pill').click();
    await expect.poll(bottomGap).toBeLessThanOrEqual(1);
    // A new update should follow again until the next native wheel.
    await list.locator('.conv-col').evaluate(col => {
      const tail = document.createElement('div');
      tail.style.height = '44px';
      col.append(tail);
    });
    await expect.poll(bottomGap).toBeLessThanOrEqual(1);
    await list.hover();
    await page.mouse.wheel(0, -8);
    await expect.poll(bottomGap).toBeGreaterThan(1);
    await expect(page.locator('.new-pill')).toBeVisible();
  });
}
