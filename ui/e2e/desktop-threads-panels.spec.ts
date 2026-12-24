import { test, expect } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { mkdirSync, realpathSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { apiCtx } from './seed';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';
import { setup, shoot } from './threadsReviewNotesFixture';

test.use({ serviceWorkers: 'block' });

test('closing a desktop inspector with Escape persists after restart', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await setup(page, { inspector: false });
  await page.goto('/#/threads/notes-alpha');
  const toggle = page.getByTestId('open-side-panel');
  await expect(page.getByTestId('runtime-thread-notes-alpha')).toBeVisible({ timeout: 20_000 });
  await toggle.click();
  const changes = page.getByTestId('inspector-changes-tab');
  await expect(changes).toBeVisible();
  // Wait until the open preference has actually reached storage, otherwise
  // its debounced write could mask a missing save on a subsequent close.
  const persisted = () => page.evaluate(() => JSON.parse(localStorage.getItem('otto_threads_v1') ?? '{}').rightOpen);
  await expect.poll(persisted).toBe(true);
  await changes.getByRole('button', { name: 'Refresh changes' }).press('Escape');
  await expect(changes).toBeHidden();
  await expect.poll(persisted, { timeout: 2000 }).toBe(false);
  await page.reload();
  await expect(page.getByTestId('runtime-thread-notes-alpha')).toBeVisible();
  await expect(toggle).toHaveAttribute('aria-expanded', 'false');
  await expect(changes).toBeHidden();
});

test('Changes follows split focus and never asks the second checkout for the first commit', async ({ page }) => {
  await page.setViewportSize({ width: 1900, height: 940 });
  const { diff } = await setup(page, { inspector: true, split: true });
  const requests: string[] = [];
  for (const [id, branch, path, sha] of [
    ['notes-repo', 'feature/alpha', 'src/a.ts', 'a'.repeat(40)],
    ['other-repo', 'release/beta', 'src/b.ts', 'b'.repeat(40)],
  ]) {
    const root = `**/api/v1/repos/${id}`;
    await page.route(`${root}/status`, r => r.fulfill({ json: {
      branch, upstream: 'origin/main', ahead: 1, behind: 0, changes: [{ path, kind: 'modified' }],
    } }));
    await page.route(`${root}/log?*`, r => r.fulfill({ json: [{ sha, short_sha: sha.slice(0, 8), subject: branch }] }));
    await page.route(`${root}/diff?*`, r => {
      if (id === 'other-repo') requests.push(decodeURIComponent(r.request().url()));
      return r.fulfill({ json: { files: [{ path, is_binary: false, added: 2, deleted: 1, hunks: [{ header: '@@ -8,2 +8,3 @@', lines: diff.lines }] }] } });
    });
  }
  await page.goto('/#/threads/notes-alpha');
  // The header says the focused pane's branch; on a phone the panel's foot does.
  const summary = page.getByTestId('threads-header-branch').or(page.getByTestId('threads-inspector').getByTestId('details-branch'));
  const tab = page.getByTestId('inspector-changes-tab');
  await expect(summary).toContainText('feature/alpha', { timeout: 20_000 });
  await tab.getByTestId('changes-scope-commits').click();
  await tab.getByTestId('changes-commit-select').selectOption('commit:' + 'a'.repeat(40));
  await expect(tab.getByRole('button', { name: 'Note on src/a.ts new line 9' })).toBeVisible();
  const other = page.getByTestId('thread-pane-notes-beta');
  await other.getByTestId('runtime-composer').click();
  await expect(summary).toContainText('release/beta');
  await expect(tab.getByRole('button', { name: 'Note on src/b.ts new line 9' })).toBeVisible();
  expect(requests.filter((u) => u.includes('commit:aaaa') || u.includes('src/a.ts'))).toEqual([]);
  await expect(tab.getByTestId('changes-scope-working')).toHaveAttribute('aria-pressed', 'true');
  await tab.getByTestId('diff-file-context').click();
  await expect(other.getByTestId('runtime-context-chips')).toContainText('src/b.ts');
  await expect(page.getByTestId('thread-pane-notes-alpha').getByTestId('runtime-context-chips')).toBeHidden();
  await page.setViewportSize({ width: 585, height: 805 });
  const toggle = page.getByTestId('open-side-panel');
  await expect(toggle).toBeVisible();
  if ((await toggle.getAttribute('aria-expanded')) !== 'true') await toggle.click();
  await expect(summary).toContainText('release/beta');
  await expectFullyInViewport(page, tab.getByTestId('diff-file-context'), 'the focused diff in the narrow inspector');
  await expectNoHorizontalOverflow(page);
  await shoot(page, 'changes-narrow');
});

