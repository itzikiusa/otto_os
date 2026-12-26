// BR1 accessibility & phone polish verification on local synthetic offline
// JSON / Markdown / HTML fixtures only (no network, credentials, or live data).
import { expect, test, type Page } from '@playwright/test';
import { expectNoHorizontalOverflow } from './helpers';
import { apiCtx, seedWorkspace } from './seed';
import { taskEvidence } from './task-evidence';

test.use({ serviceWorkers: 'block', viewport: { width: 1280, height: 800 } });

const fixture = (name: string, content: string) => ({
  name,
  mimeType: 'text/plain',
  buffer: Buffer.from(content),
});

async function openBrowser(page: Page) {
  const { ctx, base } = await apiCtx();
  const theme = process.env.OTTO_TASK_THEME;
  try {
    const id = await seedWorkspace(ctx, base);
    await page.addInitScript(([wsId, scheme]: [string, string]) => {
      if (window.top !== window) return;
      localStorage.setItem('otto_workspace', wsId);
      localStorage.setItem('otto_firstrun_dismissed', '1');
      localStorage.setItem('otto_rail_expanded', '0');
      if (scheme === 'dark' || scheme === 'light') {
        localStorage.setItem('otto_scheme', scheme);
      }
    }, [id, theme ?? ''] as [string, string]);
  } finally {
    await ctx.dispose();
  }
  if (theme === 'dark' || theme === 'light') {
    await page.emulateMedia({ colorScheme: theme });
  }
  await page.goto('/#/browser');
  await expect(page.getByRole('combobox', { name: 'Address' })).toBeVisible({ timeout: 20_000 });
}

