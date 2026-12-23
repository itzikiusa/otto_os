import { expect, test } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { realpathSync, renameSync, rmSync, writeFileSync } from 'node:fs';
import { basename, join } from 'node:path';
import { closeWindows, liveApi, openWindow, prove, text, type Api, type Win } from './live-proof';
import { threadListAction } from './helpers';
import { tempDir } from './seed';

// What Threads shows about things outside a thread: files, worktrees, pull
// requests, secret requests, share links and running personal agents. Agents
// are the repo's fakes; the forge is a mocked API.
test.beforeEach(({}, info) => { test.skip(info.project.name !== 'live-proof', 'npx playwright test -c playwright.live-proof.config.ts'); });

let api: Api;
let ws = '';
let root = '';
const threadsOpen: string[] = [];
test.beforeEach(async () => {
  api = await liveApi();
  root = realpathSync(tempDir('otto-e2e-live-'));
  ws = (await api.post('/workspaces', { name: 'Live threads', root_path: root })).id;
});
test.afterEach(async () => {
  await closeWindows();
  for (const id of threadsOpen.splice(0)) await api.post(`/runtime-sessions/${id}/close`).catch(() => undefined);
  await api?.dispose();
});

async function thread(title: string, cwd = root): Promise<string> {
  const { id } = await api.post(`/workspaces/${ws}/runtime-sessions`, { provider: 'codex', cwd, title });
  threadsOpen.push(id);
  return id;
}
const git = (...args: string[]): void => { execFileSync('git', ['-c', 'user.email=e2e@otto.local', '-c', 'user.name=E2E', '-C', root, ...args], { stdio: 'ignore' }); };

/** A window on thread `id` with `surface` open in the right panel. */
const withPanel = (id: string, surface: string): Record<string, string> => ({
  otto_threads_v1: JSON.stringify({ focusedSessionId: id, paneIds: [id], rightOpen: true, inspectorTab: surface }),
  otto_threads_chrome_v1: JSON.stringify({ surfaces: [surface] }),
});

// ---- an open file ------------------------------------------------------------

/** `inside`: what the reader shows. A dev server that meets the reader's
 *  libraries for the first time reloads the page once, so opening is retried. */
async function openFile(a: Win, name: string, inside: string) {
  const files = a.page.getByTestId('inspector-files-tab');
  await expect(async () => {
    if ((await files.getByRole('tab', { name }).count()) === 0) await files.getByRole('treeitem', { name }).first().click({ timeout: 10_000 });
    await expect(files.locator(inside)).toBeVisible({ timeout: 10_000 });
  }).toPass({ timeout: 60_000 });
  return files;
}
const LONG = Array.from({ length: 400 }, (_, i) => `line ${i} of the notes`).join('\n');

test('an open source file: an agent writes it, the reader keeps its place', async ({ browser }) => {
  const file = join(root, 'notes.txt');
  writeFileSync(file, LONG);
  const id = await thread('Reads a file');
  const a = await openWindow(browser, `threads/${id}`, ws, withPanel(id, 'files'));
  const files = await openFile(a, 'notes.txt', '.cm-content');
  const scroller = files.locator('.cm-scroller');
  await expect(files.locator('.cm-content')).toContainText('line 0 of', { timeout: 20_000 });
  const composer = a.page.getByTestId('runtime-composer');
  await composer.fill('half a thought');
  await scroller.evaluate(async (el) => {
    await new Promise<void>((r) => requestAnimationFrame(() => requestAnimationFrame(() => r())));
    el.scrollTop = 900;
  });
  await expect.poll(() => scroller.evaluate((el) => el.scrollTop)).toBeGreaterThan(800);
  await scroller.evaluate((el) => { (el as HTMLElement).dataset.same = 'yes'; });
  await composer.focus();
  await prove({
    row: 'A/Threads: file tab, source', what: 'the file rewritten on disk (as an editor does: a new file moved over it)', a,
    change: async () => {
      writeFileSync(`${file}.tmp`, LONG.replace('line 52 of the notes', 'line 52 WRITTEN BY AN AGENT'));
      renameSync(`${file}.tmp`, file);
    },
    shows: async () => (await files.locator('.cm-content').innerText()).includes('WRITTEN BY AN AGENT'),
    reads: () => text(files.locator('.cm-content')),
  });
  await expect(scroller, 'the same reader, not a new one').toHaveAttribute('data-same', 'yes');
  expect(await scroller.evaluate((el) => el.scrollTop)).toBeGreaterThan(800);
  await expect(composer).toBeFocused();
  await expect(composer).toHaveValue('half a thought');
  // Deleted: what was read stays on screen.
  rmSync(file);
  await a.page.waitForTimeout(6_000); // ui-guards: allow — past the next look at the file
  await expect(files.locator('.cm-content')).toContainText('WRITTEN BY AN AGENT');
  await a.close();
});

