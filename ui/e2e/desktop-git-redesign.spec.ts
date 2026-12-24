import { expect, test, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import type { Finding, Review } from '../src/lib/api/types';
import { openView, pickCommit, pickCommitOption, pickDiffOption, pickSync, remoteSubject, seedCardRepo, stubForge, type CardRepo } from './git-commit-card-fixture';
import { expectNoHorizontalOverflow, openPage } from './helpers';

// The Git page's layout: one sync button that names the next step, one row
// that switches branch and view, Changes as a view with a full-width diff, a
// commit button that says what it does, the pull requests as a table, and a
// review whose findings are each listed once.

test.use({ serviceWorkers: 'block', viewport: { width: 1440, height: 900 } });

test.beforeEach(({}, info) => {
  test.skip(info.project.name !== 'desktop-browser', 'desktop layout');
});

const git = (r: CardRepo, ...a: string[]): string => execFileSync('git', ['-C', r.dir, ...a], { encoding: 'utf8' });
const verb = (page: Page, id: 'fetch' | 'pull' | 'push') => page.locator(`.git-bar [data-verb="${id}"]`);

test('Fetch, Pull and Push follow the branch, down to Publish', async ({ page }) => {
  const r = await seedCardRepo('e2e-redesign-sync');
  await stubForge(page);
  await openPage(page, 'git/' + r.id + '/graph');
  // In step with its upstream: nothing to push.
  await expect(verb(page, 'fetch')).toHaveText('Fetch', { timeout: 30_000 });
  await expect(verb(page, 'pull')).toHaveText('Pull');
  await expect(verb(page, 'push')).toBeDisabled();

  git(r, 'commit', '--allow-empty', '-qm', 'one ahead');
  await page.reload();
  await expect(verb(page, 'push')).toHaveText('Push ↑1', { timeout: 30_000 });
  await expect(verb(page, 'push')).toBeEnabled();

  // The upstream moved too: both counts are there.
  const incoming = git(r, 'commit-tree', 'HEAD~1^{tree}', '-p', 'HEAD~1', '-m', 'theirs').trim();
  git(r, 'update-ref', 'refs/remotes/origin/' + r.branch, incoming);
  await page.reload();
  await expect(verb(page, 'pull')).toHaveText('Pull ↓1', { timeout: 30_000 });
  await expect(verb(page, 'push')).toHaveText('Push ↑1');
  // The pull modes are behind the arrow beside it.
  await page.locator('.git-bar').getByRole('button', { name: 'Pull options', exact: true }).click();
  const menu = page.locator('.ctx-menu');
  for (const name of [/^Pull \(merge\)/, /^Pull \(rebase\)/, /^Pull \(fast-forward only\)/]) await expect(menu.getByRole('menuitem', { name }).or(menu.getByRole('menuitemradio', { name }))).toHaveCount(1);
  await page.keyboard.press('Escape');

  git(r, 'checkout', '-q', '-b', 'feat/unpublished');
  await page.reload();
  await expect(verb(page, 'push')).toHaveText('Publish', { timeout: 30_000 });
  // A failed fetch says so and leaves the others alone.
  await pickSync(page, 'Fetch');
  await expect(page.locator('.toast').first()).toBeVisible();
  await expect(verb(page, 'push')).toHaveText('Publish');
});

test('one row switches branch and view; Changes gives the diff the page', async ({ page }) => {
  const r = await seedCardRepo('e2e-redesign-changes');
  const base = Array.from({ length: 40 }, (_, i) => 'line ' + (i + 1));
  const put = (lines: string[]): void => writeFileSync(join(r.dir, 'long.txt'), lines.join('\n') + '\n');
  put(base);
  git(r, 'add', 'long.txt');
  git(r, 'commit', '-qm', 'long file', '--', 'long.txt');
  put(base.map((l, i) => (i === 2 ? 'first edit' : i === 34 ? 'second edit' : l)));
  await stubForge(page);
  await openPage(page, 'git/' + r.id + '/graph');

  const bar = page.locator('.git-bar');
  await expect(bar.getByRole('button', { name: 'Switch branch, current branch ' + r.branch })).toBeVisible({ timeout: 30_000 });
  await expect(bar.getByRole('tab')).toHaveText([/^\s*Changes\s*3\s*$/, 'History', /^\s*Pull requests/, 'Review']);
  await expect(bar.getByRole('button', { name: 'New branch', exact: true })).toBeVisible();
  await expect(bar.getByRole('button', { name: 'Stash', exact: true })).toBeVisible();

  // The tab, or History's first row and then Open in Changes.
  await expect(page.locator('.wip-row')).toContainText('3 uncommitted files');
  await page.locator('.wip-row').click();
  await expect(page.getByTestId('git-detail').locator('.wip-panel')).toBeVisible();
  await page.getByTestId('git-detail').getByRole('button', { name: 'Open in Changes' }).click();
  await expect(bar.getByRole('tab', { name: /^Changes/ })).toHaveAttribute('aria-selected', 'true');
  await expect(page.locator('.refs-panel, .graph-row')).toHaveCount(0);

  const panel = page.locator('.wip-panel');
  await panel.locator('.wp-name').filter({ hasText: 'long.txt' }).click();
  const headers = panel.locator('.wp-diff .hunk-header');
  await expect(headers).toHaveCount(2);
  await expect(headers.first()).toContainText('Lines 1 to 6');
  const [whole, list, diff] = await Promise.all([page.locator('.gitpage'), panel.locator('.wp-scroll'), panel.locator('.wp-diff')].map(async (l) => (await l.boundingBox())!));
  expect(diff.x, 'the diff is beside the files').toBeGreaterThanOrEqual(list.x + list.width - 1);
  expect(list.width + diff.width, 'the two fill the page').toBeGreaterThan(whole.width * 0.95);
  expect(diff.width).toBeGreaterThan(list.width * 2);
  await expectNoHorizontalOverflow(page);

  // Leaving a part out can fail half way: nothing stays staged behind it.
  await page.route('**/api/v1/repos/*/stage-hunk', (x) => x.fulfill({ status: 409, json: { code: 'conflict', message: 'the file changed since the diff was shown' } }), { times: 1 });
  await headers.nth(1).getByRole('button', { name: 'Leave this part out' }).click();
  await expect(page.locator('.toast.error').first()).toBeVisible();
  expect(git(r, 'diff', '--cached', '--name-only')).toBe('');
  await expect(headers).toHaveCount(2);

  // One part is left out of the commit; the file on disk keeps both.
  await headers.nth(1).getByRole('button', { name: 'Leave this part out' }).click();
  // Both parts are staged for a moment; then the one left out is taken back.
  await expect.poll(() => { const d = git(r, 'diff', '--cached', '--', 'long.txt'); return [d.includes('first edit'), d.includes('second edit')]; }).toEqual([true, false]);
  expect(git(r, 'diff', '--', 'long.txt')).toContain('second edit');
  expect(readFileSync(join(r.dir, 'long.txt'), 'utf8')).toContain('second edit');

  // Committing goes to History; the part left out is still there to commit.
  const card = page.getByTestId('commit-card');
  await card.locator('.subject-input').fill('feat: the first part');
  await expect(card.locator('.wc-commit')).toHaveText('Commit 3 files');
  await card.locator('.wc-commit').click();
  await expect(bar.getByRole('tab', { name: 'History' })).toHaveAttribute('aria-selected', 'true', { timeout: 20_000 });
  await expect(page.locator('.graph-row[data-sha]').first()).toContainText('feat: the first part');
  await expect(page.locator('.wip-row')).toContainText('1 uncommitted file');
  expect(git(r, 'show', '--format=', 'HEAD')).not.toContain('second edit');
});

test('the commit button names its files, and remembers Commit and push for the repository', async ({ page }) => {
  const r = await seedCardRepo('e2e-redesign-commit');
  await stubForge(page);
  await openPage(page, 'git/' + r.id + '/changes');
  const card = page.getByTestId('commit-card');
  const primary = card.locator('.wc-commit');
  const summary = card.getByLabel('Commit summary');
  const history = page.locator('.git-views').getByRole('tab', { name: 'History' });
  const change = async (text: string): Promise<void> => {
    writeFileSync(join(r.dir, 'app.txt'), text + '\n');
    await page.reload();
    await openView(page, 'Changes');
    await summary.fill(text, { timeout: 20_000 });
  };

  // The plain button commits, and nothing leaves the machine.
  await summary.fill('feat: stays here', { timeout: 30_000 });
  await expect(primary).toHaveText('Commit 2 files');
  await primary.click();
  await expect(history).toHaveAttribute('aria-selected', 'true', { timeout: 20_000 });
  expect(git(r, 'log', '-1', '--format=%s').trim()).toBe('feat: stays here');
  expect(remoteSubject(r)).toBe('init');

  // Picked once from the arrow, the button says it pushes from then on.
  await change('feat: goes out');
  await expect(primary).toHaveText('Commit 1 file');
  await pickCommit(page, 'Commit and push');
  await expect.poll(() => remoteSubject(r), { timeout: 20_000 }).toBe('feat: goes out');
  await change('feat: goes out too');
  await expect(primary).toHaveText('Commit 1 file and push');
  await primary.click();
  await expect.poll(() => remoteSubject(r), { timeout: 20_000 }).toBe('feat: goes out too');

  // Commit only takes it back.
  await change('feat: stays again');
  await pickCommit(page, 'Commit only');
  await expect.poll(() => git(r, 'log', '-1', '--format=%s').trim(), { timeout: 20_000 }).toBe('feat: stays again');
  await change('feat: next');
  await expect(primary).toHaveText('Commit 1 file');
  expect(remoteSubject(r)).toBe('feat: goes out too');
});

/** A change like a real one: files in several folders, two of one name, one
 *  half staged, one new. */
async function seedMixed(name: string): Promise<CardRepo> {
  const r = await seedCardRepo(name);
  const put = (p: string, text: string): void => {
    mkdirSync(dirname(join(r.dir, p)), { recursive: true });
    writeFileSync(join(r.dir, p), text);
  };
  const code = Array.from({ length: 40 }, (_, i) => `export const value${i} = ${i};`);
  const files = ['src/wallet/index.ts', 'src/bonus/index.ts', 'src/wallet/retry.ts', 'docs/retry.md'];
  for (const f of files) put(f, code.join('\n') + '\n');
  git(r, 'add', ...files);
  git(r, 'commit', '-qm', 'the wallet', '--', ...files);
  git(r, 'push', '-q');
  put('src/wallet/index.ts', code.join('\n').replace('value2 = 2', 'value2 = 20') + '\n');
  put('src/bonus/index.ts', code.join('\n').replace('value9 = 9', 'value9 = 90') + '\n');
  put('src/wallet/retry.ts', code.map((l, i) => (i === 3 ? 'export const attempts = 5;' : i === 30 ? 'export const backoffMs = 250;' : l)).join('\n') + '\n');
  put('src/wallet/backoff.ts', 'export const backoff = (n: number) => 2 ** n * 100;\n');
  return r;
}

test('a small change is plain rows; the diff has one slim header, and ⋯ holds the rest', async ({ page }) => {
  const r = await seedMixed('e2e-redesign-plain');
  await stubForge(page, () => [{ number: 7, title: 'Retry the wallet', state: 'open', author: 'me', source_branch: 'x', target_branch: 'main', url: 'https://github.com/acme/x/pull/7', updated_at: '2026-09-25T08:00:00Z' }]);
  await openPage(page, 'git/' + r.id + '/changes');
  const panel = page.locator('.wip-panel');
  await expect(panel.locator('.wp-file')).toHaveCount(6);
  await expect(panel.locator('.wp-section, .wp-folder')).toHaveCount(0);
  // The two of one name say their folder; the others don't.
  await expect(panel.locator('.wp-name').filter({ hasText: 'index.ts' })).toHaveText([/bonus/, /wallet/]);
  await expect(panel.locator('.wp-name').filter({ hasText: 'backoff.ts' })).not.toContainText('wallet');
  // The count is there before Pull requests was ever opened.
  await expect(page.locator('.git-views').getByRole('tab', { name: /^Pull requests/ })).toContainText('1');

  await panel.locator('.wp-name').filter({ hasText: 'retry.ts' }).click();
  const diff = panel.locator('.wp-diff');
  await expect(diff.locator('.dfile-head')).toHaveText(/src\/wallet\/\s*retry\.ts/);
  await expect(diff.locator('.diff-toolbar')).toHaveCount(0);
  // One number per line in Unified; two beside each other.
  const added = diff.locator('.vrow').filter({ hasText: 'attempts = 5' });
  await expect(added.locator('.gut')).toHaveText(['4']);
  if (process.env.OTTO_E2E_SHOTS) for (const s of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: s });
    await expect(page.locator('html')).toHaveAttribute('data-scheme', s);
    await page.screenshot({ path: `${process.env.OTTO_E2E_SHOTS}/git-plain-${s}.png`, animations: 'disabled' });
  }
  await diff.getByRole('button', { name: 'Side by side', exact: true }).click();
  await expect(diff.locator('.split-vrow').first()).toBeVisible();
  await diff.getByRole('button', { name: 'Unified', exact: true }).click();
  await expect(diff.locator('.split-vrow')).toHaveCount(0);

  // Find in diff: from ⋯, and with the platform's key.
  const find = page.getByRole('textbox', { name: 'Search query' });
  await pickDiffOption(page, /^Find in diff/);
  await expect(find).toBeFocused();
  await page.keyboard.press('Escape');
  await expect(find).toHaveCount(0);
  await page.keyboard.press('ControlOrMeta+f');
  await expect(find).toBeFocused();
  await page.keyboard.press('Escape');

  // Half in, half out: still one row, its box half checked.
  await diff.locator('.hunk-header').nth(1).getByRole('button', { name: 'Leave this part out' }).click();
  await expect(panel.getByTestId('wip-partial')).toHaveCount(1);
  await expect(panel.locator('.wp-file')).toHaveCount(6);
  expect(await panel.getByRole('checkbox', { name: /retry\.ts$/ }).evaluate((el: HTMLInputElement) => el.indeterminate)).toBe(true);
  await expect(diff.getByRole('group', { name: 'Diff side' })).toBeVisible();

  // The tree is a choice in the commit card's ⋯, and it is remembered.
  await pickCommitOption(page, 'Group by folder');
  await expect(panel.locator('.wp-folder').first()).toBeVisible();
  await page.reload();
  await expect(panel.locator('.wp-folder').first()).toBeVisible({ timeout: 30_000 });
  await pickCommitOption(page, 'Group by folder');
  await expect(panel.locator('.wp-folder')).toHaveCount(0);

  if (process.env.OTTO_E2E_SHOTS) {
    await page.emulateMedia({ colorScheme: 'light' });
    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto('/#/git/' + r.id + '/changes');
    await page.reload();
    await expect(panel.locator('.wp-file').first()).toBeVisible({ timeout: 30_000 });
    await page.screenshot({ path: `${process.env.OTTO_E2E_SHOTS}/git-plain-phone.png`, animations: 'disabled' });
    await panel.locator('.wp-name').filter({ hasText: 'retry.ts' }).click();
    await expect(diff.locator('.vrow').first()).toBeVisible();
    await page.screenshot({ path: `${process.env.OTTO_E2E_SHOTS}/git-plain-phone-diff.png`, animations: 'disabled' });
  }
});

