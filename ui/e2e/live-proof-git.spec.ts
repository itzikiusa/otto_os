import { expect, test, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { mkdirSync, realpathSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { closeWindows, liveApi, openWindow, prove, text, type Api, type Win } from './live-proof';
import { daemonDataDir } from './insightsSeed';
import { tempDir } from './seed';

// The Git page, watched in a second window. Every repository is a throwaway
// one below the temp dir; no forge is ever contacted (the PR itself is stubbed).
test.beforeEach(({}, info) => { test.skip(info.project.name !== 'live-proof', 'npx playwright test -c playwright.live-proof.config.ts'); });

interface Repo { id: string; name: string; dir: string; git: (...args: string[]) => void }
let api: Api;
let ws = '';
let n = 0;
test.beforeEach(async () => {
  api = await liveApi();
  ws = (await api.post('/workspaces', { name: 'Live git', root_path: realpathSync(tempDir('otto-e2e-live-ws-')) })).id;
});
test.afterEach(async () => { await closeWindows(); await api?.dispose(); });

/** A repository on disk; `register` adds it to the workspace. */
async function repo(register = true, workspace = ws): Promise<Repo> {
  const dir = realpathSync(tempDir('otto-e2e-live-git-'));
  const git = (...args: string[]) => { execFileSync('git', ['-C', dir, ...args], { stdio: 'ignore' }); };
  git('init', '-q', '-b', 'main');
  git('config', 'user.email', 'e2e@otto.local');
  git('config', 'user.name', 'E2E');
  git('config', 'commit.gpgsign', 'false');
  writeFileSync(join(dir, 'a.txt'), 'one\n');
  git('add', '.');
  git('commit', '-q', '-m', 'init');
  const name = `live-git-${++n}-${Date.now().toString(36)}`;
  const id = register ? (await api.post(`/workspaces/${workspace}/repos`, { path: dir, name })).id : '';
  return { id, name, dir, git };
}
const QUIET = { otto_git_auto_fetch: JSON.stringify({ enabled: false }), otto_right_open: '0', otto_nav_all_ws: '0' };
const graphOf = async (browser: import('@playwright/test').Browser, r: Repo): Promise<Win> => {
  const a = await openWindow(browser, `git/${r.id}/graph`, ws, QUIET);
  await expect(a.page.locator('.graph-row').first()).toBeVisible({ timeout: 30_000 });
  return a;
};
const side = (p: Page, name: string) => p.locator(`section.side-section[aria-label="${name}"] .ssh-count`);
const count = async (p: Page, name: string): Promise<number> => Number(await side(p, name).innerText());

test('8: a stash made on disk', async ({ browser }) => {
  const r = await repo();
  const a = await graphOf(browser, r);
  await expect(side(a.page, 'Stashes')).toHaveText('0');
  const pop = a.page.locator('[data-verb="pop"]').first();
  await prove({
    row: 'B/G6', what: 'file edited, then git stash push -u in a terminal', a,
    change: async () => { writeFileSync(join(r.dir, 'a.txt'), 'two\n'); r.git('stash', 'push', '-u', '-m', 'made on disk'); },
    shows: async () => (await count(a.page, 'Stashes')) === 1,
    reads: async () => `Stashes ${await text(side(a.page, 'Stashes'))}; Pop ${(await pop.count()) === 0 ? 'not on the toolbar' : (await pop.isDisabled()) ? 'disabled' : 'enabled'}`,
    gap: 'B/G6: repo_status_changed moves no branch, so the stash list and count are not re-read',
  });
  await a.close();
});

test('8: a repository removed in B while its tab is open in A', async ({ browser }) => {
  const r = await repo();
  const a = await graphOf(browser, r);
  const tab = a.page.locator('.git-tab', { hasText: r.name });
  await expect(tab).toBeVisible();
  const b = await openWindow(browser, 'git', ws, QUIET);
  await prove({
    row: 'B/G2', what: 'Remove from Otto pressed in window B', a,
    change: async () => {
      const row = b.page.getByTestId('git-repo-row').filter({ hasText: r.name });
      await row.getByRole('button', { name: /^More for/ }).click();
      await b.page.locator('.ctx-menu').getByRole('menuitem', { name: /^Remove/ }).click();
      await b.page.getByRole('dialog').getByRole('button', { name: /^Remove/ }).click();
      await expect.poll(async () => JSON.stringify(await api.get(`/workspaces/${ws}/repos`)).includes(r.id)).toBe(false);
    },
    shows: async () => (await tab.count()) === 0,
    reads: async () => `tab: ${await text(tab)}; notice: ${await text(a.page.locator('.toast'))}`,
    gap: 'B/G2: reopening the tabs from memory hides the removal, so the tab stays',
  });
  await b.close();
  await a.close();
});

/** A finished review of PR 1 with one open finding and one draft comment. The
 *  PR comes from a stub (no forge); the review is the daemon's own. */
async function reviewed(browser: import('@playwright/test').Browser, findingPath = 'a.txt'): Promise<{ a: Win; review: string; finding: string; comment: string; reopen: () => Promise<void> }> {
  const r = await repo();
  const review = (await api.post(`/workspaces/${ws}/__e2e/review`, { repo_id: r.id, pr_number: 1, status: 'done', agents: [] })).id;
  const finding = (await api.post(`/workspaces/${ws}/__e2e/findings`, { review_id: review, repo_id: r.id, pr_number: 1, path: findingPath, line: 1, title: 'Live finding', body: 'Body', severity: 'high', status: 'open' })).id;
  const comment = `live-${review}`;
  execFileSync('sqlite3', ['-bail', '-cmd', '.timeout 5000', join(daemonDataDir(), 'otto.db'),
    `INSERT INTO pr_review_comments (id, review_id, path, line, severity, body, state, posted, created_at) VALUES ('${comment}', '${review}', 'a.txt', 1, 'bug', 'A drafted comment', 'draft', 0, '2026-09-25T08:00:00Z');`]);
  const a = await openWindow(browser, 'git', ws, { ...QUIET, [`otto_pr_tab_${r.id}_1`]: 'review' });
  const pr = { number: 1, title: 'Live PR', state: 'open', author: 'e2e', source_branch: 'feature/a', target_branch: 'main', url: 'https://example.invalid/pull/1', updated_at: '2026-09-25T08:00:00Z', draft: false, head_sha: 'a'.repeat(40), description_md: '', approved_by: [], reviewers: [], mergeable: true, comments: [] };
  // The PR's own review runs (/prs/1/reviews) go to the daemon; the rest is the forge.
  await a.page.route(/\/api\/v1\/repos\/[^/]+\/prs(\/|\?|$)/, (x) => {
    const path = new URL(x.request().url()).pathname.split('/prs')[1];
    if (path === '/1/reviews' || path === '/1/review') return x.fallback();
    const json = path === '/1' ? pr
      : path === '' ? { items: [pr], page: 1, per_page: 30, has_more: false }
      : path === '/1/diff' ? { files: [] }
      : path === '/1/checks' ? { checks: [], ci: { total: 0, passed: 0, failed: 0, state: 'none', url: null } }
      : path === '/1/readiness' ? { ci_status: 'none', approvals: 0, mergeable: true, conflicts: false, review: null, unpushed: null, branch_freshness: 'unknown' }
      : [];
    return x.fulfill({ json });
  });
  // The page offers pull requests only for a repository with a forge and an account.
  const forge = { remote_url: 'https://github.com/otto-test/live.git', provider: 'github', forge: 'github', git_account_id: 'fixture' };
  await a.page.route(/\/api\/v1\/(git|workspaces\/[^/]+)\/repos(\?|$)/, async (x) => {
    if (x.request().method() !== 'GET') return x.continue();
    const res = await x.fetch();
    const body = await res.json();
    return x.fulfill({ response: res, json: Array.isArray(body) ? body.map((v: { id?: string }) => (v.id === r.id ? { ...v, ...forge } : v)) : body });
  });
  await a.page.reload();
  await expect(a.page.locator('.shell')).toBeVisible({ timeout: 60_000 });
  const reopen = async (): Promise<void> => {
    await expect(a.page.locator('.rp-comment').first()).toBeVisible({ timeout: 30_000 });
    await expect(a.page.locator('.mg-readiness')).toContainText('finding', { timeout: 30_000 });
  };
  await a.page.evaluate((h) => { location.hash = h; }, `#/git/${r.id}/pr/1`);
  await reopen();
  return { a, review, finding, comment, reopen };
}

// Dismissing a finding also declines the draft comment on the same line, and
// that announces the review. Without such a draft only the finding is announced.
for (const linked of [true, false]) {
  test(`8: merge readiness after a finding ${linked ? 'with a draft comment' : 'without a draft comment'} changes`, async ({ browser }) => {
    const { a, finding, reopen } = await reviewed(browser, linked ? 'a.txt' : 'other.txt');
    const box = a.page.locator('.mg-readiness');
    const board = a.page.locator(`[data-finding-id="${finding}"]`);
    await expect(box).toContainText('1 open finding');
    await prove({
      row: `B/G17, ${linked ? 'draft comment on the same line' : 'no draft comment'}`, what: 'the finding marked a false positive over REST', a, reopen,
      change: () => api.post(`/findings/${finding}/false-positive`, { reason: 'Checked by hand' }),
      shows: async () => (await box.innerText()).includes('No open findings'),
      reads: async () => `readiness: ${await text(box)}; board: ${await text(board.locator('.fb-card-top'))}`,
      gap: linked ? undefined : 'B/G17: finding_updated is not read by the readiness box',
    });
    await a.close();
  });
}

test('8: a review comment declined elsewhere', async ({ browser }) => {
  const { a, comment, reopen } = await reviewed(browser);
  const card = a.page.locator('.rp-comment').first();
  await expect(card.getByTestId('rp-post-comment')).toBeVisible();
  await prove({
    row: 'B/G16', what: 'the draft comment declined over REST', a, reopen,
    change: () => api.post(`/pr-review-comments/${comment}/decline`),
    shows: async () => (await card.innerText()).includes('declined'),
    reads: () => text(card),
    gap: 'B/G16: declining a comment sends no review_changed, so A still offers to post it',
  });
  await a.close();
});

const landing = (w: Win, name: string) => w.page.getByTestId('git-repo-row').filter({ hasText: name });

test('extra G1: a repository added to another workspace', async ({ browser }) => {
  const here = await repo();
  const other = (await api.post('/workspaces', { name: 'Live git other', root_path: realpathSync(tempDir('otto-e2e-live-ws-')) })).id;
  const a = await openWindow(browser, 'git', ws, QUIET);
  await expect(landing(a, here.name)).toBeVisible({ timeout: 30_000 });
  let added = 'not-added-yet';
  await prove({
    row: 'B/G1', what: 'POST /workspaces/{other}/repos', a,
    change: async () => { added = (await repo(true, other)).name; },
    shows: async () => (await landing(a, added).count()) > 0,
    reads: async () => `${await a.page.getByTestId('git-repo-row').count()} rows`,
    gap: 'B/G1: the cue names the other workspace and is dropped, though the page lists every workspace',
  });
  await a.close();
});

test('extra G3: a repository registered by detection', async ({ browser }) => {
  const here = await repo();
  const found = await repo(false);
  const a = await openWindow(browser, 'git', ws, QUIET);
  await expect(landing(a, here.name)).toBeVisible({ timeout: 30_000 });
  const leaf = found.dir.split('/').at(-1)!;
  await prove({
    row: 'B/G3', what: 'POST /workspaces/{id}/repos/detect', a,
    change: () => api.post(`/workspaces/${ws}/repos/detect`, { path: found.dir }),
    shows: async () => (await landing(a, leaf).count()) > 0,
    reads: async () => `${await a.page.getByTestId('git-repo-row').count()} rows`,
    gap: 'B/G3: repos/detect sends no cue',
  });
  await a.close();
});

test('extra G7: a worktree added on disk', async ({ browser }) => {
  const r = await repo();
  const a = await graphOf(browser, r);
  await expect(side(a.page, 'Worktrees')).toHaveText('1');
  await prove({
    row: 'B/G7', what: 'git worktree add -b wt in a terminal', a,
    change: async () => { r.git('worktree', 'add', '-q', '-b', 'wt', `${r.dir}-wt`); },
    shows: async () => (await count(a.page, 'Worktrees')) === 2,
    reads: async () => `Worktrees ${await text(side(a.page, 'Worktrees'))}`,
    gap: 'B/G7: .git/worktrees is not watched and a new branch on a known commit reloads nothing',
  });
  await a.close();
});

test('extra G8: a submodule added on disk', async ({ browser }) => {
  const sub = await repo(false);
  const r = await repo();
  const a = await graphOf(browser, r);
  await expect(a.page.locator('.refs-panel')).toBeVisible();
  const subs = async (): Promise<number> => ((await side(a.page, 'Submodules').count()) === 0 ? 0 : count(a.page, 'Submodules'));
  await prove({
    row: 'B/G8', what: 'git submodule add in a terminal', a,
    change: async () => { r.git('-c', 'protocol.file.allow=always', 'submodule', 'add', '-q', sub.dir, 'sub'); },
    shows: async () => (await subs()) === 1,
    reads: async () => `Submodules ${await subs()}`,
    gap: 'B/G8: submodules are read with the graph only',
  });
  await a.close();
});

test('extra G15: a local review started elsewhere', async ({ browser }) => {
  // The reviewers are the e2e fake: it answers from this folder (no files = no findings).
  mkdirSync(join(daemonDataDir(), 'fake-review'), { recursive: true });
  const r = await repo();
  writeFileSync(join(r.dir, 'a.txt'), 'changed\n');
  const a = await openWindow(browser, `git/${r.id}/review`, ws, QUIET);
  const runs = a.page.locator('.lrp-history-toggle, .lrp-running-header');
  await expect(a.page.locator('.rv-tabs')).toBeVisible({ timeout: 30_000 });
  await expect(a.page.getByRole('button', { name: /review/i }).first()).toBeVisible();
  await prove({
    row: 'B/G15', what: 'POST /repos/{id}/local-review', a,
    change: () => api.post(`/repos/${r.id}/local-review`, { base: 'main' }),
    shows: async () => (await runs.count()) > 0,
    reads: () => text(runs),
    gap: 'B/G15: the panel follows only a review it already shows',
  });
  await a.close();
});

// A dropped socket: the change happens while A is cut off, and the time counts
// from the reconnect. The repository list is re-read then, and with it the
// status and the open review, so both heal at once.
for (const auto of [false, true]) {
  test(`12: a file changed while the socket was down, auto-fetch ${auto ? 'on' : 'off'}`, async ({ browser }) => {
    const r = await repo();
    // Auto-fetch has somewhere to fetch from: a bare repository next door.
    const bare = realpathSync(tempDir('otto-e2e-live-bare-'));
    execFileSync('git', ['init', '-q', '--bare', '-b', 'main', bare]);
    r.git('remote', 'add', 'origin', bare);
    r.git('push', '-q', '-u', 'origin', 'main');
    const a = await openWindow(browser, `git/${r.id}/graph`, ws, { ...QUIET, otto_git_auto_fetch: JSON.stringify({ enabled: auto }) });
    await expect(a.page.locator('.graph-row').first()).toBeVisible({ timeout: 30_000 });
    const wip = a.page.locator('.wip-row');
    await expect(wip).toHaveCount(0);
    await prove({
      row: `B/G10, auto-fetch ${auto ? 'on' : 'off'}`, what: 'a tracked file edited on disk while the event socket was cut, then reconnected', a,
      change: () => a.whileCut(async () => { writeFileSync(join(r.dir, 'a.txt'), 'edited while offline\n'); }, async () => (await wip.count()) > 0),
      shows: async () => (await wip.count()) > 0,
      reads: () => text(wip),
    });
    await a.close();
  });
}

test('12: a review finding changed while the socket was down', async ({ browser }) => {
  const { a, finding, reopen } = await reviewed(browser, 'other.txt');
  const card = a.page.locator(`[data-finding-id="${finding}"] .fb-card-top`);
  await expect(card).toContainText('Open');
  await prove({
    row: 'B/G18', what: 'the finding marked a false positive over REST while the event socket was cut, then reconnected', a, reopen, watchMs: 60_000,
    change: () => a.whileCut(() => api.post(`/findings/${finding}/false-positive`, { reason: 'Checked by hand' }), async () => /False positive/i.test(await card.innerText())),
    shows: async () => /False positive/i.test(await card.innerText()),
    reads: () => text(card),
  });
  await a.close();
});