test('BR1 local-file viewer accessibility, dark/light Markdown theme, and 320px/390px phone polish on offline fixtures', async ({ page }) => {
  const errors: string[] = [];
  const leakedRequests: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  page.on('request', (r) => {
    if ((r.url() + (r.postData() ?? '')).includes('br1-offline-sentinel')) {
      leakedRequests.push(`${r.method()} ${r.url()}`);
    }
  });

  await openBrowser(page);
  await page.getByRole('button', { name: 'More browser tools' }).click();
  const chooserPromise = page.waitForEvent('filechooser');
  await page.getByText('Open local file…', { exact: true }).click();

  // 1. Offline JSON fixture with exact 64-bit integer + long unbroken value
  const rawJson = '{"exactId":90071992547409931234,"tag":"br1-offline-sentinel","longToken":"' + 'segment-'.repeat(16) + '"}';
  await (await chooserPromise).setFiles(fixture('offline-status #1.json', rawJson));

  const pane = page.getByRole('region', { name: 'Local file' });
  await expect(pane).toBeVisible({ timeout: 15_000 });
  const pre = pane.locator('pre');
  const scrollRegion = pane.getByRole('textbox', { name: 'offline-status #1.json contents' });
  await expect(pre).toContainText('90071992547409931234');
  await expect(scrollRegion).toHaveAttribute('aria-readonly', 'true');
  await expect(scrollRegion).toHaveAttribute('aria-multiline', 'true');
  await expect(scrollRegion).toHaveAttribute('tabindex', '0');
  await scrollRegion.focus();
  await expect(scrollRegion).toBeFocused();

  // Verify Source/Format toggle updates aria-pressed & scroll-region aria-label cleanly
  const sourceBtn = pane.getByRole('button', { name: 'Source' });
  await expect(sourceBtn).toHaveAttribute('aria-pressed', 'false');
  await expect(sourceBtn).toHaveAttribute('type', 'button');
  await sourceBtn.click();
  await expect(pane.getByRole('button', { name: 'Format' })).toHaveAttribute('aria-pressed', 'true');
  await expect(pane.getByRole('textbox', { name: 'offline-status #1.json source' })).toBeVisible();
  expect(await pre.textContent()).toBe(rawJson);
  await pane.getByRole('button', { name: 'Format' }).click();
  await expect(scrollRegion).toBeVisible();

  // Check phone 390px and narrow 320px layouts for JSON: zero overflow, >=36px touch targets, >=11px text
  for (const width of [390, 320]) {
    await page.setViewportSize({ width, height: 800 });
    await expectNoHorizontalOverflow(page);
    const metrics = await pane.evaluate((root) => {
      const buttons = [...root.querySelectorAll('button')].filter((b) => b.getBoundingClientRect().width > 0);
      const minButtonHeight = Math.min(...buttons.map((b) => b.getBoundingClientRect().height));
      const address = root.querySelector<HTMLInputElement>('input[aria-label="Address"]');
      const addressWidth = address ? address.getBoundingClientRect().width : 0;
      const textEls = [...root.querySelectorAll('strong, span, pre, button')].filter((el) => el.getBoundingClientRect().width > 0 && (el.textContent ?? '').trim().length > 0);
      const minFontPx = Math.min(...textEls.map((el) => Number.parseFloat(getComputedStyle(el).fontSize) || 16));
      return { minButtonHeight, addressWidth, minFontPx };
    });
    expect(metrics.minButtonHeight, `min button height at ${width}px`).toBeGreaterThanOrEqual(35);
    expect(metrics.addressWidth, `usable address input width at ${width}px`).toBeGreaterThanOrEqual(120);
    expect(metrics.minFontPx, `readable font size at ${width}px`).toBeGreaterThanOrEqual(11);
  }
  await page.setViewportSize({ width: 1280, height: 800 });
  await taskEvidence(page, 'br1-json-a11y', true);

  // 2. Invalid JSON warning + Empty Markdown -> announced via global polite live region
  const picker = pane.getByLabel('Choose another local file');
  await picker.setInputFiles(fixture('malformed.json', '{"br1-offline-sentinel":'));
  await expect(pane.locator('.warning')).toContainText('Invalid JSON');
  await expect(page.locator('[aria-live="polite"]').filter({ hasText: 'Invalid JSON' })).toHaveCount(1);

  await picker.setInputFiles(fixture('empty.md', ''));
  await expect(pane.locator('.blank')).toContainText('This file is empty.');
  await expect(page.locator('[aria-live="polite"]').filter({ hasText: 'This file is empty.' })).toHaveCount(1);

  // 3. Offline Markdown fixture with wide table & long code fence -> descriptive iframe title, dark/light scheme, phone zero-overflow
  const md = [
    '# Offline Guide',
    '',
    'Local summary for **br1-offline-sentinel**.',
    '',
    '| Column Alpha | Column Beta | Column Gamma | Column Delta | Column Epsilon |',
    '| --- | --- | --- | --- | --- |',
    '| Value 1 | Value 2 | Value 3 | Value 4 | LongCellValueWithoutSpacesForWrappingCheck |',
    '',
    '```json',
    '{"sample":"' + 'x'.repeat(90) + '"}',
    '```',
  ].join('\n');
  await picker.setInputFiles(fixture('offline-guide.md', md));

  const iframe = pane.locator('iframe');
  await expect(iframe).toBeVisible({ timeout: 15_000 });
  await expect(iframe).toHaveAttribute('title', 'offline-guide.md preview');
  await expect(iframe).toHaveAttribute('sandbox', '');
  const frame = pane.frameLocator('iframe');
  await expect(frame.getByRole('heading', { name: 'Offline Guide' })).toBeVisible({ timeout: 10_000 });
  await expect(frame.locator('strong')).toHaveText('br1-offline-sentinel');

  // Verify iframe honors Otto's active data-scheme (dark vs light)
  const expectedScheme = (await page.locator('html').getAttribute('data-scheme')) ?? 'dark';
  const iframeSrcdoc = (await iframe.getAttribute('srcdoc')) ?? '';
  expect(iframeSrcdoc).toContain(`<meta name="color-scheme" content="${expectedScheme}">`);
  const iframeCs = await iframe.evaluate((el) => getComputedStyle(el).colorScheme);
  expect(iframeCs).toContain(expectedScheme);

  // Narrow 320px + 390px phone checks on Markdown preview (including inside iframe!)
  for (const width of [390, 320]) {
    await page.setViewportSize({ width, height: 800 });
    await expectNoHorizontalOverflow(page);
    const frameOverflow = await frame.locator('body').evaluate((b) => {
      const doc = b.ownerDocument.documentElement;
      return doc.scrollWidth - doc.clientWidth;
    });
    expect(frameOverflow, `Markdown iframe horizontal overflow at ${width}px`).toBeLessThanOrEqual(2);
  }

  // Also check RTL document direction at 390px phone viewport
  await page.setViewportSize({ width: 390, height: 800 });
  await page.evaluate(() => { document.documentElement.dir = 'rtl'; });
  await expectNoHorizontalOverflow(page);
  await page.evaluate(() => { document.documentElement.dir = 'ltr'; });

  await page.setViewportSize({ width: 1280, height: 800 });
  await taskEvidence(page, 'br1-markdown-a11y', true);

  // 4. Local HTML fixture remains sandboxed without scripts and returns cleanly to Browser
  await picker.setInputFiles(fixture('offline-card.html', '<h1>Offline HTML Card</h1><p>br1-offline-sentinel</p>'));
  await expect(iframe).toHaveAttribute('title', 'offline-card.html preview');
  await expect(iframe).toHaveAttribute('sandbox', '');
  await expect(frame.getByRole('heading', { name: 'Offline HTML Card' })).toBeVisible();

  await pane.getByRole('button', { name: 'Back to browser' }).click();
  await expect(pane).toHaveCount(0);
  expect(leakedRequests).toEqual([]);
  expect(errors, errors.join('\n')).toEqual([]);
});