const openTable = async (page: Page): Promise<void> => {
  await page.addInitScript(() => localStorage.setItem('otto_mock', '1'));
  await page.goto('/#/git/rep_otto/prs');
  await expect(page.locator('.pr-row')).toHaveCount(5, { timeout: 30_000 });
};
const prRow = (page: Page, n: number) => page.locator(`.pr-row[data-pr="${n}"]`);

test('a repository list read again keeps the view picked since the link', async ({ page }) => {
  const r = await seedCardRepo('e2e-redesign-view-kept');
  await stubForge(page);
  await openPage(page, 'git/' + r.id + '/graph');
  await openView(page, 'Changes');
  await expect(page.locator('.wip-panel')).toBeVisible();
  await page.evaluate(async () => {
    const path = '/src/lib/stores/git.svelte.ts';
    const { git } = await import(/* @vite-ignore */ path);
    git.allRepos = [...git.allRepos];
    await new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)));
  });
  await expect(page.locator('.git-views').getByRole('tab', { name: /^Changes/ })).toHaveAttribute('aria-selected', 'true');
  await expect(page.locator('.wip-panel')).toBeVisible();
});

test('on a phone the uncommitted row’s words and its branch don’t overlap', async ({ page }) => {
  const r = await seedCardRepo('e2e-redesign-phone-row');
  execFileSync('git', ['-C', r.dir, 'checkout', '-q', '-b', 'feature/PLAT-4821-wallet-gateway-retry-backoff']);
  await stubForge(page);
  await page.setViewportSize({ width: 390, height: 844 });
  await openPage(page, 'git/' + r.id + '/graph');
  const row = page.locator('.wip-row');
  await expect(row).toContainText('2 uncommitted files');
  const words = (await row.locator('.commit-info .ci-top').boundingBox())!;
  const branch = (await row.locator('.wip-chip').boundingBox())!;
  expect(words.x + words.width).toBeLessThanOrEqual(branch.x + 1);
  if (process.env.OTTO_E2E_SHOTS) await page.screenshot({ path: `${process.env.OTTO_E2E_SHOTS}/git-phone-history.png` });
});

