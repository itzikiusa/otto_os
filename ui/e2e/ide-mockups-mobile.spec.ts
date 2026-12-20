import { test, expect } from '@playwright/test';
import { join } from 'node:path';
import { mkdirSync } from 'node:fs';
import { zipSync, strToU8 } from 'fflate';
import { apiCtx, seedWorkspace } from './seed';
import { expectNoHorizontalOverflow } from './helpers';

test('review the second page inside a ZIP on a touch screen, leave feedback and return', async ({ page }, info) => {
  const { ctx, base } = await apiCtx();
  const ws = await seedWorkspace(ctx, base, 'Review ' + info.project.name);
  await ctx.dispose();
  await page.addInitScript(ws => {
    if (window !== window.top) return;
    localStorage.setItem('otto_workspace',ws);
    localStorage.setItem('otto_direction','rtl');
    localStorage.setItem('otto_scheme','dark');
  },ws);
  await page.goto('/#/ide?scratches=mockups');
  const library = page.getByTestId('mockup-library');
  const name = 'Design alternatives with a very long title ' + info.project.name + '.zip';
  const head = '<meta name="viewport" content="width=device-width,initial-scale=1"><style>body{font:16px system-ui;padding:22px;background:#f5f6fa;color:#1f385d}</style>';
  const bytes = zipSync({
    'index.html': strToU8(head + '<h1>First layout</h1>'),
    'views/full page.html': strToU8(head + '<h1>Billing</h1><p>Review your order before payment.</p>'),
  });
  await library.getByTestId('mockup-picker').setInputFiles({ name, mimeType:'application/zip', buffer:Buffer.from(bytes) });
  await library.getByRole('button', { name:'Save and preview' }).click();
  const review = page.getByTestId('mockup-review');
  const button = (name: string) => review.getByRole('button', {name, exact:true});
  const frame = review.frameLocator('iframe');
  await expect(frame.getByRole('heading')).toHaveText('First layout');
  const archive = page.getByTestId('mockup-outline');
  if (!await archive.isVisible()) await button('Browse pages and files').click();
  await archive.getByRole('button',{name:/full page.html/}).click();
  await expect(frame.getByRole('heading')).toHaveText('Billing');
  await expectNoHorizontalOverflow(page);
  await button('Comments').click();
  const input = review.getByRole('textbox', { name:'New comment' });
  await input.fill('Move the total above the button');
  await button('Add comment').click();
  await expect(review.getByRole('article')).toContainText('Move the total above the button');
  await expectNoHorizontalOverflow(page);
  const dir = process.env.OTTO_E2E_SHOTS;
  if (dir) {
    mkdirSync(dir, { recursive:true });
    await page.screenshot({ path: join(dir, 'scratch-comments-' + info.project.name + '.png') });
  }
  await button('Close comments').click();
  await button('Full view').click();
  const bounds = await review.locator('iframe').boundingBox();
  expect(bounds!.width).toBeGreaterThanOrEqual(page.viewportSize()!.width - 2);
  expect(bounds!.height).toBeGreaterThanOrEqual(page.viewportSize()!.height - 2);
  await button('Exit full view').click();
  await button('Close preview').click();
  await expect(review).toHaveCount(0);
  await expectNoHorizontalOverflow(page);
});
