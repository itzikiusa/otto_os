import { test, expect } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { expectFullyInViewport, openPage } from './helpers';
import { expectWipFirst, remoteSubject, seedCardRepo, stubForge, type CardRepo } from './git-commit-card-fixture';

// WIP first (G1): a dirty repository opens on History with its WIP row
// selected and the commit card below the files — every file included, the message
// drafted — and ONE primary that moves Commit and push → Create pull request
// → Open pull request (the pushed HEAD commit's next step). Open → read → one click.

const NAME = 'e2e-commit-card';
// The forge is stubbed with page.route: keep the app's service worker out
// of the way (on WebKit its fetches bypass the routes).
test.use({ serviceWorkers: 'block' });

test('dirty repo: History on the WIP row → Commit and push → Create pull request', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser project only');
  // Seeded here, not in beforeAll: every worker of this file runs beforeAll,
  // and a second repo under the same name made the picker open the wrong one.
  const repo: CardRepo = await seedCardRepo(NAME);
  await page.setViewportSize({ width: 1440, height: 900 });
  let open: unknown[] = [];
  await stubForge(page, () => open);
  await openPage(page, 'git');
  await page.locator('.git-tab-new').click();
  const menu = page.locator('.ctx-menu');
  await menu.locator('.ctx-search-input').fill(NAME);
  await menu.getByRole('menuitem', { name: NAME }).first().click();

  await expectWipFirst(page);
  const card = page.getByTestId('commit-card');
  await expectFullyInViewport(page, card, 'commit card');
  const files = (await page.locator('.wip-panel .wp-scroll').boundingBox())!;
  expect.soft((await card.boundingBox())!.y).toBeGreaterThanOrEqual(files.y + files.height - 1);
  // The file count belongs to the WIP row and Changes header.
  await expect(page.getByTestId('git-state')).not.toContainText('files changed');
  await expect(page.locator('.wip-panel .wp-count')).toHaveCount(0);
  // Repository tabs carry words, never a bare status dot.
  await expect(page.locator('.git-tab-dot')).toHaveCount(0);
  // The first file's diff is open beside the list.
  await expect(page.locator('.wip-panel .wp-diff')).toBeVisible();
  // A one-file diff: its file header names it with its counts, the toolbar does not repeat them (review 2, N5).
  await expect(page.locator('.wip-panel .wp-diff .dfile-head').first()).toBeVisible();
  await expect(page.locator('.wip-panel .wp-diff .diff-stats')).not.toContainText(/file|\+1/);
  if (process.env.OTTO_E2E_SHOTS) for (const s of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: s });
    await expect(page.locator('html')).toHaveAttribute('data-scheme', s);
    await page.screenshot({ path: `${process.env.OTTO_E2E_SHOTS}/git-changes-1440-${s}.png`, animations: 'disabled' });
  }
  await page.emulateMedia({ colorScheme: 'light' });
  // One primary; Commit only is the secondary.
  await expect(card.locator('.btn.primary')).toHaveCount(1);
  await expect(card.locator('.wc-commit')).toHaveText(/Commit and push/);
  await expect(card.locator('.wc-commit-only')).toHaveText('Commit only');

  // One click: committed AND pushed to the remote.
  await card.locator('.wc-commit').click();
  await expect.poll(() => remoteSubject(repo), { timeout: 20_000 }).toBe('feat: ship the commit card');

  // History selects the new commit, and offers the next step: the pull request.
  await expect(page.locator('.detail-subject')).toHaveText('feat: ship the commit card', { timeout: 15_000 });
  expect(await page.evaluate((id) => localStorage.getItem(`otto_commit_composer:${id}`), repo.id)).toBeNull();
  const next = page.getByTestId('commit-card-primary');
  await expect(next).toHaveAttribute('data-kind', 'create-pr', { timeout: 15_000 });
  await expect(next).toHaveText(/Create pull request/);
  await next.click();
  const sheet = page.getByRole('dialog', { name: 'New pull request' });
  await expect(sheet).toBeVisible();
  await sheet.getByRole('button', { name: 'Cancel' }).click();

  // Someone else opens the PR (an agent, the forge) — no reload: back on
  // History the card reads it again and offers it (it used to keep "Create").
  open = [{ number: 42, title: 'Ship the commit card', state: 'open', source_branch: repo.branch, target_branch: 'main', url: 'https://github.com/acme/x/pull/42' }];
  await page.locator('.rv-tabs [role="tab"]', { hasText: 'Pull requests' }).click();
  await page.locator('.rv-tabs [role="tab"]', { hasText: 'History' }).click();
  await expect(next).toHaveAttribute('data-kind', 'pr', { timeout: 15_000 });
  // Merged meanwhile: no open PR any more, the card follows.
  open = [];
  await page.locator('.rv-tabs [role="tab"]', { hasText: 'Pull requests' }).click();
  await page.locator('.rv-tabs [role="tab"]', { hasText: 'History' }).click();
  await expect(next).toHaveAttribute('data-kind', 'create-pr', { timeout: 15_000 });
  // With a PR open for the branch the primary opens it (Pull requests view).
  // A reload lands on History's checked-out commit with that step.
  open = [{ number: 42, title: 'Ship the commit card', state: 'open', source_branch: repo.branch, target_branch: 'main', url: 'https://github.com/acme/x/pull/42' }];
  await page.reload();
  await expect(page.locator('.rv-tabs [role="tab"][aria-selected="true"]')).toContainText('History', { timeout: 15_000 });
  await expect(next).toHaveAttribute('data-kind', 'pr', { timeout: 15_000 });
  await expect(next).toHaveText(/Open pull request/);
  await next.click();
  await expect(page.locator('.rv-tabs [role="tab"][aria-selected="true"]')).toContainText('Pull requests');
});