test('pull requests are a table; a row opens the pull request and the way back keeps the table', async ({ page }) => {
  await openTable(page);
  const table = page.getByRole('table', { name: 'Pull requests', exact: true });
  for (const name of ['Pull request', 'Checks', 'Review', 'Updated']) await expect(table.getByRole('columnheader', { name, exact: true })).toBeVisible();
  // Nothing opens by itself: the table has the page.
  await expect(page.locator('.prd')).toHaveCount(0);
  expect((await table.boundingBox())!.width).toBeGreaterThan((await page.locator('.gitpage').boundingBox())!.width * 0.9);
  await expectNoHorizontalOverflow(page);

  await expect(prRow(page, 51)).toContainText('#51 by you');
  await expect(prRow(page, 51).getByTestId('pr-checks')).toHaveText('1 failed', { timeout: 15_000 });
  await expect(prRow(page, 51).getByRole('button', { name: 'See failure #51', exact: true })).toBeVisible();
  await expect(prRow(page, 50)).toContainText('#50 by ');
  await expect(prRow(page, 50).getByTestId('pr-checks')).toHaveText('Running');
  await expect(prRow(page, 50).getByTestId('pr-review-state')).toHaveText('Waiting for you');
  await expect(prRow(page, 50).getByRole('button', { name: 'Review #50', exact: true })).toBeVisible();
  await expect(prRow(page, 52).getByTestId('pr-checks')).toHaveText('Passed');
  await expect(prRow(page, 52).getByTestId('pr-review-state')).toHaveText('Approved');
  await expect(prRow(page, 52).getByRole('button', { name: 'Merge… #52', exact: true })).toBeVisible();
  await expect(prRow(page, 49).getByTestId('pr-review-state')).toHaveText('Draft');

  // A narrowed table, a pull request opened with the keyboard, and back.
  const search = page.locator('.pr-search');
  await search.fill('VIP');
  await expect(prRow(page, 52)).toHaveCount(0);
  await prRow(page, 50).locator('.tr-main').press('Enter');
  await expect(page.locator('.prd[data-pr="50"]')).toBeVisible({ timeout: 15_000 });
  const comment = page.getByRole('textbox', { name: 'New comment', exact: true });
  await comment.fill('Half a thought');
  await page.getByTestId('pr-all').click();
  await expect(table).toBeVisible();
  await expect(search).toHaveValue('VIP');
  await expect(prRow(page, 50).locator('.tr-main')).toBeFocused();
  // What was being written is still there.
  await prRow(page, 50).locator('.tr-main').click();
  await expect(comment).toHaveValue('Half a thought');
  await comment.fill('');

  // A reload keeps the pull request that was open, and then the table.
  await page.reload();
  await expect(page.locator('.prd[data-pr="50"]')).toBeVisible({ timeout: 30_000 });
  await page.getByTestId('pr-all').click();
  await expect(table).toBeVisible();
  await page.reload();
  await expect(table).toBeVisible({ timeout: 30_000 });
  await expect(page.locator('.prd')).toHaveCount(0);
});

