import { appendFileSync } from 'node:fs';
import { test, expect, type Locator } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { LONG_SID, seedLongChat, writeChat } from './long-chat-fixture';
import { ITEMS, TURNS, longThread, mockThread } from './threadsReadingFixture';

test.use({ serviceWorkers: 'block' });

// Follow the same text, even when the scroller's origin and size change.
async function offset(row: Locator): Promise<number> {
  return row.evaluate(async (node) => {
    await new Promise<void>((done) => requestAnimationFrame(() => requestAnimationFrame(() => done())));
    const el = node.closest('.rt-scroll,.conv-list')!;
    return node.getBoundingClientRect().top - el.getBoundingClientRect().top;
  });
}

async function readAt(row: Locator): Promise<number> {
  // Safari disabled native scroll anchoring. Reposition once the chosen row
  // has a real height (content-visibility uses estimates outside the viewport).
  await expect(async () => {
    await row.evaluate((node) => {
      const el = node.closest('.rt-scroll,.conv-list')!;
      el.dispatchEvent(new Event('touchstart'));
      el.dispatchEvent(new Event('touchmove'));
      el.scrollTop += node.getBoundingClientRect().top - el.getBoundingClientRect().top + 6;
    });
    expect(Math.abs((await offset(row)) + 6)).toBeLessThanOrEqual(2);
  }).toPass({ timeout: 5000 });
  return offset(row);
}

test('Threads keeps a visible answer anchored through delayed media, reflow and the keyboard', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const wsId = await seedWorkspace(ctx, base);
  await ctx.dispose();
  const { items, turns } = longThread(10);
  await mockThread(page, wsId, 'position', items, turns);
  await page.goto('/#/threads/position');
  const list = page.locator('.rt-scroll');
  await expect(list.getByText('Answer 10.')).toBeVisible({ timeout: 30_000 });
  await expect.poll(() => list.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop)).toBeLessThanOrEqual(1);
  const heightBeforePill = await list.evaluate(el => el.clientHeight);
  const answer = list.locator('[data-rt-msg="a7"]');
  const y = await readAt(answer);
  await expect(list).toHaveAttribute('data-at-bottom', '0');
  await expect(page.getByTestId('runtime-new-pill')).toBeVisible();
  expect(await list.evaluate(el => el.clientHeight), 'Jump to latest keeps the reader height').toBe(heightBeforePill);
  await list.locator('[data-rt-msg="u7"]').evaluate((el) => {
    const image = document.createElement('img');
    image.width = 100; image.height = 164;
    image.style.display = 'block';
    el.append(image);
  });
  expect(Math.abs((await offset(answer)) - y), 'late image').toBeLessThanOrEqual(2);
  const { width, height } = page.viewportSize()!;
  await page.setViewportSize({ width: width - 48, height });
  expect(Math.abs((await offset(answer)) - y), 'narrower pane').toBeLessThanOrEqual(2);
  await page.getByTestId('runtime-composer').tap();
  await page.setViewportSize({ width: width - 48, height: Math.round(height * .65) });
  expect(Math.abs((await offset(answer)) - y), 'keyboard').toBeLessThanOrEqual(2);
  await page.getByTestId('runtime-new-pill').tap();
  await expect.poll(() => list.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop)).toBeLessThanOrEqual(1);
});

