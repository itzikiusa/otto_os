import { test, expect, type Page } from '@playwright/test';
import { taskEvidence, taskTheme } from './task-evidence';

// Resizing across the phone breakpoint with a page already open must give the
// same chrome as loading the page on a phone: ONE header row (design.md §7.1 —
// the page's PageHeader IS the top bar, the shell bar only for pages without
// one) and a Back that returns to the list. The shell used to decide "the page
// draws its own header" from a class the compact layout adds to the centre
// column in the same update, so after the resize it kept its own bar above the
// page's (two rows) until the page swapped headers.

test.use({ serviceWorkers: 'block' });

test.beforeEach(async ({ page }, info) => {
  test.skip(!['desktop-browser', 'desktop-webkit'].includes(info.project.name), 'resizes a desktop window to phone width');
  await taskTheme(page);
});

const shellBar = (page: Page) => page.locator('header.mtopbar');
const phoneNav = (page: Page) => page.locator('.shell.bnav');

async function toPhone(page: Page): Promise<void> {
  await page.setViewportSize({ width: 375, height: 812 });
  // The shell switches on the matchMedia change, a moment after the resize.
  await expect(phoneNav(page)).toBeVisible();
}

test('a nested Settings section opened on desktop keeps one header row and its Back at phone width', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/#/settings/access-groups');
  await expect(page.locator('.settings h1.ph-title').first()).toBeVisible();
  await toPhone(page);
  const back = page.getByRole('button', { name: 'Back to Settings' });
  await expect(back).toBeVisible();
  await expect(shellBar(page)).toHaveCount(0);
  await back.click();
  await expect(page.getByRole('searchbox', { name: 'Filter settings' })).toBeVisible();
  await expect(shellBar(page)).toHaveCount(0);
  // …and a section opened from the list after the resize pushes again.
  await page.getByRole('searchbox', { name: 'Filter settings' }).fill('Sessions');
  await page.locator('.settings-nav').getByRole('button', { name: /^Sessions/ }).first().click();
  await expect(back).toBeVisible();
  await expect(shellBar(page)).toHaveCount(0);
  await back.click();
  await expect(page.getByRole('searchbox', { name: 'Filter settings' })).toBeVisible();
});

test('Settings keeps a single Back when its section finishes loading at phone width', async ({ page }) => {
  // Hold this page's lazy import until the shell has crossed the breakpoint.
  // No cross-worker state, fixed sleep or dependency on a particular build hash.
  let release!: () => void;
  const held = new Promise<void>(resolve => { release = resolve; });
  let waiting = false;
  await page.route(/\/AccessGroups(?:\.svelte|-[\w-]+\.js)(?:\?.*)?$/, async route => {
    waiting = true;
    await held;
    await route.continue();
  });
  try {
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto('/#/settings/access-groups', { waitUntil: 'domcontentloaded' });
    await expect.poll(() => waiting).toBe(true);
    await toPhone(page);
  } finally { release(); }

  const back = page.getByRole('button', { name: 'Back to Settings' });
  const filter = page.getByRole('searchbox', { name: 'Filter settings' });
  await expect(page.locator('.settings h1.ph-title').first()).toBeVisible();
  await expect(back).toBeVisible();
  await expect(shellBar(page)).toHaveCount(0);
  await taskEvidence(page, 'resized-phone');
  await back.click();
  await expect(filter).toBeVisible();
  await expect(shellBar(page)).toHaveCount(0);
  await page.setViewportSize({ width: 1440, height: 900 });
  await expect(phoneNav(page)).toBeHidden();
  await expect(filter).toBeVisible();
  await taskEvidence(page, 'resized-wide');
});

test('empty Threads settles after phone reload without refetching its own list', async ({ page }, info) => {
  // A per-page fixture keeps this case independent of the other workers'
  // workspaces. Count only the foreground list, not History or live updates.
  await page.route('**/api/v1/workspaces', route => route.fulfill({ json: [] }));
  // The global list and live updates can independently populate Threads
  // from other workers. Keep both empty while the real list effect runs.
  await page.routeWebSocket('**/ws/events*', () => {});
  await page.route('**/api/v1/runtime-sessions', route =>
    route.request().method() === 'GET' ? route.fulfill({ json: [] }) : route.fallback(),
  );
  let reads = 0;
  let lastRead = 0;
  let includesThreads = false;
  await page.route('**/api/v1/workspaces/*/sessions?**', async route => {
    const query = new URL(route.request().url()).searchParams;
    if (query.get('archived') === 'false') {
      reads++;
      lastRead = Date.now();
      if (query.get('with_sources')?.split(',').includes('thread_flow')) includesThreads = true;
    }
    await route.fulfill({ json: [] });
  });
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto('/#/threads');
  await expect(page.getByTestId('threads-page')).toBeVisible();
  await expect.poll(() => reads).toBeGreaterThan(0);
  await toPhone(page);
  reads = 0;
  includesThreads = false;
  await page.reload({ waitUntil: 'domcontentloaded' });
  await expect(page.getByTestId('threads-page')).toBeVisible();
  await expect.poll(() => includesThreads).toBe(true);
  // Measure a full second of idle work after mount. One boot request, one
  // expanded list and one trailing refresh for each of workspace and scratch.
  await expect.poll(() => reads > 6 || Date.now() - lastRead >= 1000).toBe(true);
  await info.attach('foreground reads', { body: JSON.stringify({ reads }), contentType: 'application/json' });
  expect(reads).toBeLessThanOrEqual(6);
  await expect(page.getByTestId('new-thread-stage')).toBeVisible();
});

for (const [route, root] of Object.entries({
  threads: '[data-testid=threads-page]', agents: '.agents-page', git: '.gitpage',
})) {
  test(`#/${route} opened on desktop shows the same top chrome at phone width as when loaded there`, async ({ page }) => {
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto(`/#/${route}`);
    // Background refreshes can keep Threads online for the entire test.
    // Wait for the actual route, then for its phone header after each change.
    await expect(page.locator(root).first()).toBeVisible();
    await toPhone(page);
    // A pushed Agents session's pane header (‹ Sessions, PanePhoneRow) is that
    // page's header row too: an earlier spec may leave a session to open.
    const pageHeaders = page.locator(
      '.mcenter [data-testid=page-header]:visible, .mcenter [data-testid=agents-back-to-list]:visible',
    );
    await expect(pageHeaders.first()).toBeVisible();
    const resized = { bar: await shellBar(page).count(), headers: await pageHeaders.count() };
    await page.reload();
    await expect(phoneNav(page)).toBeVisible();
    await expect(page.locator(root).first()).toBeVisible();
    await expect(pageHeaders.first()).toBeVisible();
    const loaded = { bar: await shellBar(page).count(), headers: await pageHeaders.count() };
    expect(resized).toEqual(loaded);
    // Never the shell bar AND a page header: one row.
    expect(resized.bar + Math.min(resized.headers, 1)).toBe(1);
  });
}
