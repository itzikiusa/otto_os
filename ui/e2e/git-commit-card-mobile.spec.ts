import { test, expect } from '@playwright/test';
import { expectFullyInViewport, expectNoHorizontalOverflow, openPage } from './helpers';
import { expectWipFirst, remoteSubject, seedCardRepo, stubForge, type CardRepo } from './git-commit-card-fixture';

// The commit card on a phone (G1/G5): a dirty repository opens on History's
// WIP row (the Detail pane's sheet over the graph), the composer sits
// below the files with 44 px targets, one tap commits and pushes.

// The forge is stubbed with page.route: keep the app's service worker out
// of the way (on WebKit its fetches bypass the routes).
test.use({ serviceWorkers: 'block' });

let repo: CardRepo;

const PHONES = ['iphone-portrait', 'android-phone'];

test.beforeAll(async ({}, info) => {
  if (PHONES.includes(info.project.name)) repo = await seedCardRepo(`e2e-card-${info.project.name}`);
});

// Leaving one file out of "everything included" keeps the rest included (the
// real-device pass: one uncheck left nothing included and staged nothing).
test('phone: leaving one file out keeps the others included', async ({ page }, info) => {
  test.skip(!PHONES.includes(info.project.name), 'phone projects only');
  const r = await seedCardRepo(`e2e-card-out-${info.project.name}`);
  await stubForge(page);
  await openPage(page, `git/${r.id}`);
  await expectWipFirst(page);
  await page.getByRole('checkbox', { name: /app\.txt$/ }).tap();
  await expect(page.getByTestId('commit-card-included')).toHaveText('1 of 2 included');
  await expect(page.getByRole('checkbox', { name: /notes\.txt$/ })).toBeChecked();
});

test('phone: WIP first → one tap commits and pushes', async ({ page }, info) => {
  test.skip(!PHONES.includes(info.project.name), 'phone projects only');
  await stubForge(page);
  await openPage(page, `git/${repo.id}`);
  await expectWipFirst(page);
  const primary = page.getByTestId('commit-card').locator('.wc-commit');
  const box = (await primary.boundingBox())!;
  expect(box.height).toBeGreaterThanOrEqual(44);
  const files = (await page.locator('.wip-panel .wp-scroll').boundingBox())!;
  expect((await page.getByTestId('commit-card').boundingBox())!.y).toBeGreaterThanOrEqual(files.y + files.height - 1);
  await expectNoHorizontalOverflow(page);
  if (process.env.OTTO_E2E_SHOTS) await page.screenshot({ path: `${process.env.OTTO_E2E_SHOTS}/git-changes-${info.project.name}.png`, animations: 'disabled' });
  // …and nothing inside scrolls sideways either (the WIP list did, by the
  // 2 px a touch hit area overhung its section head: a scrollbar over the nav).
  const sideways = await page.locator('.gitpage-body').evaluate((root) =>
    [root, ...root.querySelectorAll<HTMLElement>('*')]
      .filter((el) => /(auto|scroll)/.test(getComputedStyle(el).overflowX) && el.scrollWidth > el.clientWidth + 1)
      .map((el) => `${el.className} ${el.scrollWidth}>${el.clientWidth}`),
  );
  expect(sideways, 'inner horizontal scrollers').toEqual([]);
  // Finger-sized (44 px): the view switch, Customize, ⋯, a file's include box and the
  // Included header's Unstage all / Discard all (design review 2, H8).
  for (const t of [page.locator('.git-views [role="tab"]').first(), page.locator('.gitpage').getByRole('button', { name: 'Customize view' }), page.locator('.gitpage').getByRole('button', { name: 'More actions', exact: true }), page.locator('.wp-check-hit').first(), ...(await page.locator('.wp-sec-btn').all())]) {
    const b = (await t.boundingBox())!;
    expect(Math.min(b.width, b.height), await t.evaluate((el) => el.className)).toBeGreaterThanOrEqual(44);
  }
  // One ✕ on a phone: the sheet's header closes the panel, not a second one inside.
  await expect(page.getByRole('button', { name: 'Close the changes panel' })).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Close Changes' })).toHaveCount(1);
  await primary.tap();
  await expect.poll(() => remoteSubject(repo), { timeout: 20_000 }).toBe('feat: ship the commit card');
  await expect(page.getByTestId('commit-card-primary')).toHaveAttribute('data-kind', 'create-pr', { timeout: 15_000 });
  // The commit's detail takes the same sheet, with its one Close.
  await expect(page.getByRole('dialog', { name: 'Commit detail' })).toBeVisible();
  const close = page.getByRole('button', { name: 'Close Commit detail', exact: true });
  await expect(close).toHaveCount(1);
  await close.tap();
  // Fetch now lives in More actions on both desktop and mobile.
  await page.locator('.gitpage').getByRole('button', { name: 'More actions', exact: true }).tap();
  const fetch = page.getByRole('menuitem', { name: 'Fetch', exact: true });
  await expect(fetch).toBeEnabled();
  expect((await fetch.boundingBox())!.height).toBeGreaterThanOrEqual(44);
});