// A clean default branch has no pull-request step: History must not mount
// the step card there (each mount asks the forge for accounts and open PRs).
test('clean main: History opens on HEAD without asking the forge', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser project only');
  const r = await seedCardRepo('e2e-card-clean-main');
  execFileSync('git', ['-C', r.dir, 'stash', 'push', '-q', '-u']);
  execFileSync('git', ['-C', r.dir, 'checkout', '-q', 'main']);
  await stubForge(page);
  const forge: string[] = [];
  page.on('request', (q) => { if (/\/api\/v1\/(git\/accounts|repos\/[^/]+\/prs\?)/.test(q.url())) forge.push(q.url()); });
  await openPage(page, 'git/' + r.id);
  await expect(page.locator('.detail-subject')).toHaveText('init', { timeout: 20_000 });
  await page.waitForTimeout(1500); // ui-guards: allow — a step card would ask the forge now
  expect(forge).toEqual([]);
  await expect(page.getByTestId('commit-card-next')).toHaveCount(0);
});

// "Commit only" on a branch with no upstream: Publish is the next step, so
// the header's Publish carries the accent (it stayed a plain verb).
test('unpublished branch: after Commit only, Publish is the primary', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser project only');
  await page.setViewportSize({ width: 1440, height: 900 });
  const r = await seedCardRepo('e2e-card-unpublished');
  execFileSync('git', ['-C', r.dir, 'branch', '--unset-upstream']);
  await stubForge(page);
  await openPage(page, 'git/' + r.id);
  await expectWipFirst(page);
  await page.getByTestId('commit-card').locator('.wc-commit-only').click();
  await expect(page.locator('.wip-row')).toHaveCount(0, { timeout: 15_000 });
  await expect(page.locator('.git-header .ph-actions').getByRole('button', { name: /^Publish/ })).toHaveClass(/primary/, { timeout: 15_000 });
});

// 1100 px with the right panel open: the Detail pane is a sheet over the
// graph, the diff's layout switch wraps into view in it, and the branches
// keep their list pane.
test('narrow pane: the diff toolbar fits in the Detail sheet and the branches stay listed', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser project only');
  await page.addInitScript(() => { localStorage.setItem('otto_right_open', '1'); localStorage.setItem('otto_right_tab', 'git'); localStorage.setItem('otto_right_width', '300'); });
  await page.setViewportSize({ width: 1100, height: 900 });
  const r = await seedCardRepo('e2e-card-narrow');
  await stubForge(page);
  await openPage(page, 'git/' + r.id);
  // No room beside the graph: History waits for the WIP row's click.
  await page.locator('.wip-row').click();
  const sheet = page.getByRole('dialog', { name: 'Changes' });
  await expect(sheet).toBeVisible();
  await sheet.locator('.wp-name').first().click();
  await expect(page.locator('.wp-diff')).toBeVisible({ timeout: 15_000 });
  await expectFullyInViewport(page, page.locator('.wp-diff').getByRole('button', { name: 'Side by side' }), 'diff layout switch');
  await sheet.getByRole('button', { name: 'Close Changes' }).click();
  await expect(sheet).toHaveCount(0);
  await expect(page.locator('.refs-panel')).toBeVisible();
  await expect(page.locator('.refs-panel')).toContainText(r.branch.split('/').pop()!);
  const changes = page.locator('.git-header [data-verb="changes"]');
  if (await changes.isVisible()) await changes.click();
  else {
    await page.locator('.git-header .ph-more').click();
    await page.getByRole('menuitem', { name: 'Open changes', exact: true }).click();
  }
  await expect(sheet).toBeVisible();
});

