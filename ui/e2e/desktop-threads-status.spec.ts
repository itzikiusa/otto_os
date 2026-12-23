import { test, expect, type Page } from '@playwright/test';
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { apiCtx } from './seed';
import { expectNoHorizontalOverflow } from './helpers';

// ─────────────────────────────────────────────────────────────────────────────
// With several threads running, which one needs you, which works, which
// finished and which broke — at a glance, and one move to the one that needs
// you (round 5, T-ATTENTION):
//   • every sidebar row's dot + label come from the row itself: a pending
//     request is "Needs you" (after a reload too), a failed last turn is
//     "Failed" / "Limited", never idle; a parent speaks for its children;
//     no state moves a row (newest first, by when it was started);
//   • a folded project header says "N need you";
//   • "Next that needs you" (chip and ⌥⌘N), ↑/↓ + Enter in the list;
//   • a History row opens read-only (no revive) and expanding History never
//     scrolls the page;
//   • Home's waiting row opens THAT thread; a context menu closes on navigation.
// MOCK mode (mock-runtime.ts seeds the rows, newer daemon fields included);
// the last test drives REAL fake-codex turns (`ask`, `crash`) on the daemon.
// Screenshots: OTTO_E2E_SHOTS/fix-T-ATTENTION/ at 1280×800, light and dark.
// ─────────────────────────────────────────────────────────────────────────────

async function shot(page: Page, name: string): Promise<void> {
  const dir = process.env.OTTO_E2E_SHOTS;
  if (!dir) return;
  mkdirSync(join(dir, 'fix-T-ATTENTION'), { recursive: true });
  for (const scheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    await page.screenshot({ path: join(dir, 'fix-T-ATTENTION', `desktop-${name}-${scheme}.png`), animations: 'disabled' });
  }
  await page.emulateMedia({ colorScheme: 'light' });
}

const T = (min: number): string => new Date(Date.UTC(2026, 10, 16, 9, min)).toISOString();

async function seedMock(page: Page): Promise<void> {
  await page.goto('/');
  await page.waitForFunction(() => typeof (window as unknown as { __mockRuntime?: { seed?: unknown } }).__mockRuntime?.seed === 'function');
  // Newest first by when each was started: Busy, Wait, Parent (Kid asks, Kid broke), Hit, All finished.
  await page.evaluate(({ t, c }) => {
    const m = (window as unknown as { __mockRuntime: { seed: (r: Record<string, unknown>) => string } }).__mockRuntime;
    m.seed({ id: 'rt_wait', title: 'Wait for approval', provider: 'codex', status: 'awaiting_permission', created_at: c[1], last_active_at: t[0] });
    m.seed({ id: 'rt_work', title: 'Busy refactor', status: 'working', created_at: c[0], last_active_at: t[1] });
    m.seed({ id: 'rt_fail', title: 'Hit the limit', status: 'idle', last_turn_status: 'failed', last_error_class: 'usage_limit', created_at: c[5], last_active_at: t[2] });
    m.seed({ id: 'rt_done', title: 'All finished', status: 'idle', last_turn_status: 'completed', created_at: c[6], last_active_at: t[3] });
    m.seed({ id: 'rt_par', title: 'Parent lead', status: 'idle', last_turn_status: 'completed', created_at: c[2], last_active_at: t[4] });
    m.seed({ id: 'rt_kid1', title: 'Kid asks', provider: 'codex', status: 'awaiting_permission', parent_id: 'rt_par', meta: { child_of: { id: 'rt_par', by: 'person' } }, created_at: c[3], last_active_at: t[5] });
    m.seed({ id: 'rt_kid2', title: 'Kid broke', provider: 'codex', status: 'idle', last_turn_status: 'failed', parent_id: 'rt_par', meta: { child_of: { id: 'rt_par', by: 'person' } }, created_at: c[4], last_active_at: t[6] });
    m.seed({ id: 'rt_closed', title: 'Closed old work', status: 'closed', created_at: c[7], last_active_at: t[7] });
    location.hash = '#/threads/rt_done';
  }, { t: [T(1), T(40), T(30), T(50), T(0), T(2), T(3), T(4)], c: [58, 57, 56, 55, 54, 53, 52, 51].map(T) });
  await expect(page.getByTestId('runtime-thread-rt_done')).toBeVisible({ timeout: 15_000 });
}