test('an open Markdown preview keeps its scroll, and waits while text is selected', async ({ browser }) => {
  const file = join(root, 'plan.md');
  const md = (last: string) => `# Plan\n\n${Array.from({ length: 120 }, (_, i) => `Paragraph ${i}`).join('\n\n')}\n\n${last}\n`;
  writeFileSync(file, md('The end'));
  const id = await thread('Reads a plan');
  const a = await openWindow(browser, `threads/${id}`, ws, withPanel(id, 'files'));
  const files = await openFile(a, 'plan.md', '[data-preview-scroll]');
  const body = files.locator('[data-preview-scroll]');
  await expect(body).toContainText('The end', { timeout: 20_000 });
  await body.evaluate((el) => { el.scrollTop = 700; });
  await a.page.evaluate(() => {
    const p = [...document.querySelectorAll('[data-preview-scroll] p')].find((x) => x.textContent === 'Paragraph 20')!;
    getSelection()!.selectAllChildren(p);
  });
  writeFileSync(file, md('Rewritten end'));
  await a.page.waitForTimeout(7_000); // ui-guards: allow — past the next look at the file
  expect(await a.page.evaluate(() => getSelection()!.toString().trim()), 'the selection is left alone').toBe('Paragraph 20');
  await prove({
    row: 'A/Threads: file tab, preview', what: 'the file rewritten on disk; the selection dropped', a,
    change: () => a.page.evaluate(() => getSelection()!.removeAllRanges()),
    shows: async () => (await body.innerText()).includes('Rewritten end'),
    reads: async () => (await body.innerText()).slice(-60),
  });
  expect(await body.evaluate((el) => el.scrollTop)).toBe(700);
  await a.close();
});

const PNG = (hex: string): Buffer => Buffer.from(hex, 'base64');
const ONE = PNG('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==');
/** Two pixels wide, so the shown size tells the two apart. */
const TWO = PNG('iVBORw0KGgoAAAANSUhEUgAAAAIAAAABCAYAAAD0In+KAAAAEUlEQVR42mNk+M9Qz8DAwAAABg4BgIQ0cRYAAAAASUVORK5CYII=');
test('an open image is replaced without a loading state', async ({ browser }) => {
  const file = join(root, 'shot.png');
  writeFileSync(file, ONE);
  const id = await thread('Looks at a picture');
  const a = await openWindow(browser, `threads/${id}`, ws, withPanel(id, 'files'));
  const files = await openFile(a, 'shot.png', '[data-testid=file-preview-image]');
  const meta = files.getByTestId('file-preview-image-meta');
  await expect(meta).toContainText('1 × 1 px', { timeout: 20_000 });
  await files.getByTestId('file-preview-image').evaluate((el) => { (el as HTMLElement).dataset.same = 'yes'; });
  await prove({
    row: 'A/Threads: file tab, image', what: 'the image written again on disk', a,
    change: async () => writeFileSync(file, TWO),
    shows: async () => (await meta.innerText()).includes('2 × 1 px'),
    reads: () => text(meta),
  });
  await expect(files.getByTestId('file-preview-image')).toHaveAttribute('data-same', 'yes');
  await a.close();
});

