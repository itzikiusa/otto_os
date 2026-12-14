import { expect, test, type Page } from '@playwright/test';
import { dailyFixture, draft } from './dailyJourneyFixtures';

test.use({ serviceWorkers: 'block', reducedMotion: 'reduce', viewport: { width: 1440, height: 900 } });
const homeModule = /\/(?:src\/modules\/home\/HomePage\.svelte|assets\/HomePage-[\w-]+\.js)(?:\?.*)?$/;

// The URL changes before a cold route's UI is ready. Hold only the Home
// component, so the palette can own the caret before the module changes.
async function holdHome(page: Page) {
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  let held = false;
  await page.route(homeModule, async route => {
    held = true;
    await gate;
    await route.continue();
  });
  const state = await dailyFixture(page, 'return');
  const home = page.locator('[data-nav-id="home"]:visible').first();
  try {
    await home.click();
    await expect(page).toHaveURL(/#\/home/);
    await expect.poll(() => held).toBe(true);
    await expect(state.composer).toBeVisible();
    return { release, state };
  } catch (err) {
    release();
    throw err;
  }
}

for (const english of [false, true]) {
  test((english ? 'Describe' : 'Command search') + ' keeps its caret across a pending Home navigation', async ({ page }) => {
    const { release, state } = await holdHome(page);
    const input = english
      ? page.getByRole('textbox', { name: 'Describe what you want Otto to do' })
      : page.getByRole('combobox', { name: 'Search commands' });
    try {
      await page.keyboard.press(english ? 'Meta+i' : 'Meta+k');
      await expect(input).toBeFocused();
      await page.keyboard.type('abc');
      await expect(input).toHaveValue('abc');
      await page.keyboard.press('ArrowLeft');
    } finally {
      release();
    }
    await expect(page.locator('h1').filter({ hasText: 'Home' }).first()).toBeVisible();
    await expect(input).toBeFocused();
    // Focus alone is insufficient on WebKit. Exercise actual keyboard edits.
    await page.keyboard.type('x');
    await expect(input).toHaveValue('abxc');
    if (process.env.OTTO_TASK_SCREENSHOTS) {
      await page.screenshot({ path: test.info().outputPath('typing.png'), animations: 'disabled' });
    }
    await page.keyboard.press('Escape');
    await expect(input).toBeHidden();
    await page.keyboard.press('Meta+Shift+ArrowLeft');
    await expect(state.composer).toHaveValue(draft);
    expect(state.transitions).toEqual(['threads', 'home', 'threads']);
    expect(state.writes).toEqual([]);
  });
}

test('ordinary document selection still clears on navigation', async ({ page }) => {
  const { release, state } = await holdHome(page);
  try {
    // A persistent piece of selectable text distinguishes real cleanup
    // from the browser losing selection when the previous page disappears.
    await page.evaluate(() => {
      const text = document.createElement('p');
      text.id = 'ordinary-selection';
      text.textContent = 'Document text';
      text.style.userSelect = 'text';
      text.style.setProperty('-webkit-user-select', 'text');
      document.body.append(text);
      window.getSelection()?.selectAllChildren(text);
    });
    expect(await page.evaluate(() => window.getSelection()?.toString())).toBe('Document text');
  } finally {
    release();
  }
  await expect(page.locator('h1').filter({ hasText: 'Home' }).first()).toBeVisible();
  await expect(page.locator('#ordinary-selection')).toHaveText('Document text');
  expect(await page.evaluate(() => window.getSelection()?.toString())).toBe('');
  expect(state.writes).toEqual([]);
});

test('Back before Home mounts retires the pending page and preserves Forward', async ({ page }) => {
  const { release, state } = await holdHome(page);
  const loaded = page.waitForResponse(homeModule);
  const back = page.getByRole('button', { name: 'Go back', exact: true });
  const forward = page.getByRole('button', { name: 'Go forward', exact: true });
  try {
    // The hash can change before the history entry is recorded. Also keep
    // the editor's own line-selection shortcut distinct from navigation.
    await expect(back).toBeEnabled();
    await state.composer.press('Meta+Shift+ArrowLeft');
    await expect(page).toHaveURL(/#\/home/);
    await back.press('Meta+Shift+ArrowLeft');
    await expect(page).toHaveURL(/#\/threads\//);
    await expect(state.composer).toHaveValue(draft);
  } finally {
    release();
  }
  await (await loaded).finished();
  await expect(state.composer).toBeVisible();
  await forward.press('Meta+Shift+ArrowRight');
  await expect(page.locator('h1').filter({ hasText: 'Home' }).first()).toBeVisible();
  await back.press('Meta+Shift+ArrowLeft');
  await expect(state.composer).toHaveValue(draft);
  expect(state.transitions).toEqual(['threads', 'home', 'threads', 'home', 'threads']);
  expect(state.writes).toEqual([]);
});

test('page find closes with its old module and reopens on Home', async ({ page }) => {
  const { release, state } = await holdHome(page);
  const search = page.getByRole('search', { name: 'Find in page' });
  try {
    await page.keyboard.press('Meta+f');
    await expect(search).toBeVisible();
  } finally {
    release();
  }
  await expect(page.locator('h1').filter({ hasText: 'Home' }).first()).toBeVisible();
  await expect(search).toBeHidden();
  await page.keyboard.press('Meta+f');
  await expect(search.getByLabel('Search query')).toBeFocused();
  await page.keyboard.type('Home');
  await expect(search.getByLabel('Search query')).toHaveValue('Home');
  await page.keyboard.press('Escape');
  await expect(search).toBeHidden();
  expect(state.writes).toEqual([]);
});
