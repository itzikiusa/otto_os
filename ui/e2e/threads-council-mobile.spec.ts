import { test, expect } from '@playwright/test';
import { expectFullyInViewport, expectNoHorizontalOverflow, openThreadPanel } from './helpers';

// A council on a phone (MOCK mode — mock-runtime.ts): one seat at a time as
// a normal thread; the header's Related chip lists the other seats and
// switches to one in a tap, the parent chip leads back to seat 1, the ⋯
// council items fit, and nothing scrolls the page sideways.

test.beforeEach(async ({ page }, ti) => {
  test.skip(!/^(iphone|android|ipad)/.test(ti.project.name), 'touch layouts only');
  await page.addInitScript(() => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_workspace', 'wsp_otto');
    localStorage.removeItem('otto_threads_v1');
  });
});

test('a council on a phone: the details drawer switches seats, the parent chip goes back', async ({ page }, info) => {
  test.skip(info.project.name.includes('landscape') || info.project.name.startsWith('ipad'), 'portrait phone layout only');
  await page.goto('/');
  await page.waitForFunction(() => typeof (window as unknown as { __mockRuntime?: { seed?: unknown } }).__mockRuntime?.seed === 'function');
  await page.evaluate(() => {
    const m = (window as unknown as { __mockRuntime: { seed: (r: Record<string, unknown>) => string; say: (sid: string, t: string[]) => void } }).__mockRuntime;
    const meta = (seat: number) => ({ council: { id: 'cnc_phone', seat, role: 'seat' }, read_only: true });
    m.seed({ id: 'rt_p1', title: 'Cache plan · claude', provider: 'claude', last_active_at: '2026-11-12T10:09:00Z', meta: meta(1) });
    m.seed({ id: 'rt_p2', title: 'Cache plan · codex', provider: 'codex', parent_id: 'rt_p1', last_active_at: '2026-11-12T10:08:00Z', meta: meta(2) });
    m.say('rt_p1', ['Seat one says Redis.']);
    m.say('rt_p2', ['Seat two says Memcached.']);
    location.hash = '#/threads/rt_p1';
  });

  await expect(page.getByTestId('runtime-thread-rt_p1')).toContainText('Seat one says Redis.', { timeout: 15_000 });
  // The details drawer lists the other seat; one tap opens it.
  await openThreadPanel(page, 'more');
  const subs = page.getByTestId('details-subagents');
  await expect(subs).toBeVisible();
  // A seat that already answered sits under Previous.
  if (await subs.getByTestId('details-previous').count()) await subs.getByTestId('details-previous').tap();
  await expect(subs.getByTestId('details-subagent')).toHaveCount(1);
  // The drawer fits the screen; on a small phone the card scrolls inside it,
  // so its last row and its first are both a scroll away.
  await expectFullyInViewport(page, page.getByRole('dialog', { name: 'Thread details' }), 'details drawer (phone)');
  const card = page.getByTestId('thread-details-card');
  for (const [row, what] of [[subs.getByTestId('details-subagent'), 'seat row'], [card.getByRole('button').first(), 'first card row']] as const) {
    await row.scrollIntoViewIfNeeded();
    await expectFullyInViewport(page, row, what);
    // In view inside the scroller too, not under the header or the launcher.
    expect(await row.evaluate((el) => {
      const r = el.getBoundingClientRect();
      return [r.top + 2, r.bottom - 2].every((y) => el.contains(document.elementFromPoint(r.left + r.width / 2, y)));
    }), `${what} is not covered`).toBe(true);
  }
  await expectNoHorizontalOverflow(page);
  await page.screenshot({ path: info.outputPath('council-phone-light.png'), animations: 'disabled' });
  await page.emulateMedia({ colorScheme: 'dark' });
  await page.screenshot({ path: info.outputPath('council-phone-dark.png'), animations: 'disabled' });
  await page.emulateMedia({ colorScheme: 'light' });

  // One tap: seat 2 as a full thread; its parent chip leads back to seat 1.
  await subs.getByTestId('details-subagent').getByRole('button', { name: /Cache plan · codex/ }).tap();
  await expect(page.getByTestId('runtime-thread-rt_p2')).toContainText('Seat two says Memcached.');
  // It opens as a sheet over seat 1 with a fixed line naming seat 1, and Back.
  await expect(page.getByTestId('runtime-subagent-of').first()).toContainText('Compared with Cache plan · claude');
  const back = page.getByTestId('threads-back-to-parent').first();
  await back.tap();
  await expect(page.getByTestId('runtime-thread-rt_p1')).toBeVisible();

  // The ⋯ compare items are reachable on the phone too.
  await page.getByTestId('threads-thread-menu').click();
  const menu = page.locator('.ctx-menu').first();
  await expect(menu.getByRole('menuitem', { name: 'Ask every model…' })).toBeVisible();
  await expectFullyInViewport(page, menu, 'thread ⋯ menu (phone)');
  await page.keyboard.press('Escape');
  await expectNoHorizontalOverflow(page);
});