test.describe('mock rows', () => {
  test.beforeEach(async ({ page }, info) => {
    test.skip(info.project.name !== 'desktop-browser', 'desktop-browser project only');
    await page.setViewportSize({ width: 1280, height: 800 });
    await page.addInitScript(() => {
      localStorage.setItem('otto_mock', '1');
      localStorage.setItem('otto_workspace', 'wsp_otto');
      localStorage.removeItem('otto_threads_v1');
      localStorage.removeItem('otto_runtime_waiting');
    });
  });

  test('rows say needs you / working / failed / done, and every one keeps its place', async ({ page }) => {
    await seedMock(page);
    const side = page.getByTestId('threads-sidebar');
    const state = (id: string) => side.getByTestId(`thread-row-${id}`).first();
    await expect(state('rt_wait')).toHaveAttribute('data-state', 'needs-you');
    await expect(state('rt_work')).toHaveAttribute('data-state', 'working');
    await expect(state('rt_fail')).toHaveAttribute('data-state', 'failed');
    await expect(state('rt_done')).toHaveAttribute('data-state', 'idle');
    // Never colour alone: the row says it in a word; the tooltip says why.
    await expect(side.getByTestId('thread-status-rt_fail')).toHaveText('Limited'); // a usage limit is its own word
    await expect(state('rt_fail').locator('.tr-main')).toHaveAttribute('title', /usage limit/);
    await expect(side.getByTestId('thread-status-rt_wait')).toHaveText('Needs you');
    // The parent (idle itself) says its subagent needs you, where it stands;
    // its subagents are folded under it until opened.
    await expect(state('rt_par')).toHaveAttribute('data-state', 'idle');
    await expect(side.getByTestId('thread-status-rt_par')).toHaveText('Needs you');
    await expect(side.getByTestId('thread-family-count-rt_par')).toHaveText('2 subagents');
    await side.getByTestId('thread-family-fold-rt_par').click();
    await expect(state('rt_kid1')).toHaveAttribute('data-state', 'needs-you');
    await expect(state('rt_kid2')).toHaveAttribute('data-state', 'failed');
    const main = side.getByTestId('threads-active-list');
    const ids = await main.locator('[data-testid^="thread-row-"]').evaluateAll((els) => els.map((e) => e.getAttribute('data-testid')!.slice('thread-row-'.length)));
    // Newest first; needing you, working or failing lifts none of them.
    expect(ids).toEqual(['rt_work', 'rt_wait', 'rt_par', 'rt_kid1', 'rt_kid2', 'rt_fail', 'rt_done']);
    await expect(side.getByTestId('threads-active-list').getByTestId('thread-row-rt_work')).toBeVisible();
    // The counts above the list say it, and filter it without a move.
    await expect(side.getByTestId('threads-working-filter')).toHaveText('1 working');
    await expect(side.getByTestId('threads-needs-filter')).toHaveText('2 needs you');
    // A branch shows whole or not at all, also when no project stands before it.
    const cut = await side.locator('.tr-places').evaluateAll((lines) => lines.flatMap((line) => {
      const area = line.getBoundingClientRect();
      const box = line.querySelector('.tr-branch')?.getBoundingClientRect();
      return box && box.top < area.bottom - 1 && box.right > area.right + 1 ? [line.textContent] : [];
    }));
    expect(cut).toEqual([]);
    await expect(state('rt_done').locator('.tr-main')).toHaveAttribute('title', / · on feat\/diff-viewer/);
    // Compact rows must exactly match the virtual slot's initial height.
    // The title leads; the status word and provider context stay below.
    const wait = state('rt_wait');
    await expect(wait.locator('.tr-line')).toHaveCount(2);
    await expect(wait.locator('.tr-l2')).toContainText('Wait for approval');
    await expect(wait.locator('.tr-l3 .tr-prov')).toBeVisible();
    expect((await wait.locator('.tr-main').boundingBox())!.height).toBe(46);
    await expect(side.getByTestId('thread-status-rt_wait')).toHaveText('Needs you');
    await expect(state('rt_wait').locator('.tr-prov')).toBeVisible();
    await shot(page, 'sidebar-states');

    // Grouped by project, a folded project says what hides behind the fold.
    await side.getByTestId('threads-project-filter').click();
    await page.getByTestId('threads-group-by-project').click();
    await page.keyboard.press('Escape');
    const toggle = side.locator('.th-proj-toggle').first();
    await toggle.click();
    await expect(side.locator('[data-testid^="threads-project-note-"]').first()).toContainText('2 need you');
    await shot(page, 'sidebar-folded');
    await toggle.click();
    await side.getByTestId('threads-project-filter').click();
    await page.getByTestId('threads-group-by-project').click();
    await page.keyboard.press('Escape');
    await expectNoHorizontalOverflow(page);
  });

  test('one move to the thread that needs you: ⌥⌘N, and ↓ + Enter in the list', async ({ page }) => {
    await seedMock(page);
    const side = page.getByTestId('threads-sidebar');
    // What needs you stays where it is (the newest thread leads); ⌥⌘N opens it.
    await expect(side.getByTestId('threads-active-list').locator('[data-testid^="thread-row-"]').first()).toHaveAttribute('data-testid', 'thread-row-rt_work');
    await page.keyboard.press('Alt+Meta+n');
    await expect(page).toHaveURL(/#\/threads\/rt_wait$/);
    await page.keyboard.press('Alt+Meta+n');
    await expect(page).toHaveURL(/#\/threads\/rt_kid1$/);
    // ⌥⌘↓ walks to the next thread in sidebar order.
    await page.keyboard.press('Alt+Meta+ArrowDown');
    await expect(page).toHaveURL(/#\/threads\/rt_kid2$/);

    // ↑/↓ move through the list, Enter opens.
    await side.getByTestId('thread-row-rt_wait').locator('.tr-main').focus();
    await page.keyboard.press('ArrowDown');
    await expect(side.getByTestId('thread-row-rt_par').locator('.tr-main')).toBeFocused();
    await page.keyboard.press('End');
    await page.keyboard.press('Home');
    await expect(side.getByTestId('thread-row-rt_work').locator('.tr-main')).toBeFocused();
    await page.keyboard.press('ArrowDown');
    await expect(side.getByTestId('thread-row-rt_wait').locator('.tr-main')).toBeFocused();
    await page.keyboard.press('ArrowDown');
    await page.keyboard.press('Enter');
    await expect(page).toHaveURL(/#\/threads\/rt_par$/);
  });

  test('History opens read-only without scrolling the page; a menu closes on navigation; Home opens the waiting thread', async ({ page }) => {
    await seedMock(page);
    const side = page.getByTestId('threads-sidebar');
    const scrolls = () =>
      page.evaluate(() => {
        let sum = document.scrollingElement?.scrollTop ?? 0;
        for (const el of document.querySelectorAll('body *')) if (!el.closest('.th-scroll') && el.scrollTop > 0 && !['auto', 'scroll'].includes(getComputedStyle(el).overflowY)) sum += el.scrollTop;
        return { doc: document.scrollingElement?.scrollTop ?? 0, clipped: sum };
      });
    expect(await scrolls()).toEqual({ doc: 0, clipped: 0 });
    await side.getByTestId('threads-history-toggle').click();
    await expect(side.getByTestId('thread-history-rt_closed')).toBeVisible();
    await page.waitForTimeout(300); // ui-guards: allow — proves an absence: the page did not scroll after History opened
    expect(await scrolls()).toEqual({ doc: 0, clipped: 0 });
    await shot(page, 'history-open');

    // Reading a closed thread starts no agent: it opens with its Revive bar.
    await side.getByTestId('thread-history-rt_closed').locator('.tr-main').click();
    const closed = page.getByTestId('runtime-thread-rt_closed');
    await expect(closed).toBeVisible();
    await expect(closed.getByTestId('runtime-closed')).toBeVisible();
    await expect(side.getByTestId('thread-history-rt_closed')).toBeVisible();
    expect(await scrolls()).toEqual({ doc: 0, clipped: 0 });

    // A menu left open never outlives its screen.
    await side.getByTestId('thread-row-rt_work').locator('.tr-main').click({ button: 'right' });
    await expect(page.locator('.ctx-menu')).toBeVisible();
    await page.evaluate(() => (location.hash = '#/home'));
    await expect(page.locator('.ctx-menu')).toHaveCount(0);

    // Home names each waiting thread and opens that one.
    const row = page.locator('[data-card="needs"] button[title="Wait for approval"]');
    await expect(row).toBeVisible({ timeout: 15_000 });
    await row.click();
    await expect(page).toHaveURL(/#\/threads\/rt_wait$/);
  });
});

test.describe('real fake-agent turns', () => {
  let fixtureDir = '';
  test.afterAll(() => {
    if (fixtureDir) rmSync(fixtureDir, { recursive: true, force: true });
  });

  test('a pending approval reads "Needs you" after a full reload; a crashed turn is not idle while you watch', async ({ page }, info) => {
    test.skip(info.project.name !== 'desktop-browser', 'desktop-browser project only');
    const { ctx, base } = await apiCtx();
    fixtureDir = mkdtempSync(join(tmpdir(), 'otto-e2e-threads-status-'));
    writeFileSync(join(fixtureDir, 'README.md'), '# Status\n');
    const w = await ctx.post(`${base}/api/v1/workspaces`, { data: { name: 'Status WS', root_path: fixtureDir } });
    expect(w.ok(), await w.text()).toBeTruthy();
    const wsId = (await w.json()).id as string;
    const make = async (title: string): Promise<string> => {
      const r = await ctx.post(`${base}/api/v1/workspaces/${wsId}/runtime-sessions`, { data: { provider: 'codex', cwd: fixtureDir, title } });
      expect(r.ok(), await r.text()).toBeTruthy();
      return (await r.json()).id as string;
    };
    const prompt = async (id: string, text: string) => expect((await ctx.post(`${base}/api/v1/runtime-sessions/${id}/prompt`, { data: { text } })).ok()).toBeTruthy();
    await page.setViewportSize({ width: 1280, height: 800 });
    await page.addInitScript((id) => {
      if (sessionStorage.getItem('threads-status-init')) return;
      sessionStorage.setItem('threads-status-init', '1');
      localStorage.setItem('otto_workspace', id as string);
      localStorage.removeItem('otto_threads_v1');
      localStorage.removeItem('otto_runtime_waiting');
    }, wsId);
    const done = await make('Echo done');
    await prompt(done, 'hello');
    const asks = await make('Asks approval');
    const crash = await make('Crashes');
    await page.goto(`/#/threads/${done}`);
    await expect(page.getByTestId(`runtime-thread-${done}`)).toBeVisible({ timeout: 30_000 });
    const side = page.getByTestId('threads-sidebar');
    await prompt(asks, 'ask');
    await prompt(crash, 'crash');
    await expect(side.getByTestId(`thread-row-${asks}`)).toHaveAttribute('data-state', 'needs-you', { timeout: 30_000 });
    // Live: the turn ended failed while the list watched (any daemon).
    await expect(side.getByTestId(`thread-row-${crash}`)).toHaveAttribute('data-state', /failed|stopped/, { timeout: 30_000 });
    await page.reload();
    await expect(side.getByTestId(`thread-row-${asks}`)).toHaveAttribute('data-state', 'needs-you', { timeout: 30_000 });
    // After a reload only a daemon with `last_turn_status` knows the crash
    // (the installed one before this round shows the row idle).
    await expect(side.getByTestId(`thread-row-${crash}`)).toHaveAttribute('data-state', /failed|stopped|idle/);
    await expect(side.getByTestId(`thread-status-${asks}`)).toHaveText('Needs you');
    // The row says what it wants, in the words Agents and Home use too.
    await expect(side.getByTestId(`thread-row-${asks}`)).toContainText(/Needs you\s*: wants to run make clean/);
    await shot(page, 'real-turns');
    for (const id of [done, asks, crash]) await ctx.post(`${base}/api/v1/runtime-sessions/${id}/close`).catch(() => {});
    await ctx.dispose();
  });
});