test('unfinished notes survive reload and a changed diff without sending or moving to a different line', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  const { diff, sent } = await setup(page, { inspector: true });
  await page.goto('/#/threads/notes-alpha');
  const tab = page.getByTestId('inspector-changes-tab');
  const line = tab.getByRole('button', { name: 'Note on src/a.ts new line 9' });
  await line.click({ timeout: 20_000 });
  const input = page.getByTestId('diff-note-input');
  const text = 'Check the retry path 📝';
  await input.fill(text);
  await input.press('!');
  await page.reload();
  const resume = page.getByTestId('diff-resume-note');
  await expect(resume).toContainText('src/a.ts', { timeout: 20_000 });
  await expect(tab.getByTestId('diff-review-send')).toHaveCount(0);
  await line.click();
  await expect(input).toHaveValue(text + '!');
  diff.lines[2].content = 'doSomethingDifferent();';
  await page.reload();
  await line.click();
  await expect(input).toHaveValue('');
  await input.press('Escape');
  await resume.click();
  await expect(input).toHaveValue(text + '!');
  await expect(page.getByRole('dialog')).toContainText('queue.push(note);');
  await page.getByTestId('diff-note-save').click();
  await expect(resume).toHaveCount(0);
  await expect(tab.getByTestId('diff-note-state')).toHaveText('Outdated');
  expect(sent).toHaveLength(0);
});

test('attached reviews wait for acknowledgement and recover if the message draft was lost', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await setup(page, { inspector: true });
  let saved: { revision: number; draft: { context: unknown[] } | null } = { revision: 0, draft: null };
  await page.route('**/api/v1/runtime-sessions/notes-alpha/draft', route => {
    if (route.request().method() === 'PUT') saved = { revision: saved.revision + 1, draft: route.request().postDataJSON().draft };
    return route.fulfill({ json: saved });
  });
  let sent = '';
  let accept!: () => void;
  const response = new Promise<void>(resolve => { accept = resolve; });
  await page.route('**/api/v1/runtime-sessions/notes-alpha/prompt', async route => {
    sent = route.request().postDataJSON().text;
    await response;
    await route.fulfill({ json: { sequence: 1 } });
  });
  await page.goto('/#/threads/notes-alpha');
  const tab = page.getByTestId('inspector-changes-tab');
  const attach = tab.getByTestId('diff-review-draft');
  const state = tab.getByTestId('diff-note-state');
  await tab.getByRole('button', { name: 'Note on src/a.ts new line 9' }).click({ timeout: 20_000 });
  await tab.getByTestId('diff-note-input').fill('Keep the retry behavior.');
  await tab.getByTestId('diff-note-save').click();
  await attach.click();
  await expect.poll(() => saved.draft?.context?.length).toBe(1);
  await page.reload();
  await expect(page.getByTestId('runtime-context-chips')).toContainText('Review · 1 note');
  await expect(state).toHaveText('In message');
  await expect(tab.getByTestId('diff-review-send')).toBeDisabled();
  saved = { revision: saved.revision + 1, draft: null };
  await page.reload();
  await expect(state).toHaveText('Draft');
  await expect(page.getByTestId('runtime-context-chips')).toBeHidden();
  await attach.click();
  await page.getByTestId('runtime-composer').fill('Fix the review.');
  await page.getByTestId('runtime-composer').press('Enter');
  await expect.poll(() => sent).toContain('Keep the retry behavior.');
  await expect(state).toHaveText('In message');
  accept();
  await expect(state).toHaveText('Sent');
  await expect.poll(() => saved.draft?.context?.length ?? 0).toBe(0);
  await page.reload();
  await expect(state).toHaveText('Sent');
});