test('an open HTML page is not pulled from under the reader: it offers to reload', async ({ browser }) => {
  const file = join(root, 'mock.html');
  writeFileSync(file, '<h1>First draft</h1>');
  const id = await thread('Looks at a mockup');
  const a = await openWindow(browser, `threads/${id}`, ws, withPanel(id, 'files'));
  const files = await openFile(a, 'mock.html', '[data-testid=file-preview-html-frame]');
  const frame = files.getByTestId('file-preview-html-frame');
  await expect(frame).toHaveAttribute('srcdoc', /First draft/, { timeout: 20_000 });
  const notice = files.getByTestId('file-changed');
  await prove({
    row: 'A/Threads: file tab, HTML', what: 'the page written again on disk', a,
    change: async () => writeFileSync(file, '<h1>Second draft</h1>'),
    shows: () => notice.isVisible(),
    reads: () => text(notice),
  });
  await expect(frame, 'the page on screen is the one being read').toHaveAttribute('srcdoc', /First draft/);
  await files.getByTestId('file-changed-reload').click();
  await expect(frame).toHaveAttribute('srcdoc', /Second draft/);
  await expect(notice).toHaveCount(0);
  await a.close();
});

// ---- worktrees ---------------------------------------------------------------

for (const cut of [false, true]) {
  test(`a thread in a worktree git just made files under its project (${cut ? 'made while the socket was down' : 'socket up'})`, async ({ browser }) => {
    git('init', '-q', '-b', 'main');
    writeFileSync(join(root, 'README.md'), '# Live\n');
    git('add', '.');
    git('commit', '-q', '-m', 'init');
    await api.post(`/workspaces/${ws}/repos`, { path: root, name: 'live-worktrees' });
    const main = await thread('In the main checkout');
    const a = await openWindow(browser, `threads/${main}`, ws, { otto_threads_v1: JSON.stringify({ focusedSessionId: main, paneIds: [main], groupByProject: true }) });
    const list = a.page.getByTestId('threads-active-list');
    const project = list.locator('.th-group', { has: a.page.getByTestId(`thread-row-${main}`) });
    await expect(project).toBeVisible({ timeout: 30_000 });
    await a.page.waitForTimeout(2_000); // ui-guards: allow — the worktrees of the first look are in
    let id = '';
    const make = async (): Promise<void> => {
      const tree = `${root}-probe`;
      git('worktree', 'add', '-q', '-b', 'probe', tree);
      id = await thread('In the new worktree', tree);
    };
    await prove({
      row: `A/Threads: worktree grouping, socket ${cut ? 'dropped' : 'up'}`, what: 'git worktree add in a terminal, then a thread there', a,
      change: () => (cut ? a.whileCut(make) : make()),
      shows: async () => !!id && (await project.getByTestId(`thread-row-${id}`).count()) === 1,
      reads: async () => (await list.locator('.ssh-title').allInnerTexts()).join(' | '),
    });
    expect(await list.locator('.ssh-title').allInnerTexts()).not.toContain(`${basename(root)}-probe`);
    await a.close();
    rmSync(`${root}-probe`, { recursive: true, force: true });
  });
}

// ---- pull requests -------------------------------------------------------------

