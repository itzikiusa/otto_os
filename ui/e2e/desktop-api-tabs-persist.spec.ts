import { test, expect, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { openApiEditor } from './helpers';

// ─────────────────────────────────────────────────────────────────────────────
// API client — open request tabs persist across reloads (per workspace):
//   • Edited tabs (method/url/headers) + the active index survive a reload,
//     so reopening the app restores the calls you had open — not only History.
//   • A closed tab stays closed after reload.
//   • The API client is app-wide: switching workspaces keeps the open tabs.
//   • A corrupt persisted payload is discarded gracefully (fresh blank tab,
//     page still functional and re-persisting).
//
// Desktop-browser project only.
// ─────────────────────────────────────────────────────────────────────────────

let wsA = '';
let wsB = '';

test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  wsA = await seedWorkspace(ctx, base);
  wsB = await seedWorkspace(ctx, base);
  await ctx.dispose().catch(() => {});
});

test.beforeEach(async ({ page }, testInfo) => {
  test.skip(testInfo.project.name !== 'desktop-browser', 'desktop-browser only');
  await page.addInitScript((wsId) => {
    if (!localStorage.getItem('otto_workspace')) localStorage.setItem('otto_workspace', wsId as string);
    localStorage.setItem('otto_rail_expanded', '0');
  }, wsA);
});

const urlInput = (page: Page) => page.getByLabel('Request URL');
// exact: the tree's "Filter by HTTP method" chips also match a loose label.
const methodSelect = (page: Page) => page.getByLabel('HTTP method', { exact: true });
const tabs = (page: Page) => page.locator('.req-tab');

/** Give the store's debounced localStorage write time to land. */
async function settleWrite(page: Page): Promise<void> {
  await page.waitForTimeout(450);
}

async function switchWorkspace(page: Page, wsId: string): Promise<void> {
  await page.evaluate((id) => localStorage.setItem('otto_workspace', id as string), wsId);
  await page.reload();
  await openApiEditor(page);
}

test('open tabs + active index survive a reload', async ({ page }) => {
  await openApiEditor(page);
  await expect(tabs(page)).toHaveCount(1);

  // Tab 1: POST https://example.com/one with a custom header.
  await methodSelect(page).selectOption('POST');
  await urlInput(page).fill('https://example.com/one');
  await page.getByRole('tab', { name: /^Headers/ }).click();
  await page.getByRole('button', { name: 'Add header' }).click();
  await page.locator('.kv-row .kv-key').last().fill('X-Persist');
  await page.locator('.kv-row .kv-val').last().fill('yes');

  // Tab 2: GET https://example.com/two (stays active).
  await page.locator('.req-tab-new').click();
  await expect(tabs(page)).toHaveCount(2);
  await urlInput(page).fill('https://example.com/two');

  await settleWrite(page);
  await page.reload();
  await openApiEditor(page);

  // Both tabs restored; the second one still active with its URL.
  await expect(tabs(page)).toHaveCount(2);
  await expect(tabs(page).nth(1)).toHaveClass(/active/);
  await expect(urlInput(page)).toHaveValue('https://example.com/two');

  // Tab 1 restored wholesale: method, URL and the nested header row.
  await tabs(page).first().click();
  await expect(methodSelect(page)).toHaveValue('POST');
  await expect(urlInput(page)).toHaveValue('https://example.com/one');
  await page.getByRole('tab', { name: /^Headers/ }).click();
  await expect(page.locator('.kv-row .kv-key').last()).toHaveValue('X-Persist');
  await expect(page.locator('.kv-row .kv-val').last()).toHaveValue('yes');
});

test('a closed tab stays closed after reload', async ({ page }) => {
  await openApiEditor(page);
  await urlInput(page).fill('https://example.com/keep-1');
  await page.locator('.req-tab-new').click();
  await urlInput(page).fill('https://example.com/drop');
  await page.locator('.req-tab-new').click();
  await urlInput(page).fill('https://example.com/keep-2');
  await expect(tabs(page)).toHaveCount(3);

  // Close the middle tab, then reload.
  await tabs(page).nth(1).locator('.req-tab-close').click();
  await expect(page.getByRole('dialog')).toContainText('unsaved changes');
  await page.getByRole('button', { name: 'Cancel', exact: true }).click();
  await expect(tabs(page)).toHaveCount(3);
  await tabs(page).nth(1).locator('.req-tab-close').click();
  await page.getByRole('button', { name: 'Discard changes', exact: true }).click();
  await expect(tabs(page)).toHaveCount(2);
  await settleWrite(page);
  await page.reload();
  await openApiEditor(page);

  await expect(tabs(page)).toHaveCount(2);
  // A restored named request keeps its name when its URL is edited.
  // Verify the persisted addresses, including their order.
  for (const [index, slug] of ['keep-1', 'keep-2'].entries()) {
    await tabs(page).nth(index).locator('.req-tab-main').click();
    await expect(urlInput(page)).toHaveValue('https://example.com/' + slug);
  }
});

test('a workspace switch keeps the open tabs (app-wide)', async ({ page }) => {
  await openApiEditor(page);
  await urlInput(page).fill('https://a.example.com/kept');
  await settleWrite(page);

  // B shows the same tab, and an edit there is the same tab's.
  await switchWorkspace(page, wsB);
  await expect(tabs(page)).toHaveCount(1);
  await expect(urlInput(page)).toHaveValue('https://a.example.com/kept');
  await urlInput(page).fill('https://b.example.com/edited-in-B');
  await settleWrite(page);

  await switchWorkspace(page, wsA);
  await expect(tabs(page)).toHaveCount(1);
  await expect(urlInput(page)).toHaveValue('https://b.example.com/edited-in-B');
});

test('corrupt persisted payload is discarded gracefully', async ({ page }) => {
  // Inject the corrupt payload ONCE (init scripts rerun on reload; a second
  // injection would clobber the recovered state this test re-persists).
  await page.addInitScript((wsId) => {
    if (localStorage.getItem('e2e_corrupt_injected')) return;
    localStorage.setItem('e2e_corrupt_injected', '1');
    localStorage.setItem(`otto_api_tabs_v1:${wsId}`, '{not json!!');
  }, wsA);
  await openApiEditor(page);

  // Fresh blank tab, page functional.
  await expect(tabs(page)).toHaveCount(1);
  await expect(urlInput(page)).toHaveValue('');

  // And persistence works again from here on.
  await urlInput(page).fill('https://example.com/recovered');
  await settleWrite(page);
  await page.reload();
  await openApiEditor(page);
  await expect(urlInput(page)).toHaveValue('https://example.com/recovered');
});
