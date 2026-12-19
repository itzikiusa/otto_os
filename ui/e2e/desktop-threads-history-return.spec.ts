import { test, expect, type Page } from '@playwright/test';
import { showThreadList } from './helpers';

async function changeWorkspace(page: Page, name: string) {
  const switcher = page.getByTestId('nav-ws-switcher').filter({ visible: true });
  await switcher.click();
  await page.locator('.ctx-menu').getByRole('menuitemcheckbox', { name: new RegExp(name) }).first().click();
  await expect(switcher).toHaveAccessibleName(new RegExp('^' + name));
}

async function seed(page: Page) {
  await page.addInitScript(() => {
    localStorage.setItem('otto_mock', '1');
    localStorage.setItem('otto_workspace', 'wsp_otto');
    localStorage.removeItem('otto_threads_v1');
  });
  await page.goto('/');
  await page.waitForFunction(() => '__mockRuntime' in window);
}

async function openHistory(page: Page) {
  await page.evaluate(() => {
    const mock = (window as unknown as { __mockRuntime: { seed(row: Record<string, unknown>): void } }).__mockRuntime;
    mock.seed({ id: 'rt_start', title: 'Start here' });
    mock.seed({ id: 'rt_settled', title: 'Saved result', meta: { thread_history: true } });
    for (let i = 0; i < 52; i++) {
      mock.seed({ id: 'rt_past_' + i, title: 'Archive ' + i, status: 'closed', last_active_at: new Date(Date.UTC(2025, 5, 7, 12, i)).toISOString() });
    }
    location.hash = '#/threads/rt_start';
  });
  await expect(page.getByTestId('runtime-thread-rt_start')).toBeVisible({ timeout: 15_000 });
  await page.getByTestId('threads-history-toggle').click();
}

test.beforeEach(async ({ page, context, baseURL }) => {
  const local = new URL(baseURL!).host;
  await context.route(url => url.host !== local, r => r.abort());
  await context.routeWebSocket(url => url.host !== local, () => {});
  await page.setViewportSize({ width: 1280, height: 800 });
  await seed(page);
});

test('End and Home reach the whole filtered inbox with offscreen conversations', async ({ page }) => {
  await page.evaluate(() => {
    const mock = (window as unknown as { __mockRuntime: { seed(row: Record<string, unknown>): void } }).__mockRuntime;
    for (let i = 0; i < 120; i++) {
      mock.seed({ id: 'rt_range_' + i, title: 'Inbox range ' + i, last_active_at: new Date(Date.now() - i * 60_000).toISOString() });
    }
    location.hash = '#/threads/rt_range_0';
  });
  await expect(page.getByTestId('runtime-thread-rt_range_0')).toBeVisible();
  await page.getByTestId('threads-search').fill('Inbox range');
  const list = page.getByTestId('threads-active-list');
  const row = (index: number) => list.getByTestId('thread-row-rt_range_' + index).locator('.tr-main');
  await expect(list.locator('[data-thread-row-id]')).toHaveCount(120);
  // Offscreen entries are lightweight keyboard targets until focused.
  await expect(row(119)).toHaveCount(0);
  await row(0).press('End');
  await expect(row(119)).toBeFocused();
  await expect(row(119)).toBeInViewport();
  await row(119).press('Home');
  await expect(row(0)).toBeFocused();
  await expect(row(0)).toBeInViewport();
});

test('reading a settled result does not move it out of History', async ({ page }) => {
  await openHistory(page);
  await page.evaluate(() => {
    const original = window.fetch;
    window.fetch = async (input, init) => {
      if (init?.method === 'PATCH' && String(init.body).includes('thread_history')) sessionStorage.setItem('history-edited', '1');
      return original(input, init);
    };
  });
  const saved = page.getByTestId('thread-history-rt_settled').locator('.tr-main');
  await saved.click();
  await expect(page.getByTestId('runtime-thread-rt_settled')).toBeVisible();
  await expect(saved).toHaveAttribute('aria-current', 'true');
  expect(await page.evaluate(() => sessionStorage.getItem('history-edited'))).toBeNull();
});

test('return to a filtered History result retains row position through folding and navigation', async ({ page }) => {
  await openHistory(page);
  const search = page.getByTestId('threads-search');
  await search.fill('Archive');
  const list = page.getByTestId('threads-history-list');
  const item = list.locator('[data-thread-row-id="rt_past_24"]');
  await item.evaluate(node => node.scrollIntoView({ block: 'center', behavior: 'instant' }));
  const offset = () => item.evaluate(node => Math.round(node.getBoundingClientRect().top - node.closest('.th-list')!.getBoundingClientRect().top));
  await expect(item).toBeInViewport();
  const expected = await offset();
  expect(await list.evaluate(node => node.scrollTop)).toBeGreaterThan(500);
  await item.locator('.tr-main').click();
  await expect(page.getByTestId('runtime-thread-rt_past_24')).toBeVisible();
  const toggle = page.getByTestId('threads-history-toggle');
  await toggle.click();
  await expect(toggle).toHaveAttribute('aria-expanded', 'false');
  await toggle.click();
  await expect.poll(offset).toBe(expected);
  await page.evaluate(() => { location.hash = '#/home'; });
  await expect(list).toBeHidden();
  await page.evaluate(() => { location.hash = '#/threads'; });
  await expect(search).toHaveValue('Archive');
  await expect(item.locator('.tr-main')).toHaveAttribute('aria-current', 'true');
  await expect.poll(offset).toBe(expected);
});

