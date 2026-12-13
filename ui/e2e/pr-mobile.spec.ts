import { test, expect, type Locator, type Page } from '@playwright/test';
import { expectFingerSized, expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';

// The PR workspace on phones and tablets (MOCK mode — ui/src/lib/api/mock-prs.ts).
// A PR must be fully workable on a 6–7" screen: every header action reachable
// (they wrap, never clip), the Code tab's toolbar whole and pinned while the
// diff scrolls (it used to collapse to one row and hide its search row under
// the first file), and nothing scrolls the page sideways.

test.beforeEach(async ({ page }, ti) => {
  test.skip(ti.project.name.startsWith('desktop'), 'phones and tablets');
  await page.addInitScript(() => localStorage.setItem('otto_mock', '1'));
});

/** The element actually on top at `loc`'s centre is `loc` (or inside it). */
async function expectOnTop(page: Page, loc: Locator): Promise<void> {
  const box = await loc.boundingBox();
  expect(box, 'element has a box').not.toBeNull();
  const hit = await loc.evaluate((el, [x, y]) => {
    const top = document.elementFromPoint(x, y);
    return !!top && (el === top || el.contains(top));
  }, [box!.x + box!.width / 2, box!.y + box!.height / 2]);
  expect(hit, 'not covered by another element').toBe(true);
}

test('PR header: every action is on screen and reachable', async ({ page }) => {
  await page.goto('/#/git/rep_otto/pr/51');
  await expect(page.locator('.prd-title')).toBeVisible({ timeout: 15_000 });
  const actions = page.locator('.prd-actions');
  // One primary (the mock's CI fails: Open failed check), one secondary (Review ▾), ⋯ — finger-sized.
  for (const b of [actions.getByTestId('pr-primary'), actions.getByTestId('pr-review'), actions.getByRole('button', { name: 'More pull request actions' })]) {
    await expectFullyInViewport(page, b);
    expect((await b.boundingBox())!.height).toBeGreaterThanOrEqual(44);
  }
  await expect(actions.locator('.btn')).toHaveCount(3);
  // Check out is a visible button on the details card's branch row (ⓘ: the Detail pane, a sheet here).
  // (a phone on its side has room for it inline, already open)
  if (!(await page.getByTestId('pr-checkout').isVisible())) await page.getByTestId('pr-details-toggle').tap();
  await expect(page.getByTestId('pr-checkout')).toBeVisible();
  await page.getByRole('button', { name: 'Close Pull request details' }).tap();
  await expect(page.getByTestId('pr-checkout')).toHaveCount(0);
  await expectNoHorizontalOverflow(page);
  // A phone: everything else on the PR screen takes a finger too (design review 2, H8) —
  // ‹ back, the agent, a tab's ✕, Conversation · Files, Edit, ⋯ and Post comment.
  if ((page.viewportSize()?.width ?? 0) <= 640) {
    const chrome = await page.locator('.prw-pane-toggle:visible, .prw-tab-x:visible').all();
    expect(chrome.length).toBeGreaterThan(0);
    await expectFingerSized(
      ...chrome,
      actions.getByRole('button', { name: 'More pull request actions' }),
      page.getByRole('tab', { name: 'Conversation', exact: true }),
      page.getByRole('tab', { name: 'Files', exact: true }),
      page.getByRole('button', { name: 'Edit the title and description' }),
    );
    const post = page.getByRole('button', { name: 'Post comment' });
    await post.scrollIntoViewIfNeeded();
    expect(Math.round((await post.boundingBox())!.height), 'Post comment height').toBeGreaterThanOrEqual(44);
  }
});

test('Code tab: the toolbar is whole, on top, and stays pinned while scrolling', async ({ page }) => {
  await page.goto('/#/git/rep_otto/pr/51');
  await expect(page.locator('.prd-title')).toBeVisible({ timeout: 15_000 });
  await page.getByRole('tab', { name: 'Files', exact: true }).click();
  await expect(page.locator('.dfile-head').first()).toBeVisible();
  const search = page.getByRole('textbox', { name: /search/i }).first();
  await expect(search).toBeVisible();
  await search.scrollIntoViewIfNeeded();
  await expectOnTop(page, search);
  // Open every file so there is something long to scroll through.
  await page.getByRole('button', { name: /expand all/i }).first().click().catch(() => {});
  const tb = page.locator('.diff-toolbar.pr-toolbar');
  const firstFile = page.locator('.dfile-head').first();
  const before = (await firstFile.boundingBox())!.y;
  // Scroll whatever scrolls the diff (its nearest scrolling ancestor) by a lot.
  await tb.evaluate((el) => {
    for (let p = el.parentElement; p; p = p.parentElement) {
      if (p.scrollHeight > p.clientHeight + 1 && /auto|scroll/.test(getComputedStyle(p).overflowY)) { p.scrollTop += 1500; return; }
    }
  });
  // The files moved up under the toolbar…
  await expect.poll(async () => (await firstFile.boundingBox())?.y ?? -1e9).toBeLessThan(before - 200);
  // …while the toolbar stayed whole, on screen and on top.
  await expectFullyInViewport(page, tb, "diff toolbar");
  await expectOnTop(page, search);
  await expectNoHorizontalOverflow(page);
  // A landscape phone (~380 px tall): the pinned toolbar is one row, and the
  // code keeps the rest of the pane.
  const vp = page.viewportSize()!;
  if (vp.height < 500) {
    const t = (await tb.boundingBox())!;
    expect(t.height, 'pinned toolbar height in landscape').toBeLessThanOrEqual(vp.height * 0.3);
    expect((await diffScrollerBottom(tb)) - (t.y + t.height), 'px of code visible under the pinned toolbar').toBeGreaterThanOrEqual(96);
  }
});

/** Bottom edge (viewport px) of whatever scrolls the diff: its nearest
 *  scrolling ancestor, clipped to the viewport. */
async function diffScrollerBottom(inside: Locator): Promise<number> {
  return inside.evaluate((el) => {
    for (let p = el.parentElement; p; p = p.parentElement) {
      if (p.scrollHeight > p.clientHeight + 1 && /auto|scroll/.test(getComputedStyle(p).overflowY)) {
        return Math.min(p.getBoundingClientRect().bottom, window.innerHeight);
      }
    }
    return window.innerHeight;
  });
}

/** Open PR #51's Code tab (23 files, every one collapsed: > 5 files). */
async function openCode(page: Page): Promise<void> {
  await page.goto('/#/git/rep_otto/pr/51');
  await expect(page.locator('.prd-title')).toBeVisible({ timeout: 15_000 });
  await page.getByRole('tab', { name: 'Files', exact: true }).click();
  await expect(page.locator('.dfile-head').first()).toBeVisible();
}

test('Code tab: step between files, pick one from the sheet, mark it viewed', async ({ page }) => {
  const vp = page.viewportSize();
  test.skip(!vp || (vp.width > 640 && vp.height >= 500), 'the file stepper is the phone\'s (a tablet and a desktop show the Files panel beside the diff)');
  await openCode(page);
  const stepper = page.getByRole('group', { name: 'Files in this pull request' });
  await expect(stepper).toBeVisible();
  // In landscape the PR header fills the short screen and the Code tab's
  // content starts below it — scroll to the toolbar (it then stays pinned).
  await stepper.scrollIntoViewIfNeeded();
  // Every control is a thumb-sized target, fully on screen.
  for (const b of await stepper.getByRole('button').all()) {
    const box = (await b.boundingBox())!;
    expect(box.height, 'touch target height').toBeGreaterThanOrEqual(44);
    expect(box.width, 'touch target width').toBeGreaterThanOrEqual(44);
    await expectFullyInViewport(page, b, 'file stepper control');
  }
  const counter = stepper.getByRole('button', { name: /pick a file/ });
  const fileNo = async (): Promise<number> => Number(/^File (\d+) of 23/.exec((await counter.getAttribute('aria-label')) ?? '')?.[1] ?? -1);
  await expect.poll(fileNo).toBe(1);
  // › and ‹ walk the files in diff order, scrolling the diff to each.
  await stepper.getByRole('button', { name: 'Next file' }).click();
  await expect.poll(fileNo).toBe(2);
  await stepper.getByRole('button', { name: 'Next file' }).click();
  await expect.poll(fileNo).toBe(3);
  await stepper.getByRole('button', { name: 'Previous file' }).click();
  await expect.poll(fileNo).toBe(2);
  await expectNoHorizontalOverflow(page);

  // The counter opens the file tree; a pick closes it and shows that file.
  await counter.click();
  const sheet = page.getByRole('dialog', { name: 'Files' });
  await expect(sheet).toBeVisible();
  await sheet.getByRole('searchbox', { name: 'Filter files' }).fill('player-details');
  await sheet.getByRole('button', { name: /^libs\/data-models\/player-details\.ts,/ }).click();
  await expect(sheet).toBeHidden();
  await expect(stepper.locator('.dfs-name')).toHaveText('player-details.ts');
  await expect(page.locator('[id="dfile-libs/data-models/player-details.ts"] .dfile-head')).toBeInViewport();

  // Viewed by thumb: the stepper's toggle and the file header agree.
  const viewed = stepper.getByRole('button', { name: 'Mark this file viewed' });
  await viewed.click();
  await expect(stepper.getByRole('button', { name: /^Viewed/ })).toHaveAttribute('aria-pressed', 'true');
  await expect(page.getByRole('checkbox', { name: 'Mark libs/data-models/player-details.ts as viewed' })).toBeChecked();
  // Next unviewed moves on to another file.
  await stepper.getByRole('button', { name: 'Next unviewed file' }).click();
  await expect(stepper.locator('.dfs-name')).not.toHaveText('player-details.ts');
  await expectNoHorizontalOverflow(page);
});

test('Code tab: a tap on a line opens its comment composer, clear of the toolbar and the keyboard', async ({ page }, ti) => {
  test.skip(!ti.project.use.hasTouch, 'touch devices');
  await openCode(page);
  // Open the first file and tap one of its added lines (not the gutter).
  await page.locator('.dfile-head').first().click();
  const code = page.locator('.diff-body .vrow.dline.add .code').first();
  await expect(code).toBeVisible();
  await code.tap();
  const box = page.getByRole('textbox', { name: 'Line comment' });
  await expect(box).toBeVisible();
  await box.tap();
  await box.fill('Can this come from config?');
  // Focus brings the whole composer (Comment button too) into the code area:
  // below the pinned toolbar and above the bottom of the diff's scroller.
  // (Geometry, not elementFromPoint: the mock build's own "Mock mode" notice
  // toast can float over any point of a 380 px-tall screen.)
  const tb = page.locator('.prd-code .diff-toolbar.pr-toolbar');
  const send = page.getByRole('button', { name: 'Comment', exact: true });
  await expect(async () => {
    const t = (await tb.boundingBox())!;
    const bottom = await diffScrollerBottom(tb);
    for (const el of [box, send]) {
      const b = (await el.boundingBox())!;
      expect(b.y, 'composer below the pinned toolbar').toBeGreaterThanOrEqual(t.y + t.height - 1);
      expect(b.y + b.height, 'composer above the bottom of the code area').toBeLessThanOrEqual(bottom + 1);
    }
    await expectFullyInViewport(page, box, 'comment composer');
  }).toPass({ timeout: 5_000 });
  // A second tap on the same line keeps the composer (and the typed text).
  await code.tap();
  await expect(box).toHaveValue('Can this come from config?');
  await expectNoHorizontalOverflow(page);
});

test('Files keeps adjacent basenames readable and tools reachable on touch', async ({ page }) => {
  test.skip(page.viewportSize()!.width > 1024, 'desktop layout keeps separate file tools');
  await openCode(page);
  const names = page.locator('.dfile-name');
  await expect(names.first()).toHaveText('vip-program.routes.ts');
  await expect(names.nth(1)).toHaveText('vip-program.routes.spec.ts');
  const clipped = await names.evaluateAll((els) => els.filter((el) => el.scrollWidth > el.clientWidth + 1).map((el) => el.textContent));
  expect(clipped).toEqual([]);
  await expect(page.locator('.prd-stats-compact')).toHaveCount(0);
  const first = page.locator('.dfile-headrow').first();
  await first.getByRole('button', { name: /^File tools for/ }).tap();
  const menu = page.locator('.ctx-menu');
  await expectFullyInViewport(page, menu, 'file actions');
  await expect(menu.getByRole('menuitem', { name: 'Copy path', exact: true })).toBeVisible();
  const open = menu.getByRole('menuitem', { name: 'Open in IDE', exact: true });
  await expect(open).toBeVisible();
  await open.tap();
  await expect(page).toHaveURL(/#\/ide.*vip-program\.routes\.ts/);
});

test('reviewing one file on a phone gives the code room and returns from search and checks', async ({ page }) => {
  test.skip(page.viewportSize()!.width > 640, 'phone layout');
  await page.setViewportSize({ width: 390, height: 844 });
  await openCode(page);
  await page.locator('.dfile-head').first().tap();
  const reader = page.locator('.pr-reading');
  await expect(reader).toContainText('vip-program.routes.ts');
  await expect(reader).toContainText('unresolved');
  await expect(page.getByTestId('pr-review').first()).toBeInViewport();
  const firstCode = page.locator('.diff-body .vrow.dline .code').first();
  await expect(firstCode).toBeVisible();
  if (process.env.OTTO_E2E_SHOTS) await page.screenshot({ path: `${process.env.OTTO_E2E_SHOTS}/pr-reader.png`, scale: 'css' });
  expect((await firstCode.boundingBox())!.y).toBeLessThan(220);
  await reader.getByRole('button', { name: 'Search diff' }).tap();
  await page.getByRole('textbox', { name: /search files/i }).fill('no such result');
  await reader.getByRole('button', { name: 'Close search' }).tap();
  await expect(firstCode).toBeInViewport();
  await page.getByTestId('pr-details-toggle').tap();
  await page.getByRole('button', { name: 'Close Pull request details' }).tap();
  await expect(reader).toContainText('vip-program.routes.ts');
  await expect(firstCode).toBeInViewport();
  await reader.getByRole('button', { name: 'Return to files' }).tap();
  await expect(page.locator('.dfile-head').nth(1)).toBeVisible();
});

test('tablet Files and PR queue retain independent scroll positions and file selection', async ({ page }) => {
  test.skip(page.viewportSize()!.width < 641 || page.viewportSize()!.width > 1024, 'portrait tablet');
  await page.setViewportSize({ width: 834, height: 690 });
  await openCode(page);
  await expect(page.locator('.prw-queue')).toBeHidden();
  const file = page.locator('.prw-files .nav-file').filter({ hasText: 'players-vip.effects.ts' });
  await file.tap();
  await expect(page.locator('.dfile-head[aria-expanded=true]')).toContainText('players-vip.effects.ts');
  if (process.env.OTTO_E2E_SHOTS) await page.screenshot({ path: `${process.env.OTTO_E2E_SHOTS}/pr-tree.png`, scale: 'css' });
  const top = (await file.boundingBox())!.y;
  await page.getByRole('button', { name: 'Back to pull requests' }).tap();
  await expect(page.locator('.pr-row').first()).toBeVisible();
  await page.locator('.pr-row').last().scrollIntoViewIfNeeded();
  const queue = (await page.locator('.pr-row').last().boundingBox())!.y;
  await page.getByRole('button', { name: 'Files in #51' }).tap();
  await expect(file).toBeInViewport();
  expect(Math.round((await file.boundingBox())!.y)).toBe(Math.round(top));
  await expect(page.locator('.dfile-head[aria-expanded=true]')).toContainText('players-vip.effects.ts');
  await page.getByRole('button', { name: 'Back to pull requests' }).tap();
  expect(Math.round((await page.locator('.pr-row').last().boundingBox())!.y)).toBe(Math.round(queue));
});