/** The forge as this window sees it. No request leaves the machine. */
async function mockForge(browser: Parameters<typeof openWindow>[0], id: string, storage: Record<string, string>) {
  const ts = '2026-12-22T08:00:00Z';
  const pr = { number: 7, title: 'First title', state: 'open', source_branch: 'feature', target_branch: 'main', author: 'Alice', url: 'https://forge.invalid/pull/7', updated_at: ts, draft: false, ci_status: 'pending' };
  const forge = { prs: [pr], comments: [] as unknown[], reads: 0 };
  const repo = { id: 'mock-repo', workspace_id: ws, name: 'Mock repo', path: root, remote_url: 'https://forge.invalid/repo.git', provider: 'github', forge: 'github', git_account_id: null, created_at: ts };
  const a = await openWindow(browser, 'home', ws, storage);
  const p = a.page;
  await p.route('**/api/v1/workspaces/*/repos', (r) => r.fulfill({ json: [repo] }));
  await p.route('**/api/v1/repos', (r) => r.fulfill({ json: [repo] }));
  await p.route('**/api/v1/workspaces/*/repos/detect', (r) => r.fulfill({ json: repo }));
  await p.route('**/api/v1/git/accounts', (r) => r.fulfill({ json: [{ id: 'acct', provider: 'github', label: 'Alice', username: 'alice', created_at: ts }] }));
  await p.route('**/api/v1/repos/mock-repo/**', (r) => r.fulfill({ json: [] }));
  await p.route('**/api/v1/repos/mock-repo/status', (r) => r.fulfill({ json: { branch: 'feature', upstream: null, ahead: 0, behind: 0, changes: [] } }));
  await p.route('**/api/v1/repos/mock-repo/prs?*', (r) => {
    forge.reads++;
    return r.fulfill({ json: { items: forge.prs.filter((x) => x.state === 'open'), page: 1, per_page: 50, has_more: false } });
  });
  await p.route('**/api/v1/repos/mock-repo/prs/7', (r) => {
    forge.reads++;
    return r.fulfill({ json: { ...forge.prs[0], comments: forge.comments, description_md: '', reviewers: [], approved_by: [], mergeable: true } });
  });
  await p.evaluate((h) => { location.hash = h; }, `#/threads/${id}`);
  await p.reload();
  return { a, forge, pr };
}

test('the pull request tab follows the forge: title, checks, a comment, then merged', async ({ browser }) => {
  const id = await thread('Has a pull request');
  const { a, forge, pr } = await mockForge(browser, id, { ...withPanel(id, 'pr'), otto_threads_chrome_v1: JSON.stringify({ surfaces: ['pr', 'changes'] }) });
  const panel = a.page.getByTestId('threads-pr-surface');
  await expect(panel).toContainText('First title', { timeout: 30_000 });
  await expect(panel).toContainText('No review conversations yet');
  await prove({
    row: 'A/Threads: PR tab', what: 'title, checks and a comment changed on the (mocked) forge', a, watchMs: 150_000,
    change: async () => {
      forge.prs = [{ ...pr, title: 'Second title', ci_status: 'success', state: 'merged' }];
      forge.comments = [{ id: 'c1', author: 'Bob', body: 'Looks right', path: null, line: null, created_at: pr.updated_at, resolved: false, replies: [] }];
    },
    shows: async () => {
      const t = await panel.innerText();
      return t.includes('Second title') && t.includes('Looks right') && t.includes('merged') && t.includes('success');
    },
    reads: () => text(panel),
  });
  // Another tab and back: the merged pull request is still there, not asked for again.
  const asked = forge.reads;
  await a.page.locator('#threads-insp-tab-changes').click();
  await expect(panel).toBeHidden();
  await a.page.locator('#threads-insp-tab-more').click();
  await a.page.getByTestId('threads-surface-pr').click();
  await expect(panel).toContainText('Second title');
  await expect(panel).toContainText('Looks right');
  expect(forge.reads).toBe(asked);
  await a.close();
});

test('the pull request list follows the forge and keeps the search', async ({ browser }) => {
  const id = await thread('Next to the list');
  const { a, forge, pr } = await mockForge(browser, id, {});
  const side = a.page.getByTestId('threads-sidebar');
  await expect(side.getByTestId('threads-project-filter')).toBeVisible({ timeout: 30_000 });
  await threadListAction(a.page, 'Pull requests');
  const list = a.page.getByTestId('threads-prs-view');
  await expect(list).toContainText('First title', { timeout: 30_000 });
  const search = a.page.getByTestId('threads-prs-search');
  await search.fill('title');
  const before = forge.reads;
  await prove({
    row: 'A/Threads: PR list', what: 'a pull request opened on the (mocked) forge', a, watchMs: 150_000,
    change: async () => { forge.prs = [pr, { ...pr, number: 8, title: 'Another title', source_branch: 'other' }]; },
    shows: async () => (await list.innerText()).includes('Another title'),
    reads: () => text(list),
  });
  expect(forge.reads - before, 'the forge is asked rarely').toBeLessThanOrEqual(2);
  await expect(search).toHaveValue('title');
  await expect(search).toBeFocused();
  await a.close();
});