test('the inspector reports a failed local save and retries without discarding typed text', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await setup(page, { inspector: true });
  await page.addInitScript(() => {
    const write = Storage.prototype.setItem;
    Storage.prototype.setItem = function(key, value) {
      if (key.startsWith('otto_review_drafts_v1:') && !sessionStorage.getItem('storage-ready')) {
        throw new DOMException('Device storage is full', 'QuotaExceededError');
      }
      write.call(this, key, value);
    };
  });
  await page.goto('/#/threads/notes-alpha');
  const tab = page.getByTestId('inspector-changes-tab');
  await tab.getByRole('button', { name: 'Note on src/a.ts new line 9' }).click({ timeout: 20_000 });
  await tab.getByTestId('diff-note-input').fill('Only in memory.');
  await expect(tab.getByText('Review notes not saved')).toBeVisible();
  await page.evaluate(() => sessionStorage.setItem('storage-ready', '1'));
  await tab.getByRole('button', { name: 'Retry' }).click();
  await expect(tab.getByText('Review notes not saved')).toBeHidden();
  await page.reload();
  await tab.getByTestId('diff-resume-note').click();
  await expect(page.getByTestId('diff-note-input')).toHaveValue('Only in memory.');
  await page.getByTestId('diff-note-input').press('Escape');
  await expect(tab.getByTestId('diff-resume-note')).toBeHidden();
  await page.reload();
  await expect(tab).toBeVisible();
  await expect(tab.getByTestId('diff-resume-note')).toBeHidden();
});

test('failed Save note keeps the last durable copy of the unfinished review', async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await setup(page, { inspector: true });
  await page.addInitScript(() => {
    const write = Storage.prototype.setItem;
    Storage.prototype.setItem = function(key, value) {
      if (key === 'otto_threads_review_v1' && !sessionStorage.getItem('storage-ready')) {
        throw new DOMException('Device storage is full', 'QuotaExceededError');
      }
      write.call(this, key, value);
    };
  });
  await page.goto('/#/threads/notes-alpha');
  const tab = page.getByTestId('inspector-changes-tab');
  await tab.getByRole('button', { name: 'Note on src/a.ts new line 9' }).click({ timeout: 20_000 });
  await tab.getByTestId('diff-note-input').fill('Survives a failed save');
  await tab.getByTestId('diff-note-save').click();
  await expect(tab.getByText('Review notes not saved')).toBeVisible();
  await page.reload();
  await tab.getByTestId('diff-resume-note').click();
  await expect(page.getByTestId('diff-note-input')).toHaveValue('Survives a failed save');
  await page.evaluate(() => sessionStorage.setItem('storage-ready', '1'));
  await page.getByTestId('diff-note-save').click();
  await expect(tab.getByTestId('diff-note')).toContainText('Survives a failed save');
  await page.reload();
  await expect(tab.getByTestId('diff-note')).toHaveCount(1);
  await expect(tab.getByTestId('diff-resume-note')).toHaveCount(0);
});