test('a row’s action opens the checks or the merge dialog, and changes nothing by itself', async ({ page }) => {
  await openTable(page);
  await prRow(page, 51).getByRole('button', { name: 'See failure #51', exact: true }).click({ timeout: 15_000 });
  await expect(page.locator('.prd[data-pr="51"]')).toBeVisible({ timeout: 15_000 });
  await expect(page.getByTestId('pr-details-card')).toContainText('lint');
  // The details lie over the page here: Escape puts them away, not the pull request.
  await page.keyboard.press('Escape');
  await expect(page.getByTestId('pr-details-card')).toBeHidden();
  await expect(page.locator('.prd[data-pr="51"]')).toBeVisible();
  await page.getByTestId('pr-all').click();

  await prRow(page, 52).getByRole('button', { name: 'Merge… #52', exact: true }).click({ timeout: 15_000 });
  const dialog = page.getByRole('dialog', { name: /^Merge pull request/ });
  await expect(dialog).toBeVisible({ timeout: 15_000 });
  await dialog.getByRole('button', { name: 'Cancel', exact: true }).click();
  await expect(dialog).toHaveCount(0);
  await page.getByTestId('pr-all').click();
  // Still open, still offered.
  await expect(prRow(page, 52).getByRole('button', { name: 'Merge… #52', exact: true })).toBeVisible();
});