// ---- secret requests, share links, personal agents ----------------------------

test('a secret card raised, then answered elsewhere, while the socket was down', async ({ browser }) => {
  const id = await thread('Needs a token');
  const a = await openWindow(browser, 'home', ws);
  let items: unknown[] = [];
  await a.page.route('**/api/v1/secret-requests', (r) => r.fulfill({ json: { items } }));
  await a.page.evaluate((h) => { location.hash = h; }, `#/threads/${id}`);
  await expect(a.page.getByTestId(`runtime-thread-${id}`)).toBeVisible({ timeout: 30_000 });
  await a.page.waitForTimeout(2_000); // ui-guards: allow — the first look found none
  const card = a.page.getByTestId('runtime-secret-card');
  await prove({
    row: 'A/Threads: secret card raised, socket dropped', what: 'the (mocked) daemon has a request the window got no event for', a, watchMs: 60_000,
    change: () => a.whileCut(async () => { items = [{ request_id: 'sr1', session_id: id, workspace_id: ws, prompt: 'A token to push', name: 'TOKEN' }]; }),
    shows: () => card.isVisible(),
    reads: () => text(card),
  });
  await prove({
    row: 'A/Threads: secret card answered, socket dropped', what: 'the request is gone from the (mocked) daemon', a, watchMs: 60_000,
    change: () => a.whileCut(async () => { items = []; }),
    shows: async () => (await card.count()) === 0,
    reads: () => text(card),
  });
  await a.close();
});

test('the Share dialog follows a link made elsewhere', async ({ browser }) => {
  const { id } = await api.post(`/workspaces/${ws}/sessions`, { kind: 'agent', provider: 'shell', title: 'To share', cwd: root, meta: { origin: 'e2e' } });
  const a = await openWindow(browser, `agents/${id}`, ws);
  await a.page.getByRole('button', { name: 'More… — To share' }).click({ timeout: 30_000 });
  await a.page.getByRole('menuitem', { name: 'Share and hand over' }).click();
  await a.page.getByRole('menuitem', { name: 'Share…' }).click();
  const dialog = a.page.getByRole('dialog');
  await expect(dialog).toContainText(/No active/i, { timeout: 15_000 });
  await prove({
    row: 'A/Agents: Share dialog', what: 'a share link created over REST, then the cue the daemon sends for share links', a,
    change: async () => {
      await api.post(`/sessions/${id}/share`, { role: 'viewer', ttl_secs: 600, label: 'From the phone' });
      await a.deliver({ type: 'resource_changed', kind: 'share_link', op: 'created' });
    },
    shows: async () => (await dialog.innerText()).includes('From the phone'),
    reads: () => text(dialog),
  });
  await api.post('/auth/shares/revoke-all').catch(() => undefined);
  await a.close();
});

test('the status bar counts personal agents already running, and drops one that ended in a gap', async ({ browser }) => {
  const a = await openWindow(browser, 'home', ws);
  let runs: unknown[] = [{ run_id: 'r1', agent_id: 'pa1', workspace_id: ws }];
  await a.page.route('**/api/v1/personal-agents/runs/active', (r) => r.fulfill({ json: runs }));
  const bar = a.page.locator('.statusbar').getByRole('button', { name: /All activity/ });
  await a.page.reload();
  await expect(bar).toContainText('1 working', { timeout: 30_000 });
  await prove({
    row: 'A/Status bar: personal agents, socket dropped', what: 'the run ended while the window was cut off (mocked list)', a, watchMs: 60_000,
    change: () => a.whileCut(async () => { runs = []; }),
    shows: async () => (await bar.innerText()).includes('0 working'),
    reads: () => text(bar),
  });
  await a.close();
});
