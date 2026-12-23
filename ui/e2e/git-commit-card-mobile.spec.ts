import { execFileSync } from 'node:child_process';
import { mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { test, expect } from '@playwright/test';
import { expectFullyInViewport, expectNoHorizontalOverflow, openPage } from './helpers';
import { openChangesAndDraft, openView, pickCommit, pickDiffOption, remoteSubject, seedCardRepo, stubForge, type CardRepo } from './git-commit-card-fixture';

// The commit card on a phone (G1/G5): open Changes from History's
// first row, the composer sits below the files with 44 px targets, and
// Commit and push is in the commit button's arrow.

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
  await openChangesAndDraft(page);
  await page.getByRole('checkbox', { name: /app\.txt$/ }).tap();
  await expect(page.getByTestId('commit-card-included')).toHaveText('1 of 2 included');
  await expect(page.getByRole('checkbox', { name: /notes\.txt$/ })).toBeChecked();
});

test('phone: History → Changes → commit and push', async ({ page }, info) => {
  test.skip(!PHONES.includes(info.project.name), 'phone projects only');
  await stubForge(page);
  await openPage(page, `git/${repo.id}`);
  await openChangesAndDraft(page);
  const primary = page.getByTestId('commit-card').locator('.wc-commit');
  const box = (await primary.boundingBox())!;
  expect(box.height).toBeGreaterThanOrEqual(44);
  await expect(primary).toHaveText('Commit 2 files');
  const arrow = (await page.getByTestId('commit-choices').boundingBox())!;
  expect(Math.min(arrow.width, arrow.height)).toBeGreaterThanOrEqual(44);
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
  // Finger-sized (44 px): the view switch, Customize, ⋯, a file's include box, its
  // name, and the commit card's ⋯ with what acts on every file (design review 2, H8).
  for (const t of [page.locator('.git-views [role="tab"]').first(), page.locator('.gitpage').getByRole('button', { name: 'Customize view' }), page.locator('.gitpage').getByRole('button', { name: 'More actions', exact: true }), page.locator('.wp-check-hit').first(), page.locator('.wp-name').first(), page.getByRole('button', { name: 'Commit options', exact: true })]) {
    const b = (await t.boundingBox())!;
    expect(Math.min(b.width, b.height), await t.evaluate((el) => el.className)).toBeGreaterThanOrEqual(44);
  }
  // Changes is a view, left through the view switch: no ✕ of its own.
  await expect(page.getByRole('button', { name: 'Close the changes panel' })).toHaveCount(0);
  await expect(page.getByRole('button', { name: 'Close Changes' })).toHaveCount(0);
  await pickCommit(page, 'Commit and push');
  await expect.poll(() => remoteSubject(repo), { timeout: 20_000 }).toBe('feat: ship the commit card');
  await expect(page.getByTestId('commit-card-primary')).toHaveAttribute('data-kind', 'create-pr', { timeout: 15_000 });
  // The commit's detail takes the same sheet, with its one Close.
  await expect(page.getByRole('dialog', { name: 'Commit detail' })).toBeVisible();
  const close = page.getByRole('button', { name: 'Close Commit detail', exact: true });
  await expect(close).toHaveCount(1);
  await close.tap();
  // Fetch remains in More actions on phones.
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
  await openChangesAndDraft(page);
  await expect(page.locator('html')).toHaveAttribute('dir', 'rtl');
  await page.getByRole('textbox', { name: 'Commit summary' }).fill('תיקון בדיקת שינויים');
  await expectNoHorizontalOverflow(page);
  await page.setViewportSize({ width: 375, height: 370 });
  await page.locator('.wc-resume').tap();
  await expect(page.getByRole('textbox', { name: 'Commit summary' })).toHaveValue('תיקון בדיקת שינויים');
  const primary = page.getByTestId('commit-card').locator('.wc-commit');
  await primary.scrollIntoViewIfNeeded();
  await expectFullyInViewport(page, primary, 'commit button');
  await page.getByRole('button', { name: 'Back to files', exact: true }).tap();
  await openView(page, 'History');
  const search = page.locator('.gsb-input');
  await search.fill('needle');
  const list = page.getByRole('listbox', { name: 'Matching commits' });
  await expect(list.getByRole('option')).toHaveCount(80);
  await expectFullyInViewport(page, list, 'history search');
  const last = list.getByRole('option').last();
  await last.scrollIntoViewIfNeeded();
  await expect(last).toBeInViewport({ ratio: 0.95 });
  await expectNoHorizontalOverflow(page);
});