test('a review lists each finding once, with Dismiss and Fix with agent', async ({ page }) => {
  const r = await seedCardRepo('e2e-redesign-review');
  await stubForge(page);
  const now = new Date(Date.now() - 12 * 60_000).toISOString();
  const agent = { model: '', status: 'done' as const, note: '', comment_count: 1, provider: 'claude' };
  const run: Review = {
    id: 'review-once', repo_id: r.id, pr_number: 0, status: 'done', error: null, created_at: now, base: 'main',
    comments: [{ id: 'comment-1', review_id: 'review-once', path: 'app.txt', line: 1, severity: 'bug', body: 'The greeting lost its name', state: 'draft', posted: false, created_at: now }],
    agents: [{ ...agent, name: 'Correctness' }, { ...agent, name: 'Security' }, { ...agent, name: 'Summarizer' }],
  };
  const finding: Finding = {
    id: 'finding-1', review_id: run.id, workspace_id: 'ws', repo_id: r.id, pr_number: null, fingerprint: 'greeting',
    severity: 'high', category: 'Correctness', path: 'app.txt', line: 1, line_end: 1, title: 'The greeting lost its name',
    body: 'The greeting lost its name', evidence: 'app.txt:1', agent_reasoning_summary: '', suggested_fix: null,
    status: 'open', state: 'open', linked_commit: null, linked_test: null, reviewer: 'Correctness', regressed: false,
    requires_human_approval: false, approval_decision: null, approved_by: null, approved_at: null, jira_key: null, jira_url: null,
    produced_by_agent: null, repo_rule_id: null, fix_session_id: null, occurrence_count: 1, created_at: now, updated_at: now,
  };
  await page.route('**/api/v1/repos/*/local-reviews', (x) => x.fulfill({ json: [] }));
  await page.route('**/api/v1/repos/*/local-review', (x) => x.fulfill({ json: run }));
  await page.route('**/api/v1/reviews/review-once/findings', (x) => x.fulfill({ json: [finding] }));
  await page.route('**/api/v1/reviews/review-once/triage', (x) => x.fulfill({ json: { review_id: run.id, comments: [{ comment_id: 'comment-1', finding_id: finding.id }], prior: [] } }));
  let sent: unknown;
  await page.route('**/api/v1/reviews/review-once/handoff', (x) => {
    sent = x.request().postDataJSON();
    return x.fulfill({ status: 503, json: { code: 'upstream', message: 'offline in tests' } });
  });
  let dismissed: unknown;
  await page.route('**/api/v1/findings/finding-1/false-positive', (x) => {
    dismissed = x.request().postDataJSON();
    return x.fulfill({ json: { ...finding, status: 'false_positive' } });
  });

  await openPage(page, 'git/' + r.id + '/graph');
  await openView(page, 'Review');
  await page.getByRole('button', { name: 'Review changes', exact: true }).click();
  const panel = page.locator('.lrp');
  await expect(panel.getByRole('heading', { name: /^Reviewed against main, / })).toBeVisible();
  await expect(panel).toContainText('One list: each finding once, with its actions.');
  await expect(panel.getByRole('button', { name: 'Review again', exact: true })).toBeVisible();

  // One card, and no second list of the same comment under it.
  const card = panel.locator('[data-finding-id="finding-1"]');
  await expect(card).toHaveCount(1);
  await expect(card).toContainText('The greeting lost its name');
  await expect(card).toContainText('found by Correctness');
  await expect(panel.locator('.lrp-chk')).toHaveCount(0);
  await expect(card.getByRole('button', { name: 'Fix with agent', exact: true })).toBeEnabled();

  // The hand-off still sends the review comment that carries the finding.
  await panel.getByRole('button', { name: /^Send to agent \(1\)/ }).click();
  await page.getByRole('menuitem', { name: 'claude', exact: true }).click();
  await expect.poll(() => sent).toEqual({ provider: 'claude', comment_ids: ['comment-1'] });

  // Dismiss asks why before anything changes.
  await card.getByRole('button', { name: 'Dismiss', exact: true }).click();
  const dialog = page.getByRole('dialog', { name: 'Mark false positive' });
  await expect(dialog).toBeVisible();
  expect(dismissed).toBeUndefined();
  await dialog.getByRole('textbox').fill('The name is optional');
  await dialog.getByRole('button', { name: 'Mark false positive', exact: true }).click();
  await expect.poll(() => dismissed).toEqual({ reason: 'The name is optional' });
  await expect(card).toContainText('False positive');
});