test('short phone viewport keeps Changes actions and a long history search reachable', async ({ page }, info) => {
  test.skip(!PHONES.includes(info.project.name), 'phone projects only');
  const r = await seedCardRepo(`e2e-card-short-${info.project.name}`);
  await page.addInitScript(() => localStorage.setItem('otto_direction', 'rtl'));
  await stubForge(page);
  await page.route(/\/log\?.*grep=needle/, (route) => route.fulfill({ json: Array.from({ length: 80 }, (_, i) => ({
    sha: i.toString(16).padStart(40, '0'), short_sha: i.toString(16).padStart(7, '0'), subject: `needle ${i}`,
    author: 'Fixture', date: '2026-01-01T00:00:00Z', parents: [], refs: [],
  })) }));
  await openPage(page, 'git/' + r.id);
  await expectWipFirst(page);
  await expect(page.locator('html')).toHaveAttribute('dir', 'rtl');
  await page.getByRole('textbox', { name: 'Commit summary' }).fill('תיקון בדיקת שינויים');
  await expectNoHorizontalOverflow(page);
  await page.setViewportSize({ width: 375, height: 370 });
  const primary = page.getByTestId('commit-card').locator('.wc-commit');
  await primary.scrollIntoViewIfNeeded();
  await expectFullyInViewport(page, primary, 'commit button');
  await page.getByRole('button', { name: 'Close Changes', exact: true }).tap();
  const search = page.locator('.gsb-input');
  await search.fill('needle');
  const list = page.getByRole('listbox', { name: 'Matching commits' });
  await expect(list.getByRole('option')).toHaveCount(80);
  await expectFullyInViewport(page, list, 'history search');
  const last = list.getByRole('button').last();
  await last.scrollIntoViewIfNeeded();
  await expect(last).toBeInViewport({ ratio: 0.95 });
  await expectNoHorizontalOverflow(page);
});

test('a short phone shows the code on the first tap and returns to the same file and draft', async ({ page }, info) => {
  test.skip(!PHONES.includes(info.project.name), 'phone projects only');
  const r = await seedCardRepo('e2e-code-' + info.project.name, 'first change\n' + 'edit\n'.repeat(80));
  await page.setViewportSize({ width: 812, height: 380 });
  await stubForge(page);
  await openPage(page, 'git/' + r.id);
  const summary = page.getByRole('textbox', { name: 'Commit summary' });
  await summary.fill('Keep this draft');
  const file = page.locator('.wp-name').filter({ hasText: 'app.txt' });
  const primary = page.getByTestId('commit-card').locator('.wc-commit');
  await expect(primary).toBeInViewport({ ratio: 0.99 });
  await file.tap();
  const diff = page.locator('.wp-diff');
  const rows = diff.locator('.dl-code, td.code, .vrow .code');
  await expect(rows.nth(4), 'show at least five rows before scrolling').toBeInViewport({ ratio: 0.95 });
  await expectNoHorizontalOverflow(page);
  await diff.getByRole('button', { name: /Close diff/ }).tap();
  await expect(file).toBeFocused();
  await file.press('Enter');
  await expect(diff).toBeFocused();
  const search = diff.getByRole('textbox', { name: 'Search files and diff content' });
  await search.fill('edit');
  await page.keyboard.press('Escape');
  await expect(search).toHaveValue('');
  await page.keyboard.press('Escape');
  await expect(file).toBeFocused();
  await file.tap();
  await expect(rows.nth(4)).toBeInViewport({ ratio: 0.95 });
  await page.goBack();
  await expect(file).toBeFocused();
  await expect(summary).toHaveValue('Keep this draft');
  await expect(primary).toBeInViewport({ ratio: 0.99 });
  await expectNoHorizontalOverflow(page);
});