test('Changes follows edits in a nested checkout and preserves the lines being reviewed', async ({ page }, info) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  mkdirSync(info.outputPath('workspace'), { recursive: true });
  const root = realpathSync(info.outputPath('workspace'));
  const project = join(root, 'nested');
  mkdirSync(project, { recursive: true });
  execFileSync('git', ['-C', root, 'init', '-q', '-b', 'workspace-branch']);
  writeFileSync(join(root, 'workspace.txt'), 'Wrong checkout\n');
  const git = (...args: string[]) => execFileSync('git', ['-C', project, '-c', 'core.hooksPath=/dev/null',
    '-c', 'user.name=Fixture', '-c', 'user.email=fixture@otto.local', '-c', 'commit.gpgsign=false', ...args]);
  const edit = (value: string) => writeFileSync(join(project, 'feature.txt'), value + '\n');
  git('init', '-q', '-b', 'nested-branch');
  edit('Original version');
  git('add', 'feature.txt');
  git('commit', '-qm', 'initial');
  edit('First revision');
  const { ctx, base } = await apiCtx();
  const api = base + '/api/v1';
  let session = '';
  try {
    const workspace = await ctx.post(api + '/workspaces', { data: { name: 'Panel live changes', root_path: root } });
    expect(workspace.ok(), await workspace.text()).toBeTruthy();
    const ws = (await workspace.json()).id as string;
    // Only the enclosing checkout has been registered. Its path prefix
    // matches the thread, but its branch and diff belong to the workspace.
    const repo = await ctx.post(`${api}/workspaces/${ws}/repos`, { data: { name: 'Workspace checkout', path: root } });
    expect(repo.ok(), await repo.text()).toBeTruthy();
    const runtime = await ctx.post(`${api}/workspaces/${ws}/runtime-sessions`, { data: {
      cwd: project, provider: 'codex', title: 'Live diff', access_mode: 'approval-required',
    } });
    expect(runtime.ok(), await runtime.text()).toBeTruthy();
    session = (await runtime.json()).id;
    await page.addInitScript(({ ws, session }) => {
      localStorage.setItem('otto_workspace', ws);
      localStorage.setItem('otto_threads_v1', JSON.stringify({ focusedSessionId: session, paneIds: [session], rightOpen: true, inspectorTab: 'changes' }));
      localStorage.setItem('otto_threads_chrome_v1', JSON.stringify({ surfaces: ['changes'] }));
    }, { ws, session });
    await page.goto('/#/threads/' + session);
    const changes = page.getByTestId('inspector-changes-tab');
    await expect(changes).toContainText('First revision', { timeout: 10_000 });
    await expect(page.getByTestId('threads-header-branch')).toContainText('nested-branch');
    edit('Second revision');
    await expect(changes).toContainText('Second revision', { timeout: 7000 });
    await changes.getByRole('button', { name: 'Note on feature.txt new line 1' }).click();
    const text = changes.getByTestId('diff-note-input');
    await text.fill('Please keep this version.');
    edit('Third revision');
    await expect(changes.getByTestId('changes-paused')).toBeVisible({ timeout: 7000 });
    await expect(text).toHaveValue('Please keep this version.');
    await expect(changes).toContainText('Second revision');
    await changes.getByTestId('diff-note-save').click();
    await expect(changes).toContainText('Third revision');
    await expect(changes.getByTestId('diff-note-state')).toHaveText('Outdated');
    writeFileSync(join(project, 'next.txt'), 'Next file\n');
    await expect(changes.getByRole('button', { name: 'Open next.txt in Files' })).toBeVisible({ timeout: 7000 });
    await changes.getByTestId('diff-review-draft').click();
    await page.getByRole('button', { name: 'View context Review · 1 note' }).click();
    const context = page.getByRole('dialog');
    await expect(context).toContainText('Second revision');
    await expect(context).not.toContainText('Third revision');
    await page.keyboard.press('Escape');
    const composer = page.getByTestId('runtime-composer');
    await composer.fill('@git:diff');
    await composer.press('Enter');
    const chooser = page.getByRole('dialog', { name: 'Add workspace context' });
    await chooser.getByRole('button', { name: /feature.txt/ }).click();
    const excerpt = chooser.getByRole('textbox', { name: 'Context to attach' });
    await expect(excerpt).toHaveValue(/Third revision/);
    await expect(excerpt).not.toHaveValue(/Wrong checkout/);
  } finally {
    if (session) await ctx.post(`${api}/runtime-sessions/${session}/close`);
    await ctx.dispose();
  }
});