/** Each run of removed or added lines on screen, read from the picture without
 *  its text: how far any pixel strays from the block's own colour (0 to 255). */
async function blockSpread(page: Page, scale: number): Promise<number[]> {
  const strips = await page.locator('.wp-diff .dtable').first().evaluate((table) => {
    const floor = table.closest('.wp-diff')!.getBoundingClientRect().bottom;
    const out: { x: number; top: number; bottom: number }[] = [];
    const add = (cells: Element[], xs: (r: DOMRect) => number[]): void => {
      const seen = cells.map((e) => e.getBoundingClientRect()).filter((r) => r.bottom < floor - 4);
      if (seen.length > 2) for (const x of xs(seen[0])) out.push({ x, top: seen[0].top, bottom: seen.at(-1)!.bottom });
    };
    // A row's number, its sign and the far end of its code.
    for (const kind of ['del', 'add']) add([...table.querySelectorAll('.vrow.dline.' + kind)], (r) => [r.left + 5, r.left + 54, r.right - 16]);
    // Side by side a row is as tall as its longer half.
    const rows = [...table.querySelectorAll('.split-vrow')];
    for (const kind of ['del', 'add']) add(rows, () => [rows[0].querySelector('.half.' + kind)!.getBoundingClientRect().right - 16]);
    return out;
  });
  const png = (await page.screenshot({ animations: 'disabled' })).toString('base64');
  return page.evaluate(async ({ png, strips, scale }) => {
    const im = new Image();
    im.src = 'data:image/png;base64,' + png;
    await im.decode();
    const g = Object.assign(document.createElement('canvas'), { width: im.width, height: im.height }).getContext('2d')!;
    g.drawImage(im, 0, 0);
    return strips.map((s) => {
      const y = Math.ceil(s.top * scale) + 2;
      const px = g.getImageData(Math.round(s.x * scale), y, 1, Math.floor(s.bottom * scale) - 2 - y).data;
      return Math.max(...[0, 1, 2].map((c) => { const v = px.filter((_, i) => i % 4 === c); return Math.max(...v) - Math.min(...v); }));
    });
  }, { png, strips, scale });
}

