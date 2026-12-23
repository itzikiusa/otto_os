// Shared fixture for the commit card specs (desktop-git-commit-card.spec.ts,
// git-commit-card-mobile.spec.ts): a dirty repository whose origin names a
// GitHub URL (so Otto offers pull requests) while pushes land in a local bare
// repository (`remote.origin.pushurl`) — nothing leaves the machine.
import { expect, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { openPage } from './helpers';
import { apiCtx, seedWorkspace, tempDir } from './seed';

export interface CardRepo {
  id: string;
  dir: string;
  bare: string;
  branch: string;
}

export async function seedCardRepo(name: string, edit = 'hello world\n'): Promise<CardRepo> {
  const root = tempDir('otto-e2e-card-');
  const bare = join(root, 'remote.git');
  const dir = join(root, 'work');
  const branch = 'feat/commit-card';
  execFileSync('git', ['init', '-q', '--bare', '-b', 'main', bare]);
  execFileSync('git', ['init', '-q', '-b', 'main', dir]);
  const git = (...a: string[]): void => void execFileSync('git', ['-C', dir, ...a], { stdio: 'ignore' });
  git('config', 'user.email', 'e2e@otto.local');
  git('config', 'user.name', 'E2E');
  git('config', 'commit.gpgsign', 'false');
  writeFileSync(join(dir, 'app.txt'), 'hello\n');
  git('add', '.');
  git('commit', '-q', '-m', 'init');
  git('remote', 'add', 'origin', `https://github.com/acme/${name}.git`);
  git('remote', 'set-url', '--push', 'origin', bare);
  git('push', '-q', '-u', 'origin', 'main');
  git('checkout', '-q', '-b', branch);
  git('push', '-q', '-u', 'origin', branch);
  // The work: one edit and one new file.
  writeFileSync(join(dir, 'app.txt'), edit);
  writeFileSync(join(dir, 'notes.txt'), 'todo\n');
  const { ctx, base } = await apiCtx();
  const wsId = await seedWorkspace(ctx, base);
  const r = await ctx.post(`${base}/api/v1/workspaces/${wsId}/repos`, { data: { path: dir, name } });
  if (!r.ok()) throw new Error(`repo seed failed: ${r.status()} ${await r.text()}`);
  const id = ((await r.json()) as { id: string }).id;
  await ctx.dispose();
  return { id, dir, bare, branch };
}

/** The forge side, offline: a GitHub account (so the PR lookup runs), no open
 *  PR yet, a drafted message, and fetches that never reach github.com. */
export async function stubForge(page: Page, prs: () => unknown[] = () => [], draft = true): Promise<void> {
  await page.route('**/api/v1/git/accounts', (r) => r.fulfill({ json: [{ id: 'acc1', provider: 'github', label: 'me', username: 'me' }] }));
  await page.route(/\/api\/v1\/repos\/[^/]+\/prs\?/, (r) => r.fulfill({ json: { items: prs(), has_more: false, page: 1, per_page: 50 } }));
  if (draft) await page.route('**/draft-commit-message', (r) =>
    r.fulfill({ json: { message: 'feat: ship the commit card\n\n- one primary that follows state', from_staged: true } }),
  );
  await page.route(/\/api\/v1\/repos\/[^/]+\/fetch(\?|$)/, (r) => r.fulfill({ status: 502, json: { code: 'upstream', message: 'offline in tests' } }));
}

/** The commit that reached the bare remote's branch. */
export function remoteSubject(repo: CardRepo): string {
  return execFileSync('git', ['--git-dir', repo.bare, 'log', '-1', '--format=%s', repo.branch]).toString().trim();
}

/** Open one of the repository's views (Changes, History, Pull requests, Review). */
export async function openView(page: Page, name: string): Promise<void> {
  const tab = page.locator('.git-views').getByRole('tab', { name: new RegExp('^' + name) });
  await tab.click();
  await expect(tab).toHaveAttribute('aria-selected', 'true');
}

/** Run one action from the sync button's arrow. */
export async function pickSync(page: Page, name: string): Promise<void> {
  await page.locator('.git-header').getByRole('button', { name: 'Sync options', exact: true }).click();
  await page.locator('.ctx-menu').getByRole('menuitem', { name, exact: true }).click();
}

const pickFrom = async (page: Page, button: string, name: string | RegExp): Promise<void> => {
  await page.locator('.wip-panel').getByRole('button', { name: button, exact: true }).click();
  const menu = page.locator('.ctx-menu');
  await menu.getByRole('menuitem', { name }).or(menu.getByRole('menuitemcheckbox', { name })).click();
};
/** An action of the open diff's ⋯ in Changes. */
export const pickDiffOption = (page: Page, name: string | RegExp): Promise<void> => pickFrom(page, 'Diff options', name);
/** An action of the commit card's ⋯: how to commit, and what acts on the whole file list. */
export const pickCommitOption = (page: Page, name: string | RegExp): Promise<void> => pickFrom(page, 'Commit options', name);

/** Commit through the arrow beside the button (it also becomes what the button
 *  does in this repository from then on). */
export async function pickCommit(page: Page, name: 'Commit only' | 'Commit and push'): Promise<void> {
  await page.getByTestId('commit-card').getByRole('button', { name: 'More ways to commit', exact: true }).click();
  await page.getByRole('menuitem', { name }).click();
}

/** History comes first on every device. Open Changes from its first row and
 *  verify the commit card starts with the changes included and no generated draft. */
export async function openChangesAndDraft(page: Page): Promise<void> {
  await expect(page.locator('.rv-tabs [role="tab"][aria-selected="true"]')).toHaveText('History', { timeout: 15_000 });
  const wip = page.locator('.wip-row');
  await expect(wip).toContainText('2 uncommitted files', { timeout: 15_000 });
  await expect(page.locator('.graph-row[data-sha]').first()).toBeVisible();
  await expect(page.locator('.wip-panel')).toHaveCount(0);
  await wip.click();
  const view = page.locator('.rv-tabs [role="tab"][aria-selected="true"]');
  await expect(view).toContainText('Changes', { timeout: 15_000 });
  const card = page.getByTestId('commit-card');
  await expect(card).toBeVisible();
  // The count is said once, on the Changes tab (design review 2, H4): the card
  // says all is included with the +/− totals beside it, and no
  // lone "+2 −1" line floats between them.
  await expect(view).toContainText('2');
  await expect(card.getByTestId('commit-card-included')).toHaveText('all files included');
  await expect(page.locator('.wip-panel :is(.wp-sec-count, .wp-count)')).toHaveCount(0);
  await expect(card.getByTestId('wip-section-lines')).toHaveText(/\+2\s*−1/);
  await expect(page.locator('.wp-totals')).toHaveCount(0);
  // Nothing drafts by itself; the person asks.
  await expect(card.locator('.subject-input')).toHaveValue('');
  await card.getByRole('button', { name: 'Draft with agent' }).click();
  await expect(card.locator('.subject-input')).toHaveValue('feat: ship the commit card', { timeout: 15_000 });
  await expect(card).toContainText('Drafted from the diff');
}

/** "Draft with agent" against the daemon's real headless draft (the e2e
 *  `claude` is otto-fake-claude): the message streams into the fields with
 *  "Agent drafting… · Cancel" beside it, Cancel keeps what arrived, and the finished
 *  draft commits and pushes. `fake-draft: slow` in the diff paces the
 *  stream (four pieces, 1.5 s apart). */
export async function expectDraftStreams(page: Page, name: string): Promise<void> {
  const repo = await seedCardRepo(name, 'hello world\nfake-draft: slow\n');
  await stubForge(page, () => [], false);
  await openPage(page, `git/${repo.id}/changes`);
  const card = page.getByTestId('commit-card');
  const subject = card.locator('.subject-input');
  const body = card.locator('.body-input');
  const drafting = card.getByTestId('commit-card-drafting');
  const again = async (): Promise<void> => {
    await subject.fill('');
    await body.fill('');
    await card.getByRole('button', { name: 'Draft with agent' }).click();
  };
  await expect(subject).toHaveValue('');
  await again();
  // The subject arrives before the body, while "Agent drafting… · Cancel" shows.
  await expect(subject).toHaveValue('feat(app): greet the world', { timeout: 10_000 });
  await expect(drafting).toBeVisible();
  await expect(body).toHaveValue('');
  await expect(body).toHaveValue('- say hello world', { timeout: 10_000 });
  await expect(drafting).toHaveCount(0);
  await expect(card.locator('.wc-commit')).toBeEnabled();
  // Cancelled mid-stream: what arrived stays.
  await again();
  await expect(subject).toHaveValue('feat(app): greet the world', { timeout: 10_000 });
  await card.getByRole('button', { name: 'Cancel' }).click();
  await expect(drafting).toHaveCount(0);
  await page.waitForTimeout(4000); // ui-guards: allow — proves nothing more streams in after Cancel
  await expect(subject).toHaveValue('feat(app): greet the world');
  await expect(body).toHaveValue('');
  await expect(card).toContainText('Drafted from the diff');
  await pickCommit(page, 'Commit and push');
  await expect.poll(() => remoteSubject(repo), { timeout: 20_000 }).toBe('feat(app): greet the world');
}

/** A requested draft that fails says why in one line, with Retry — and no
 *  error (or Retry) shows before the person asks. */
export async function expectDraftFailureSaysWhy(page: Page, name: string): Promise<void> {
  const repo = await seedCardRepo(name, 'hello world\nfake-draft: fail\n');
  await stubForge(page, () => [], false);
  await openPage(page, `git/${repo.id}/changes`);
  const card = page.getByTestId('commit-card');
  const why = card.getByTestId('load-error');
  await expect(card).toBeVisible({ timeout: 15_000 });
  await expect(why).toHaveCount(0);
  await expect(card.getByRole('button', { name: 'Retry' })).toHaveCount(0);
  await card.getByRole('button', { name: 'Draft with agent' }).click();
  await expect(why).toContainText(/Couldn’t draft the message\. .*Not logged in/, { timeout: 20_000 });
  await expect(card.getByRole('button', { name: 'Draft with agent' })).toHaveCount(0);
  await card.getByRole('button', { name: 'Retry' }).click();
  await expect(why).toContainText('Not logged in', { timeout: 20_000 });
  await expect(card.getByTestId('commit-card-drafting')).toHaveCount(0);
}