test('a council on a phone is not laid side by side: the ⋯ offers no grid', async ({ page }, info) => {
  test.skip(info.project.name.includes('landscape') || info.project.name.startsWith('ipad'), 'portrait phone layout only');
  await page.goto('/');
  await page.waitForFunction(() => typeof (window as unknown as { __mockRuntime?: { seed?: unknown } }).__mockRuntime?.seed === 'function');
  await page.evaluate(() => {
    const m = (window as unknown as { __mockRuntime: { seed: (r: Record<string, unknown>) => string } }).__mockRuntime;
    const meta = (seat: number) => ({ council: { id: 'cnc_grid', seat, role: 'seat' }, read_only: true });
    const seats = ['claude', 'codex', 'muse', 'grok'];
    seats.forEach((provider, i) =>
      m.seed({
        id: `rt_g${i + 1}`,
        title: `Grid plan · ${provider}`,
        provider,
        ...(i ? { parent_id: 'rt_g1' } : {}),
        last_active_at: `2026-11-12T10:0${9 - i}:00Z`,
        meta: meta(i + 1),
      }),
    );
    location.hash = '#/threads/rt_g1';
  });
  await expect(page.getByTestId('runtime-thread-rt_g1')).toBeVisible({ timeout: 15_000 });
  // Superseded by main (PR #169): a phone has no side-by-side layouts, so the
  // council is read seat by seat (the council strip) — the ⋯ no longer offers
  // "Open council side by side".
  await page.getByTestId('threads-thread-menu').click();
  const names = await page.locator('.ctx-menu').first().locator('[role^="menuitem"]').allInnerTexts();
  expect(names.some((n) => /^Open side by side/.test(n))).toBe(false);
  await page.keyboard.press('Escape');
  await expectNoHorizontalOverflow(page);
});


test('ten workers can be selected and the last answer opened by touch', async ({ page }, info) => {
  const rtl = info.project.name === 'ipad-landscape' || info.project.name === 'iphone-se';
  if (rtl) await page.addInitScript(() => localStorage.setItem('otto_direction', 'rtl'));
  await page.goto('/');
  if (rtl) await expect(page.locator('html')).toHaveAttribute('dir', 'rtl');
  await page.waitForFunction(() => typeof (window as unknown as { __mockRuntime?: { seed?: unknown } }).__mockRuntime?.seed === 'function');
  await page.evaluate(() => { location.hash = '#/threads/new'; });
  const stage = page.getByTestId('new-thread-stage');
  await stage.getByTestId('new-thread-ask-several').tap();
  const repeat = stage.getByTestId('new-thread-council-repeat');
  for (let i = 1; i < 10; i++) await repeat.tap();
  await stage.getByTestId('new-thread-input').fill('Compare approaches');
  const send = stage.getByTestId('new-thread-send-btn');
  await expect(send).toHaveText(/Ask 10/);
  await expectNoHorizontalOverflow(page);
  await send.tap();
  const strip = page.getByTestId('threads-pane-strip');
  const chips = strip.locator('[data-testid^="pane-chip-"]');
  await expect(chips).toHaveCount(10);
  const panes = page.getByTestId('threads-canvas').locator('[data-testid^="thread-pane-"]');
  const count = /^(iphone|android-phone)/.test(info.project.name) ? 1 : 4;
  await expect(panes).toHaveCount(count);
  await chips.last().tap();
  await expect(chips.last()).toHaveAttribute('aria-pressed', 'true');
  await expect(panes).toHaveCount(count);
  await expect(page.getByText(/\(seat 10\): my answer/).first()).toBeVisible();
  if (count === 1) {
    for (const testId of ['runtime-access', 'runtime-model']) {
      const label = page.getByTestId(testId).locator('.ellipsis');
      await expect(label).toBeVisible();
      expect(await label.evaluate((el) => el.scrollWidth <= el.clientWidth), testId).toBe(true);
    }
  }
  await expectFullyInViewport(page, strip.getByTestId('pane-strip-council-menu'), 'comparison menu trigger');
  await expectNoHorizontalOverflow(page);
  for (const colorScheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme });
    await page.screenshot({ path: info.outputPath(`ten-workers-${colorScheme}.png`), animations: 'disabled' });
  }
});