for (const scale of [1, 1.5, 2]) test(`added and removed lines are one even block at ${scale}x`, async ({ browser, baseURL }, info) => {
  test.setTimeout(90_000);
  const r = await seedCardRepo('e2e-redesign-even-' + scale);
  const text = (word: string, wide: number): string => Array.from({ length: 12 }, (_, i) => `${word} ${i} ` + (i % 5 === wide ? 'wide '.repeat(90) : '')).join('\n') + '\n';
  writeFileSync(join(r.dir, 'app.txt'), text('old', 1));
  git(r, 'commit', '-qm', 'lines', '--', 'app.txt');
  writeFileSync(join(r.dir, 'app.txt'), text('new', 3));
  const context = await browser.newContext({ baseURL, storageState: info.project.use.storageState, viewport: { width: 1440, height: 1000 }, deviceScaleFactor: scale, serviceWorkers: 'block' });
  const page = await context.newPage();
  await stubForge(page);
  await openPage(page, 'git/' + r.id + '/changes');
  const diff = page.locator('.wp-diff');
  await expect(diff.locator('.vrow.dline.add').first()).toBeVisible({ timeout: 30_000 });
  await page.addStyleTag({ content: '.dtable * { color: transparent !important; } .dtable .code * { background: none !important; }' });
  const uneven: string[] = [];
  const look = async (what: string, strips: number): Promise<void> => {
    for (const s of ['light', 'dark'] as const) for (const zoom of [1, 1.1, 0.9]) {
      await page.emulateMedia({ colorScheme: s });
      await expect(page.locator('html')).toHaveAttribute('data-scheme', s);
      await page.evaluate((z) => { document.documentElement.style.zoom = String(z); return new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))); }, zoom);
      const spread = await blockSpread(page, scale);
      expect(spread.length, what).toBe(strips);
      // Two levels of 255 are rounding; a line painted twice or missed is over ten.
      if (Math.max(...spread) > 2) uneven.push(`${what}, ${s}, zoom ${zoom}: ${spread.join(' ')}`);
    }
    await page.evaluate(() => { document.documentElement.style.zoom = ''; });
  };
  await look('wrapped', 6);
  await pickDiffOption(page, 'Wrap long lines');
  await expect(diff.locator('.diff-root.nowrap')).toBeVisible();
  await look('not wrapped', 6);
  await pickDiffOption(page, 'Wrap long lines');
  await diff.getByRole('button', { name: 'Side by side', exact: true }).click();
  await expect(diff.locator('.split-vrow').first()).toBeVisible();
  await look('side by side', 2);
  await context.close();
  expect(uneven).toEqual([]);
});