test('a workspace round trip restores its own pane, filters and expanded History', async ({ page }) => {
  await openHistory(page);
  const search = page.getByTestId('threads-search');
  await search.fill('Archive');
  const chosen = page.getByTestId('thread-history-rt_past_51').locator('.tr-main');
  await chosen.click();
  await expect(chosen).toHaveAttribute('aria-current', 'true');
  await changeWorkspace(page, 'casino-platform');
  await expect(search).toHaveValue('');
  await expect(page.getByTestId('threads-history-toggle')).toHaveAttribute('aria-expanded', 'false');
  await search.fill('Start here');
  await changeWorkspace(page, 'otto');
  await expect(search).toHaveValue('Archive');
  await expect(chosen).toHaveAttribute('aria-current', 'true');
  await expect(page.getByTestId('threads-history-toggle')).toHaveAttribute('aria-expanded', 'true');
  await changeWorkspace(page, 'casino-platform');
  await expect(search).toHaveValue('Start here');
});

test('mobile list push and Back return to the filtered history row at the same offset', async ({ page }) => {
  await openHistory(page);
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(page.locator('.th-workspace.compact')).toBeVisible();
  await showThreadList(page);
  await page.getByTestId('threads-search').fill('Archive');
  const row = page.getByTestId('threads-history-list').locator('[data-thread-row-id="rt_past_24"]');
  await row.evaluate(node => node.scrollIntoView({ block: 'center', behavior: 'instant' }));
  await expect(row).toBeInViewport();
  const top = () => row.evaluate(node => Math.round(node.getBoundingClientRect().top));
  const before = await top();
  await row.locator('.tr-main').click();
  await expect(page.getByTestId('runtime-thread-rt_past_24')).toBeVisible();
  await showThreadList(page);
  await expect(page.getByTestId('threads-search')).toHaveValue('Archive');
  await expect(row.locator('.tr-main')).toHaveAttribute('aria-current', 'true');
  await expect.poll(top).toBe(before);
});

test('a failed older page retries its own cursor and a transcript opens without restarting the agent', async ({ page }) => {
  await page.evaluate(() => {
    const original = window.fetch;
    const row = (i: number) => ({
      id: 'past_' + i, workspace_id: 'wsp_otto', kind: 'agent', provider: 'claude', cwd: '/tmp/fixture',
      title: i === 0 ? 'Needle on page two' : 'Other saved ' + i, status: 'exited', archived: true,
      created_by: 'usr_root', meta: { surface: 'threads' },
      created_at: new Date(i * 1000).toISOString(), last_active_at: new Date(i * 1000).toISOString(),
    });
    let attempt = 0;
    window.fetch = async (input, init) => {
      const url = new URL(input instanceof Request ? input.url : String(input), location.href);
      if (url.pathname.endsWith('/workspaces/wsp_otto/sessions') && url.searchParams.get('archived') === 'true') {
        if (!url.searchParams.has('before')) return Response.json(Array.from({ length: 100 }, (_, i) => row(i + 1)));
        // A 503 during app boot is retried inside daemonReads, before the
        // page can present Retry. Exercise a refused page read explicitly.
        if (++attempt === 1) return Response.json({ message: 'Try again later' }, { status: 429 });
        return Response.json([row(0)]);
      }
      if (url.pathname.endsWith('/sessions/past_0/transcript')) return Response.json({ ...row(0), turns: [], has_more: false });
      if (/\/sessions\/past_0\/(resume|restart|unarchive|touch)$/.test(url.pathname)) {
        sessionStorage.setItem('unintended-session-write', url.pathname);
        return Response.json({ ...row(0), archived: false });
      }
      return original(input, init);
    };
  });
  await openHistory(page);
  await page.getByTestId('threads-search').fill('Needle');
  await page.getByTestId('threads-history-load-more').click();
  const side = page.getByTestId('threads-sidebar');
  await side.getByTestId('load-error').getByRole('button', { name: 'Retry' }).click();
  const result = page.getByTestId('thread-history-past_0').locator('.tr-main');
  await result.click();
  await expect(page.getByTestId('archived-thread')).toContainText('Read only');
  await expect(page.locator('.conv[data-session="past_0"]')).toHaveAttribute('data-readonly', 'true');
  await expect(result).toHaveAttribute('aria-current', 'true');
  await changeWorkspace(page, 'casino-platform');
  await changeWorkspace(page, 'otto');
  await expect(result).toHaveAttribute('aria-current', 'true');
  await expect(page.getByTestId('archived-thread')).toBeVisible();
  expect(await page.evaluate(() => sessionStorage.getItem('unintended-session-write'))).toBeNull();
});
