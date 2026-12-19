import { test, expect } from '@playwright/test';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';
import { setup, shoot } from './threadsReviewNotesFixture';

// Review notes by touch on every phone and tablet: a tapped line number opens
// the note box (a sheet on a phone, inline in the details panel on a tablet)
// and it stays above the on-screen keyboard, Save included.

test.use({ serviceWorkers: 'block' });
const MOBILE = /^(iphone-|ipad-|android-)/;

test('phone: tap a line number → the note box is a sheet above the keyboard', async ({ page }, info) => {
  test.skip(!MOBILE.test(info.project.name), 'phones and tablets');
  // Start explicitly closed. A tablet measures its inbox after first paint
  // and carries an already-open desktop panel into a sheet.
  await setup(page, { inspector: false });
  await page.goto('/#/threads/notes-alpha');
  await expect(page.getByTestId('runtime-thread-notes-alpha')).toBeVisible({ timeout: 30_000 });
  const toggle = page.getByTestId('open-side-panel');
  await expect(toggle).toBeVisible({ timeout: 30_000 });
  if ((await toggle.getAttribute('aria-expanded')) !== 'true') await toggle.tap();
  const changesTab = page.getByTestId('threads-tab-changes');
  if (await changesTab.isVisible()) await changesTab.tap();
  const tab = page.getByTestId('inspector-changes-tab');
  const line = tab.getByRole('button', { name: 'Note on src/a.ts new line 9', exact: true });
  await expect(line).toBeVisible({ timeout: 30_000 });
  await line.scrollIntoViewIfNeeded();
  await line.tap();
  const input = page.getByTestId('diff-note-input');
  await expect(input).toBeVisible();
  // The keyboard takes its share of the screen: the box and Save stay in sight.
  const { width: w, height: h } = page.viewportSize()!;
  await page.setViewportSize({ width: w, height: w > h ? h - 180 : Math.round(h * 0.55) });
  await expectFullyInViewport(page, input, 'note box with the keyboard up');
  await input.fill('From the phone.');
  await expectFullyInViewport(page, page.getByTestId('diff-note-save'), 'Save with the keyboard up');
  await shoot(page, `review-notes-${info.project.name}`);
  await page.getByTestId('diff-note-save').tap();
  await expect(input).toHaveCount(0);
  await page.setViewportSize({ width: w, height: h });
  await expect(tab.getByTestId('diff-note')).toContainText('From the phone.');
  await expectNoHorizontalOverflow(page);
});

test('an unfinished touch review can be continued after returning to the thread', async ({ page }, info) => {
  test.skip(!MOBILE.test(info.project.name), 'phones and tablets');
  await setup(page, { inspector: false });
  await page.goto('/#/threads/notes-alpha');
  const tab = page.getByTestId('inspector-changes-tab');
  const open = async () => {
    await expect(page.getByTestId('runtime-thread-notes-alpha')).toBeVisible({ timeout: 30_000 });
    const toggle = page.getByTestId('open-side-panel');
    await expect(toggle).toBeVisible({ timeout: 30_000 });
    if ((await toggle.getAttribute('aria-expanded')) !== 'true') await toggle.tap();
    const changes = page.getByTestId('threads-tab-changes');
    if (await changes.isVisible()) await changes.tap();
    await expect(tab).toBeVisible();
  };
  await open();
  await tab.getByRole('button', { name: 'Note on src/a.ts new line 9' }).tap();
  const input = page.getByTestId('diff-note-input');
  await input.fill('Keep client-side validation 👋');
  await page.reload();
  await open();
  await tab.getByTestId('diff-resume-note').tap();
  await expect(input).toHaveValue('Keep client-side validation 👋');
  const save = page.getByTestId('diff-note-save');
  await expectFullyInViewport(page, save, 'Save in the recovered note sheet');
  await save.tap();
  await expect(tab.getByTestId('diff-note')).toContainText('Keep client-side validation 👋');
  await expect(tab.getByTestId('diff-resume-note')).toBeHidden();
  await expectFullyInViewport(page, tab.getByTestId('diff-review-send'), 'Review action');
  await expectNoHorizontalOverflow(page);
});