test('commit refusal keeps the draft, a later push refusal clears the locally committed message', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser project only');
  const repo = await seedCardRepo('e2e-card-refusals');
  await stubForge(page);
  await page.route('**/api/v1/repos/*/commit', (r) => r.fulfill({
    status: 400, json: { code: 'bad_request', message: 'fixture hook rejected this subject' },
  }), { times: 1 });
  await page.route('**/api/v1/repos/*/push', (r) => r.fulfill({
    status: 502, json: { code: 'upstream', message: 'offline in tests' },
  }));
  await openPage(page, 'git/' + repo.id);
  await expectWipFirst(page);
  const draft = () => page.evaluate((id) => localStorage.getItem(`otto_commit_composer:${id}`), repo.id);
  const commit = page.getByTestId('commit-card').locator('.wc-commit');
  await commit.click();
  await expect(page.getByTestId('commit-failure')).toContainText('fixture hook rejected this subject');
  expect(await draft()).toContain('ship the commit card');
  await page.reload();
  const subject = page.locator('.wip-panel .subject-input');
  await expect(subject).toHaveValue('feat: ship the commit card');
  await subject.fill('feat: revise the message');
  const push = page.waitForResponse('**/api/v1/repos/*/push');
  await commit.click();
  expect((await push).status()).toBe(502);
  expect(await draft()).toBeNull();
  await expect(page.locator('.detail-subject')).toHaveText('feat: revise the message');
  expect(remoteSubject(repo)).toBe('init');
});

test('header and composer share a push preview, and push verifies the new HEAD after committing', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser project only');
  const repo = await seedCardRepo('e2e-card-preview');
  await stubForge(page);
  // Observe the real requests. Intercepting the post-push refresh races
  // Playwright teardown when the remote already contains the new commit.
  const target = `/api/v1/repos/${repo.id}/push-target`;
  let requests = 0;
  page.on('request', (request) => {
    if (new URL(request.url()).pathname === target) requests++;
  });
  const preview = () => page.waitForResponse((r) => new URL(r.url()).pathname === target);
  const [initial] = await Promise.all([preview(), openPage(page, 'git/' + repo.id)]);
  await expectWipFirst(page);
  const original = execFileSync('git', ['-C', repo.dir, 'rev-parse', 'HEAD']).toString().trim();
  expect((await initial.json()).source_sha).toBe(original);
  expect(requests).toBe(1);
  const [verified] = await Promise.all([preview(), page.locator('.wc-commit').click()]);
  await expect.poll(() => remoteSubject(repo)).toBe('feat: ship the commit card');
  const head = execFileSync('git', ['-C', repo.dir, 'rev-parse', 'HEAD']).toString().trim();
  expect(head).not.toBe(original);
  expect((await verified.json()).source_sha).toBe(head);
});

test('the optimistic file count cannot commit or draft against the previous index', async ({ page }, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop-browser project only');
  const repo = await seedCardRepo('e2e-card-staging');
  await stubForge(page);
  await openPage(page, 'git/' + repo.id);
  await expectWipFirst(page);
  let release!: () => void;
  const gate = new Promise<void>((resolve) => { release = resolve; });
  await page.route('**/api/v1/repos/*/stage', async (route) => {
    await gate;
    await route.continue();
  });
  const card = page.getByTestId('commit-card');
  try {
    await page.getByRole('checkbox', { name: /notes\.txt$/ }).click();
    await expect(card.getByTestId('commit-card-included')).toHaveText('1 of 2 included');
    expect(await card.locator('.wc-commit').isDisabled()).toBe(true);
    await expect(card.locator('.wc-commit-only')).toBeDisabled();
    await expect(card.getByTestId('commit-card-draft')).toHaveAttribute('aria-disabled', 'true');
  } finally {
    release();
  }
  await expect(card.locator('.wc-commit')).toBeEnabled();
  await expect(card.getByTestId('commit-card-draft')).not.toHaveAttribute('aria-disabled', 'true');
  // Simulate a newer message saved from a second Otto window while Git is
  // writing this partial commit. Clearing this panel must leave it intact.
  const key = `otto_commit_composer:${repo.id}`;
  await page.route('**/api/v1/repos/*/commit', async (route) => {
    await page.evaluate((k) => localStorage.setItem(k, JSON.stringify({ subject: 'next change', body: '' })), key);
    await route.continue();
  });
  await card.locator('.wc-commit-only').click();
  await expect(page.locator('.detail-subject')).toHaveText('feat: ship the commit card');
  expect(await page.evaluate((k) => localStorage.getItem(k), key)).toContain('next change');
});