test('a short phone shows the code on the first tap and returns to the same file and draft', async ({ page }, info) => {
  test.skip(!PHONES.includes(info.project.name), 'phone projects only');
  const r = await seedCardRepo('e2e-code-' + info.project.name, 'first change\n' + 'edit\n'.repeat(80));
  for (let i = 0; i < 8; i++) writeFileSync(join(r.dir, 'extra' + i + '.txt'), 'more');
  await page.setViewportSize({ width: 812, height: 380 });
  await stubForge(page);
  await openPage(page, 'git/' + r.id + '/changes');
  const summary = page.getByRole('textbox', { name: 'Commit summary' });
  await summary.fill('Keep this draft');
  await summary.evaluate((el: HTMLInputElement) => el.setSelectionRange(4, 4));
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
  // Search is in ⋯; its Escape closes the search, the next one the diff.
  await pickDiffOption(page, /^Find in diff/);
  const search = page.getByPlaceholder(/^Find/).last();
  await expect(search).toBeFocused();
  await search.fill('edit');
  await page.keyboard.press('Escape');
  await expect(search).toBeHidden();
  await expect(diff).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(file).toBeFocused();
  await file.tap();
  await expect(rows.nth(4)).toBeInViewport({ ratio: 0.95 });
  await page.goBack();
  await expect(file).toBeFocused();
  const edit = page.locator('.wc-resume');
  await expect(edit).toContainText('Keep this draft');
  await expect(page.locator('.wp-name').nth(2)).toBeInViewport({ ratio: 0.99 });
  if (process.env.OTTO_E2E_SHOTS) await page.screenshot({ path: `${process.env.OTTO_E2E_SHOTS}/git-return-files-${info.project.name}.png`, scale: 'css' });
  await edit.tap();
  await expect(summary).toBeFocused();
  await expect.poll(() => summary.evaluate((el: HTMLInputElement) => el.selectionStart)).toBe(4);
  await page.setViewportSize({ width: 380, height: 812 });
  await expect(summary).toHaveValue('Keep this draft');
  await expect(primary).toBeInViewport({ ratio: 0.99 });
  await expectNoHorizontalOverflow(page);
});

test('landscape Changes opens with complete rows, with a return from writing the message', async ({ page }, info) => {
  test.skip(!PHONES.includes(info.project.name), 'phone projects only');
  await page.setViewportSize({ width: 667, height: 320 });
  await page.addInitScript(() => localStorage.setItem('otto_mock', '1'));
  await page.goto('/#/git/rep_otto/changes');
  const row = page.locator('.wp-name').first();
  const edit = page.locator('.wc-resume');
  await expect(row).toBeInViewport({ ratio: 0.99 });
  await expect(page.locator('.wp-name').nth(1)).toBeInViewport({ ratio: 0.99 });
  await expect(edit).toBeInViewport({ ratio: 0.99 });
  // Include all and Group by folder are in the commit card's ⋯, once the message is open.
  if (process.env.OTTO_E2E_SHOTS) await page.screenshot({ path: `${process.env.OTTO_E2E_SHOTS}/git-667-list-${info.project.name}.png`, scale: 'css' });
  await edit.tap();
  const summary = page.getByRole('textbox', { name: 'Commit summary' });
  await expect(summary).toBeFocused();
  await summary.fill('Keep my message');
  await page.getByRole('button', { name: 'Commit options', exact: true }).tap();
  for (const name of ['Include all', 'Group by folder']) await expect(page.locator('.ctx-menu').getByText(name, { exact: true })).toBeVisible();
  await page.keyboard.press('Escape');
  await expect(page.locator('.wc-commit')).toBeInViewport({ ratio: 0.99 });
  await expectNoHorizontalOverflow(page);
  if (process.env.OTTO_E2E_SHOTS) await page.screenshot({ path: `${process.env.OTTO_E2E_SHOTS}/git-667-edit-${info.project.name}.png`, scale: 'css' });
  await page.getByRole('button', { name: 'Back to files', exact: true }).tap();
  await expect(row).toBeInViewport({ ratio: 0.99 });
  await expect(edit).toContainText('Keep my message');
  await row.tap();
  await expect(page.locator('.wp-diff')).toBeVisible();
  await page.getByRole('button', { name: /Close diff/ }).tap();
  await expect(row).toBeFocused();
  await edit.tap();
  await expect(summary).toHaveValue('Keep my message');
});

