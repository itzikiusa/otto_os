import { expect, test, type Page } from '@playwright/test';
import {
  PAGES,
  openPage,
  expectNoHorizontalOverflow,
  expectContentHasHeight,
  expectAccessible,
} from './helpers';

// Baseline coverage for EVERY top-level page, run across all device profiles
// (iPhone portrait/landscape, iPad portrait/landscape, iPhone SE) via the
// Playwright projects in playwright.config.ts.
//
// Each page must, on every device:
//   1. render the shell + a content pane that actually has height
//      (catches collapsed-pane bugs: blank terminal, missing DB results)
//   2. not overflow the viewport horizontally
//      (catches clipped-content bugs: Git graph / PR diff running off-screen)
//   3. have no critical or newly introduced serious accessibility violations
//
// Deeper per-page interaction specs (drill-down + tabs) live in their own files.

async function openBaselinePage(page: Page, id: (typeof PAGES)[number]): Promise<void> {
  if (id === 'threads') {
    // Threads keeps background requests active. Wait for its rendered chrome
    // before measuring the page or running axe.
    await page.goto('/#/threads', { waitUntil: 'domcontentloaded' });
    // Phones can open on the list. The detail header shows the current
    // thread's title and, when space allows, a project prefix.
    const header = page.getByTestId('page-header');
    const list = header.getByRole('heading', { level: 1, name: 'Threads', exact: true });
    const detail = header.getByRole('heading', { level: 1, name: /\S/ })
      .filter({ has: page.getByTestId('threads-breadcrumb') });
    await expect(list.or(detail)).toBeVisible();
    return;
  }
  await openPage(page, id);
}

for (const id of PAGES) {
  test.describe(`page: ${id}`, () => {
    test('renders with a sized content pane', async ({ page }) => {
      await openBaselinePage(page, id);
      await expectContentHasHeight(page);
    });

    test('does not overflow horizontally', async ({ page }) => {
      await openBaselinePage(page, id);
      await expectNoHorizontalOverflow(page);
    });

    test('has no critical accessibility violations', async ({ page }) => {
      await openBaselinePage(page, id);
      await expectAccessible(page);
    });
  });
}
