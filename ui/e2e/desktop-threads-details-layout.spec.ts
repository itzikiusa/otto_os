import { test, expect, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { expectNoHorizontalOverflow, openThreadPanel, showThreadList, hideThreadList } from './helpers';
import { ITEMS, mockThread, TURNS } from './threadsReadingFixture';

// The 760 px reading column (RuntimeThread's .rt-col) and the right panel: at
// 1280, 1440, 1600 and 1920 with the thread list open and closed, nothing
// floats over the conversation, and an inline panel stands beside it — the
// messages, the end-of-turn changes card, the composer card — never on it.
// THRC_SHOTS=<dir> keeps the integrated page at 1600 and on a phone.

test.use({ serviceWorkers: 'block' });
let workspaceId = '';

test.beforeAll(async () => {
  const { ctx, base } = await apiCtx();
  workspaceId = await seedWorkspace(ctx, base, 'Details layout WS');
  await ctx.dispose();
});

test.beforeEach(async ({}, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser project only');
});

type Box = { x: number; y: number; width: number; height: number };
const overlaps = (a: Box, b: Box): boolean => a.x < b.x + b.width && b.x < a.x + a.width && a.y < b.y + b.height && b.y < a.y + a.height;

async function shots(page: Page, name: string): Promise<void> {
  const out = process.env.THRC_SHOTS;
  if (!out) return;
  for (const scheme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: scheme });
    await page.screenshot({ path: `${out}/${name}-${scheme}.png`, animations: 'disabled' });
  }
  await page.emulateMedia({ colorScheme: 'light' });
}

test('the thread details never cover the reading column, at any width, list open or closed', async ({ page }) => {
  test.setTimeout(120_000);
  await page.setViewportSize({ width: 1600, height: 1000 });
  await mockThread(page, workspaceId, 'lay-1', ITEMS, TURNS);
  await page.goto('/#/threads/lay-1');
  const thread = page.getByTestId('runtime-thread-lay-1');
  await expect(thread.getByText('Offline edits now survive')).toBeVisible({ timeout: 30_000 });
  await shots(page, 'integrated-1600');
  const list = page.getByTestId('threads-sidebar');
  for (const width of [1280, 1440, 1600, 1920]) {
    for (const listOpen of [true, false]) {
      await page.setViewportSize({ width, height: 1000 });
      if ((await list.isVisible()) !== listOpen) await (listOpen ? showThreadList(page) : hideThreadList(page));
      const where = `${width} list ${listOpen ? 'open' : 'closed'}`;
      const card = page.getByTestId('thread-details-card');
      await expect(card, `${where}: nothing floats while the panel is closed`).toHaveCount(0);
      // The column gets its full measure wherever the page has it.
      const centre = (await page.locator('.th-center-col').boundingBox())!;
      if (width >= 1600) expect(centre.width, `${where}: room for a full column`).toBeGreaterThanOrEqual(760 + 48);
      if (centre.width >= 760 + 48) expect((await thread.locator('.rt-col').boundingBox())!.width).toBeGreaterThanOrEqual(760);

      const panel = await openThreadPanel(page, 'more');
      await expect(panel.getByTestId('thread-details-card')).toBeVisible();
      // Too narrow for both, the panel is a sheet over the page; else it stands
      // beside, whatever the width, and leaves the conversation its floor.
      const sheet = await panel.evaluate((el) => el.classList.contains('sheet'));
      if (width >= 1600) expect(sheet, `${where}: room for both`).toBe(false);
      if (!sheet) {
        expect((await page.locator('.th-center-col').boundingBox())!.width, `${where}: the conversation's floor`).toBeGreaterThanOrEqual(599);
        const p = (await panel.boundingBox())!;
        const parts = [
          thread.locator('.rt-composer'),
          thread.getByTestId('runtime-turn-changes'),
          thread.getByText('Offline edits now survive'),
          thread.locator('[data-testid^="runtime-fold-"]').first(),
        ];
        for (const el of parts) {
          const b = (await el.boundingBox())!;
          expect(overlaps(b, p), `${where}: the conversation runs under the panel`).toBe(false);
        }
      }
      await expectNoHorizontalOverflow(page);
      await page.keyboard.press('Escape');
      await expect(panel).toBeHidden();
    }
  }
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(thread.getByText('Offline edits now survive')).toBeVisible();
  await expectNoHorizontalOverflow(page);
  await shots(page, 'integrated-phone');
});