test('nested staging targets own all four corners at 320px', async ({ page }, info) => {
  test.skip(!PHONES.includes(info.project.name), 'phone projects only');
  const r = await seedCardRepo('e2e-checkbox-' + info.project.name);
  mkdirSync(join(r.dir, 'a', 'b', 'c'), { recursive: true });
  // Keep the directories tracked. Git's normal status otherwise groups
  // a wholly untracked subtree into one a/ row, with no nested targets.
  writeFileSync(join(r.dir, 'a/b/c', '.gitkeep'), '');
  execFileSync('git', ['-C', r.dir, 'add', 'a/b/c/.gitkeep']);
  execFileSync('git', ['-C', r.dir, 'commit', '-qm', 'track the nested directory']);
  for (const dir of ['a', 'a/b', 'a/b/c']) writeFileSync(join(r.dir, dir, 'edit.txt'), 'edit');
  await page.setViewportSize({ width: 320, height: 568 });
  await stubForge(page);
  await page.addInitScript(() => localStorage.setItem('otto.git.wip.view', 'tree'));
  await openPage(page, 'git/' + r.id + '/changes');
  for (const [path, count] of [['folder a', 3], ['folder a/b', 2], ['folder a/b/c', 1], ['a/b/c/edit.txt', 1]] as const) {
    const box = page.locator('.wp-check').and(page.getByRole('checkbox', { name: new RegExp(path + '$') })).first();
    for (const [x, y] of [[3, 3], [40, 40], [40, 3], [3, 40]]) {
      await expect(box).toBeEnabled();
      const rect = (await box.boundingBox())!;
      expect(Math.min(rect.width, rect.height)).toBeGreaterThanOrEqual(44);
      const before = await box.isChecked();
      await box.tap({ position: { x, y } });
      await expect(page.locator('.wp-diff')).toHaveCount(0);
      await expect(page.getByTestId('commit-card-included')).toHaveText(before ? `${5 - count} of 5 included` : 'all files included');
      await expect(box).toBeChecked({ checked: !before });
      await expect(box).toBeEnabled();
    }
  }
});

test('review-first layout stages two hunks and returns to the third file across rotation', async ({ page }, info) => {
  test.skip(!PHONES.includes(info.project.name), 'phone projects only');
  const r = await seedCardRepo('e2e-review-' + info.project.name);
  const names = ['app.txt', 'notes.txt', 'third.txt'];
  for (const name of names) writeFileSync(join(r.dir, name), 'before\n');
  execFileSync('git', ['-C', r.dir, 'add', '.']);
  execFileSync('git', ['-C', r.dir, 'commit', '-qm', 'three files']);
  for (const name of names) writeFileSync(join(r.dir, name), 'after ' + name + '\n');
  await stubForge(page);
  await openPage(page, 'git/' + r.id + '/changes');
  await page.getByRole('button', { name: 'Commit options' }).tap();
  await page.getByText('Review files first', { exact: true }).tap();
  const remaining = page.locator('.review-bar span');
  await expect(page.getByTestId('commit-card')).toBeHidden();
  await expect(remaining).toHaveText('3 remaining');
  for (const [i, name] of names.entries()) {
    const header = page.locator('.wp-diff .dfile-head');
    await expect(header).toContainText(name);
    if (i === 2) break;
    const stage = page.locator('.hunk-header').getByRole('button', { name: 'Include this part' });
    await expect(stage).toBeInViewport();
    expect((await stage.boundingBox())!.height).toBeGreaterThanOrEqual(44);
    await stage.tap();
    await expect(remaining).toHaveText((2 - i) + ' remaining');
    await page.getByRole('button', { name: 'Next unstaged file' }).tap();
  }
  await page.setViewportSize({ width: 812, height: 380 });
  await expect(page.locator('.wp-diff .dfile-head')).toContainText('third.txt');
  await expect(remaining).toHaveText('1 remaining');
  await expect(page.locator('.wp-diff .hunk-header')).toBeInViewport();
  if (process.env.OTTO_E2E_SHOTS) await page.screenshot({ path: `${process.env.OTTO_E2E_SHOTS}/git-review-first-${info.project.name}.png`, scale: 'css' });
  await page.getByRole('button', { name: /Close diff/ }).tap();
  await expect(page.locator('.wp-name').filter({ hasText: 'third.txt' })).toBeVisible();
  await page.getByRole('button', { name: 'Finish review and edit commit message' }).tap();
  await expect(page.getByTestId('commit-card-included')).toHaveText('2 of 3 included');
  expect(execFileSync('git', ['-C', r.dir, 'diff', '--cached', '--name-only'], { encoding: 'utf8' }).trim().split('\n')).toEqual(names.slice(0, 2));
});
