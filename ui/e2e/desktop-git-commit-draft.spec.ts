import { expect, test } from '@playwright/test';
import { mkdirSync } from 'node:fs';
import { openPage } from './helpers';
import { expectDraftFailureSaysWhy, expectDraftStreams, seedCardRepo, stubForge } from './git-commit-card-fixture';

// "Draft with agent" on the commit card, end to end with the daemon's
// headless draft (0.5.1 hotfix: it used to drive an interactive agent TUI
// and could hang a minute on a start-up screen before failing).
test.use({ serviceWorkers: 'block' });

// 0.7.1-rc.4, the owner: a draft spends the person's tokens, so it runs only
// when asked — never on open, on a change to the included files, or a reload.
test('the commit message is drafted only on request: one press, one request', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser project only');
  test.setTimeout(120_000); // two slow stand-in drafts (≈6 s each) and two settle waits
  await page.setViewportSize({ width: 1440, height: 900 });
  const shots = process.env.OTTO_E2E_COMMIT_DRAFT_SHOTS;
  if (shots) mkdirSync(shots, { recursive: true });
  const shoot = async (name: string): Promise<void> => {
    if (!shots) return;
    for (const s of ['light', 'dark'] as const) {
      await page.emulateMedia({ colorScheme: s });
      await expect(page.locator('html')).toHaveAttribute('data-scheme', s);
      await page.getByTestId('commit-card').screenshot({ path: `${shots}/commit-draft-${name}-${s}.png`, animations: 'disabled' });
    }
    await page.emulateMedia({ colorScheme: 'light' });
  };
  const repo = await seedCardRepo('e2e-draft-on-request', 'hello world\nfake-draft: slow\n');
  await stubForge(page, () => [], false);
  const drafts: string[] = [];
  const aborted: string[] = [];
  page.on('request', (r) => { if (r.url().includes('/draft-commit-message')) drafts.push(r.method()); });
  page.on('requestfailed', (r) => { if (r.url().includes('/draft-commit-message')) aborted.push(r.url()); });
  await openPage(page, `git/${repo.id}/changes`);
  const card = page.getByTestId('commit-card');
  const subject = card.locator('.subject-input');
  const body = card.locator('.body-input');
  const draft = card.getByRole('button', { name: 'Draft with agent' });
  await expect(card).toBeVisible({ timeout: 20_000 });

  // Open, change the included files — out to nothing included (the control
  // says why, and a press sends nothing), back in — wait, reload: no draft.
  await page.getByRole('checkbox', { name: /app\.txt$/ }).click();
  await expect(card.getByTestId('commit-card-included')).toHaveText('1 of 2 included');
  await page.getByRole('checkbox', { name: /notes\.txt$/ }).click();
  await expect(card.getByTestId('commit-card-included')).toHaveText('0 of 2 included');
  await expect(draft).toHaveAttribute('aria-disabled', 'true');
  await expect(draft).toHaveAttribute('title', 'Include a file to draft a message');
  await draft.click({ force: true }); // aria-disabled: Playwright would wait for it to enable
  await page.getByRole('checkbox', { name: /app\.txt$/ }).click();
  await expect(card.getByTestId('commit-card-included')).toHaveText('1 of 2 included');
  await page.getByRole('checkbox', { name: /notes\.txt$/ }).click();
  await expect(card.getByTestId('commit-card-included')).toHaveText('all files included');
  await expect(draft).not.toHaveAttribute('aria-disabled', 'true');
  await page.waitForTimeout(3000); // ui-guards: allow — an automatic draft would have been sent by now
  await page.reload();
  await expect(card).toBeVisible({ timeout: 20_000 });
  await page.waitForTimeout(3000); // ui-guards: allow — nor after a reload
  expect(drafts, 'no draft request without a press').toEqual([]);
  await expect(subject).toHaveValue('');
  await expect(card.getByTestId('commit-card-drafting')).toHaveCount(0);
  await expect(card.getByRole('button', { name: 'Retry' })).toHaveCount(0);
  await expect(draft).toHaveAttribute('title', /An agent writes a draft message/);
  await shoot('idle');

  // One press: exactly one request; the draft streams in, then sits as an editable draft.
  await draft.click();
  await expect(subject).toHaveValue('feat(app): greet the world', { timeout: 10_000 });
  await expect(card.getByTestId('commit-card-drafting')).toBeVisible();
  await expect(card.getByRole('button', { name: 'Cancel' })).toBeVisible();
  await shoot('drafting');
  await expect(body).toHaveValue('- say hello world', { timeout: 10_000 });
  await expect(card.getByTestId('commit-card-drafting')).toHaveCount(0);
  expect(drafts).toEqual(['POST']);
  await expect(card).toContainText('Drafted from the diff');
  await shoot('drafted');
  await subject.fill('feat(app): greet everyone');
  await expect(subject).toHaveValue('feat(app): greet everyone');
  await expect(page.locator('.wip-panel .wp-file').first()).toBeVisible(); // drafted, not committed

  // Cancel stops the running draft (its request aborts).
  await subject.fill('');
  await body.fill('');
  await draft.click();
  await expect(subject).toHaveValue('feat(app): greet the world', { timeout: 10_000 });
  await card.getByRole('button', { name: 'Cancel' }).click();
  await expect.poll(() => aborted.length, { timeout: 5000 }).toBe(1);
  await expect(card.getByTestId('commit-card-drafting')).toHaveCount(0);
  expect(drafts).toEqual(['POST', 'POST']);
});

test('the draft streams into the card; Cancel keeps what arrived; it commits', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser project only');
  await page.setViewportSize({ width: 1440, height: 900 });
  await expectDraftStreams(page, 'e2e-draft-stream');
});

test('a failed draft says why in one line, with Retry', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser project only');
  await expectDraftFailureSaysWhy(page, 'e2e-draft-fail');
});