test('Agents chat retains the selected turn while typing shrinks and grows the mounted window', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const wsId = await seedWorkspace(ctx, base);
  const chat = writeChat();
  const extra = [
    { type: 'assistant', message: { role: 'assistant', content: [{ type: 'tool_use', id: 'read', name: 'Read', input: { file_path: 'demo.ts' } }] } },
    { type: 'user', message: { role: 'user', content: [{ type: 'tool_result', tool_use_id: 'read', content: 'ok' }] } },
    { type: 'user', message: { role: 'user', content: 'Another prompt' } },
  ];
  appendFileSync(chat.path, extra.map((row, i) => JSON.stringify({ ...row, uuid: 'extra-' + i, sessionId: LONG_SID,
    cwd: chat.dir, timestamp: new Date(Date.UTC(2026, 10, 1, 1, 0, i)).toISOString() })).join('\n') + '\n');
  const id = await seedLongChat(ctx, base, wsId, chat);
  await ctx.dispose();
  await page.addInitScript(({ id, wsId }) => {
    localStorage.setItem('otto_workspace', wsId);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_nav_all_ws', '0');
    localStorage.setItem('otto_view_mode', 'tabs');
    localStorage.setItem(`otto_pane_view:${id}`, 'chat');
  }, { id, wsId });
  await page.goto(`/#/agents/${id}`);
  const pane = page.locator(`[data-pane-key][data-session="${id}"]`).first();
  const list = pane.locator('.conv-list');
  await expect.poll(() => list.locator('article.turn').count(), { timeout: 30_000 }).toBeGreaterThan(20);
  // The first paint mounts twelve turns and then expands to one viewport
  // window. Wait for its initial bottom pin before tapping the last reply.
  await expect.poll(() => list.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop)).toBeLessThanOrEqual(1);
  const fold = list.locator('[data-fold-toggle]').last();
  await fold.evaluate(el => {
    const list = el.closest('.conv-list')!;
    list.dispatchEvent(new Event('touchstart'));
    el.scrollIntoView({ block: 'center' });
  });
  await expect(fold).toBeInViewport();
  await fold.tap();
  await expect(fold).toHaveAttribute('aria-expanded', 'true');
  const answer = list.locator('article.turn').filter({ hasText: 'Step 33 is fixed.' });
  const y = await readAt(answer);
  await expect(pane.locator('.new-pill')).toBeVisible();
  const full = page.viewportSize()!;
  await pane.getByRole('textbox', { name: /^Message/ }).tap();
  await page.setViewportSize({ width: full.width, height: Math.round(full.height * .55) });
  await expect(page.locator('html')).toHaveAttribute('data-kb', 'open');
  expect(await list.evaluate(el => el.clientHeight), 'keyboard leaves room for the conversation').toBeGreaterThanOrEqual(44);
  await expect(answer).toBeInViewport();
  await page.keyboard.type('draft text');
  await expect(pane.getByRole('textbox', { name: /^Message/ })).toHaveValue('draft text');
  expect(Math.abs((await offset(answer)) - y), 'keyboard opened').toBeLessThanOrEqual(2);
  await page.setViewportSize(full);
  expect(Math.abs((await offset(answer)) - y), 'keyboard closed').toBeLessThanOrEqual(2);
  await page.evaluate(() => { location.hash = '#/settings/threads'; });
  await expect(page.getByTestId('settings-threads')).toBeVisible();
  await page.evaluate(id => { location.hash = '#/agents/' + id; }, id);
  await expect(answer).toBeVisible();
  expect(Math.abs((await offset(answer)) - y), 'chat reopened').toBeLessThanOrEqual(2);
  await expect(fold).toHaveAttribute('aria-expanded', 'true');
  await pane.locator('.new-pill').tap();
  await expect.poll(() => list.evaluate(el => el.scrollHeight - el.clientHeight - el.scrollTop)).toBeLessThanOrEqual(1);
});

test('the same wrapped code line survives resizing and leaving Threads', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const wsId = await seedWorkspace(ctx, base);
  await ctx.dispose();
  const { items, turns } = longThread(10);
  const text = Array.from({ length: 84 }, (_, i) =>
    `const row${i} = "${'שלום hello مرحبا 👩🏽‍💻 '.repeat(3)}";`);
  const row = items.find(it => (it as { id: string }).id === 'a7') as { text: string };
  row.text = ['A long example', '', '```ts', ...text, '```'].join('\n');
  await mockThread(page, wsId, 'code-position', items, turns);
  await page.goto('/#/threads/code-position');
  const list = page.locator('.rt-scroll');
  const code = list.locator('[data-rt-msg="a7"] .code-block');
  const wrap = code.locator('[data-code-act="wrap"]');
  await expect(code).toBeVisible({ timeout: 30_000 });
  await readAt(code);
  await expect(list).toHaveAttribute('data-at-bottom', '0');
  await code.locator('.code-more').tap();
  await expect(code).toHaveClass(/expanded/);
  if ((await wrap.getAttribute('aria-pressed')) !== 'true') await wrap.tap();
  await expect(wrap).toHaveAttribute('aria-pressed', 'true');
  const line = code.locator('.cl').nth(43);
  const y = await readAt(line);
  await expect(list).toHaveAttribute('data-at-bottom', '0');
  const full = page.viewportSize()!;
  await page.setViewportSize({ width: full.width + 120, height: full.height });
  expect(Math.abs((await offset(line)) - y), 'wrapped lines above the reader').toBeLessThanOrEqual(2);
  await page.setViewportSize({ width: full.height, height: full.width });
  expect(Math.abs((await offset(line)) - y), 'after rotation').toBeLessThanOrEqual(2);
  await page.evaluate(() => { location.hash = '#/settings/threads'; });
  await expect(page.getByTestId('settings-threads')).toBeVisible();
  await page.evaluate(() => { location.hash = '#/threads/code-position'; });
  await expect(code).toHaveClass(/expanded/);
  await expect(wrap).toHaveAttribute('aria-pressed', 'true');
  expect(Math.abs((await offset(line)) - y), 'after returning from Settings').toBeLessThanOrEqual(2);
  await expect(page.getByTestId('runtime-composer')).not.toBeFocused();
});

test('opening work details survives a trip to Settings and back', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const wsId = await seedWorkspace(ctx, base);
  await ctx.dispose();
  await mockThread(page, wsId, 'fold-position', ITEMS, TURNS);
  await page.goto('/#/threads/fold-position');
  const fold = page.locator('[data-testid^="runtime-fold-"]');
  await expect(fold).toBeVisible({ timeout: 30_000 });
  await fold.locator('summary').first().tap();
  await expect(fold.locator('.rf-body')).toBeVisible();
  await page.evaluate(() => { location.hash = '#/settings/threads'; });
  await expect(page.getByTestId('settings-threads')).toBeVisible();
  await page.evaluate(() => { location.hash = '#/threads/fold-position'; });
  await expect(fold.locator('.rf-body')).toBeVisible();
});
