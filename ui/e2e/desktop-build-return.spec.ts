import { expect, test, type Page } from './productTest';
import { execFileSync } from 'node:child_process';
import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { fakeLog } from './jenkins-log-fixture';
import { apiCtx, seedWorkspace, tempDir } from './seed';
import { expectFullyInViewport } from './helpers';
import { showTasks, taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block' });
test.setTimeout(60_000);
test.beforeEach(({ page }) => { page.on('pageerror', error => { throw error; }); });

async function setup(page: Page, expired = false) {
  const dir = tempDir('otto-build-source-');
  const git = (...args: string[]) => execFileSync('git', ['-C', dir, ...args], { encoding: 'utf8' }).trim();
  git('init', '-q', '-b', 'main');
  git('config', 'user.email', 'demo@example.invalid');
  git('config', 'user.name', 'Demo');
  git('config', 'commit.gpgsign', 'false');
  const commits = new Map<number, string>();
  for (const n of [3, 4, 5]) {
    writeFileSync(join(dir, 'menu.txt'), 'Edition ' + n + '\n');
    git('add', 'menu.txt');
    git('commit', '-qm', 'Publish edition ' + n);
    commits.set(n, git('rev-parse', 'HEAD'));
  }
  const { ctx, base } = await apiCtx();
  const workspace = await seedWorkspace(ctx, base, 'Kitchen');
  const registered = await ctx.post(`${base}/api/v1/workspaces/${workspace}/repos`, { data: { name: 'Menu', path: dir } });
  expect(registered.ok()).toBeTruthy();
  const repo = await registered.json();
  await ctx.dispose();
  await taskTheme(page);
  await page.addInitScript(w => {
    localStorage.setItem('otto_workspace', w);
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem('otto_git_auto_fetch', JSON.stringify({ enabled: false }));
  }, workspace);
  const controller = { id: 'kitchen-' + workspace, workspace_id: workspace, name: 'Kitchen CI', url: 'https://ci.example.invalid/',
    environment: 'dev', allow_private: false, created_at: '2026-12-01T00:00:00Z', updated_at: '2026-12-01T00:00:00Z' };
  const builds = [5, 4].map(n => ({ number: n, result: 'FAILURE', building: false, timestamp: Date.now() - (6 - n) * 10000, duration_ms: 7000 }));
  const writes: string[] = [];
  const calls = { prs: 0, multiple: false, changed: false, denied: false, diffs: [] as string[] };
  await page.route(`**/api/v1/workspaces/${workspace}/repos`, route => route.fulfill({ json: [
    { ...repo, git_account_id: 'fixture', provider: 'github' },
    ...(calls.multiple ? [{ ...repo, name: 'Archive', id: 'archive' }, { ...repo, name: 'Other', id: 'other', workspace_id: 'other' }] : []),
  ] }));
  await page.route('**/api/v1/repos/archive/commits/*', route => route.fulfill({ json: { sha: commits.get(3), subject: 'Unexpected commit' } }));
  await page.route(`**/api/v1/repos/${repo.id}/prs?*`, route => {
    calls.prs++;
    return route.fulfill({ json: { items: [{ head_sha: commits.get(5), number: 12, title: 'Update menu', source_branch: 'main',
      target_branch: 'release', url: 'https://example.invalid/menu/12' }], has_more: false } });
  });
  await page.route('**/api/v1/jenkins/**', route => {
    const req = route.request();
    const url = new URL(req.url());
    const p = url.pathname.split('/controllers')[1]?.replace('/' + controller.id, '');
    const get = (key: string) => Number(url.searchParams.get(key));
    const n = get('number');
    const answer = (json: unknown, status = 200) => route.fulfill({ json, status });
    if (req.method() !== 'GET') { writes.push(req.method() + ' ' + p); return answer({}, 405); }
    if (url.pathname.endsWith('/controllers')) return answer([controller]);
    if (url.pathname.endsWith('/pins')) return answer([]);
    if (p === '') return answer(controller);
    if (p === '/jobs') return answer([{ name: 'Menu', full_name: 'Menu', kind: 'pipeline', class: 'pipeline', last_build: builds[0] }]);
    if (p === '/job') return answer({ builds, parameters: [], can_build: true });
    if (p === '/status') return answer({ queue: [], agents: { busy_executors: 0, total_executors: 2, agents: [] } });
    const name = n === 4 ? 'Lint' : 'Compile';
    if (p === '/build') {
      const fresh = url.searchParams.get('fresh') === '1';
      if (fresh && calls.denied) return answer({ message: 'Unavailable' }, 403);
      return answer({
        detail: { ...builds.find(b => b.number === n), display_name: '#' + n, estimated_duration_ms: 30000,
          parameters: [], causes: n === 5 ? ['Rebuilt #4'] : [], branch: 'refs/remotes/origin/main',
          revision: commits.get(calls.changed && fresh ? 3 : n), changes: [], artifacts: [] },
        stages: { source: 'graph_view', stages: [{ id: String(n), name, status: 'failed', start_ms: 0, duration_ms: 800, children: [] }] },
      });
    }
    const log = fakeLog([name], name, 'build #' + n);
    if (p === '/log/outline') return expired ? answer({ message: 'Log expired' }, 410) : answer({ ...log.outline, job: 'Menu', number: n });
    if (p === '/log/blocks') {
      const blocks = log.blocks.filter(b => b.stage === get('stage'));
      return answer({ stage: get('stage'), blocks, total: blocks.length, offset: 0 });
    }
    if (p === '/log/block') return answer({ block: log.blocks[0], formatted: true, parts: [{ kind: 'plain', lines: log.blocks[0].lines }] });
    if (p === '/log/lines') {
      const from = get('from');
      return answer({ from, lines: log.lines.slice(from, from + (get('count') || 500)).map(text => ({ text })), total: log.lines.length, complete: true });
    }
    return answer({ message: 'No fixture' }, 404);
  });
  page.on('request', req => {
    const url = new URL(req.url());
    if (!url.pathname.includes('/repos/' + repo.id + '/')) return;
    if (req.method() !== 'GET') writes.push(url.pathname);
    if (url.pathname.endsWith('/diff')) calls.diffs.push(url.searchParams.get('target') ?? '');
  });
  await page.goto('/#/ci');
  const build = page.getByTestId('jk-build');
  await expect(build).toHaveAttribute('data-number', '5', { timeout: 20_000 });
  const dialog = page.getByRole('dialog', { name: 'Build change' });
  const inspect = page.getByRole('button', { name: 'View change', exact: true });
  return { build, dialog, inspect, calls, commits, writes, repoId: repo.id as string, workspace, dir };
}

test('same branch, separate revisions and failed stages, with a retained log and an updated PR', async ({ page }) => {
  const { build, dialog, inspect, calls, commits, writes } = await setup(page);
  const log = page.getByTestId('jk-loglist');
  for (const n of [5, 4]) {
    if (n === 4) {
      await page.getByTestId('jk-build-pick').click();
      await page.getByRole('menuitemcheckbox', { name: /#4/ }).click();
    }
    await expect(build).toHaveAttribute('data-number', String(n));
    await expect(log).toContainText('ERROR: script returned exit code 2');
    await expect.poll(() => log.evaluate(el => el.scrollTop)).toBeGreaterThan(0);
    const landing = await log.evaluate(el => el.scrollTop);
    await log.hover();
    await page.mouse.wheel(0, -120);
    await expect.poll(() => log.evaluate(el => el.scrollTop)).toBeLessThan(landing);
    const top = await log.evaluate(el => el.scrollTop);
    const before = calls.prs;
    await inspect.click();
    await expect(dialog).toContainText('Kitchen CI · Menu #' + n);
    await expect(dialog).toContainText(n === 5 ? 'Failed · Compile' : 'Failed · Lint');
    await expect(dialog).toContainText(commits.get(n)!);
    await expect(dialog).toContainText('Publish edition ' + n);
    await expect(dialog).toContainText('Edition ' + n);
    expect(calls.diffs.at(-1)).toEqual('commit:' + commits.get(n));
    expect(calls.prs).toBe(before);
    await dialog.getByRole('button', { name: 'Check open pull requests' }).click();
    await expect(dialog).toContainText(n === 5 ? 'Same revision' : 'Possible · same branch, different revision');
    if (n === 5) await expect(dialog).toContainText('Rebuilt #4');
    await taskEvidence(page, 'change-' + n);
    await dialog.getByRole('button', { name: 'Return to build #' + n }).click();
    await expect(dialog).toHaveCount(0);
    await expect(build).toHaveAttribute('data-number', String(n));
    await expect.poll(() => log.evaluate(el => el.scrollTop)).toEqual(top);
    await taskEvidence(page, 'log-' + n);
  }
  const currentLine = () => log.evaluate(el => {
    const top = el.getBoundingClientRect().top;
    return Array.from(el.querySelectorAll('[data-line]')).find(row => row.getBoundingClientRect().bottom > top + 2)?.getAttribute('data-line');
  });
  const line = await currentLine();
  expect(line).toBeTruthy();
  await inspect.click();
  await expect(dialog).toContainText('Publish edition 4');
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(dialog).toBeVisible();
  await expectFullyInViewport(page, dialog, 'build change');
  await expect(dialog).toContainText('Edition 4');
  await taskEvidence(page, 'change-return-phone');
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  await expect(build).toBeVisible();
  await expect(build).toHaveAttribute('data-number', '4');
  await expect.poll(currentLine).toBe(line);
  await taskEvidence(page, 'log-return-phone');
  expect(writes).toEqual([]);
});

test('expired logs, revoked access and a stale build never substitute branch HEAD', async ({ page }) => {
  const { dialog, inspect, calls, writes } = await setup(page, true);
  await expect(page.getByText(/Couldn’t load the log|Log expired/).first()).toBeVisible();
  calls.denied = true;
  await inspect.click();
  await expect(dialog).toContainText('Check your Jenkins access');
  await taskEvidence(page, 'change-denied');
  calls.denied = false;
  calls.changed = true;
  await dialog.getByRole('button', { name: /Retry/ }).click();
  await expect(dialog).toContainText('different revision');
  await taskEvidence(page, 'change-stale');
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(dialog).toBeVisible();
  await expectFullyInViewport(page, dialog, 'stale revision');
  await taskEvidence(page, 'change-stale-phone');
  await page.keyboard.press('Escape');
  await expect(dialog).toHaveCount(0);
  expect(calls.diffs).toEqual([]);
  expect(writes).toEqual([]);
});

test('repository choice stays scoped and a mismatched local SHA does not open a diff', async ({ page }) => {
  const { dialog, inspect, calls, commits, writes, repoId } = await setup(page);
  calls.multiple = true;
  await inspect.click();
  const picker = dialog.getByRole('combobox', { name: 'Local repository' });
  await expect(picker).toHaveValue('');
  await expect(picker.getByRole('option')).toHaveCount(3);
  await picker.selectOption('archive');
  await expect(dialog).toContainText('Git returned a different revision');
  await expect(dialog).not.toContainText('Unexpected commit');
  expect(calls.diffs).toEqual([]);
  await picker.selectOption(repoId);
  await expect(dialog).toContainText('Publish edition 5');
  await expect(dialog).toContainText('Edition 5');
  await taskEvidence(page, 'change-choice');
  expect(calls.diffs).toEqual(['commit:' + commits.get(5)]);
  expect(writes).toEqual([]);
});

test('a Jira outage keeps the same task, branch, file and exact build usable through source-only retry', async ({ page }) => {
  test.setTimeout(120_000);
  await page.addInitScript(() => {
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_orch_fallback', '0');
    localStorage.setItem('otto.ide.agentOpen', '0');
  });
  const { workspace, repoId, dir, build, writes } = await setup(page);
  // Git may ask for a fetch when its tab opens. Intercept it before it
  // reaches the fixture repository and check no retry asks for another.
  const blocked: string[] = [];
  await page.route('**/repos/' + repoId + '/fetch', route => {
    blocked.push(new URL(route.request().url()).pathname);
    return route.fulfill({ json: {} });
  });
  const { ctx, base } = await apiCtx();
  const draft = await ctx.post(base + '/api/v1/workspaces/' + workspace + '/product/drafts', { data: { title: 'Menu corrections' } });
  expect(draft.ok()).toBeTruthy();
  const detail = await draft.json();
  await ctx.dispose();
  const story = { ...detail.story, source_kind: 'jira', account_id: 'kitchen', source_key: 'FOOD-12' };
  const reads = { story: 0, issue: 0, dev: 0, meta: 0, build: 0 };
  page.on('request', req => {
    const path = new URL(req.url()).pathname;
    if (path.endsWith('/build')) reads.build++;
    if (req.method() !== 'GET' && /\/(?:issue|product\/stories)\//.test(path)) writes.push(path);
  });
  await page.route('**/product/stories/' + story.id, route => {
    reads.story++;
    return route.fulfill({ json: { ...detail, story } });
  });
  let offline = true;
  await page.route('**/issue/kitchen/FOOD-12/full', route => {
    reads.issue++;
    if (offline) return route.fulfill({ status: 502, json: { code: 'upstream', message: 'upstream: jira rate limited — retry in 2s' } });
    return route.fulfill({ json: {
      key: 'FOOD-12', id: '12', status: 'In review', issue_type: 'Story', summary: story.title, url: '',
      description_md: 'Review the menu.', priority: 'High', labels: [], fields: [], comments: [], history: [], attachments: [], links: [],
    } });
  });
  await page.route('**/issue/kitchen/FOOD-12/editmeta', route => { reads.meta++; return route.fulfill({ json: [] }); });
  let devOffline = true;
  await page.route('**/issue/kitchen/FOOD-12/devstatus**', route => ++reads.dev && devOffline
    ? route.fulfill({ status: 503, json: { message: 'unrelated provider detail' } })
    : route.fulfill({ json: { branches: [], commits: [], pull_requests: [] } }));

  const save = async (count: number) => {
    const picker = await showTasks(page);
    if (count === 1) {
      await picker.getByRole('button', { name: 'New task…' }).click();
      const name = page.getByPlaceholder('Task name', { exact: true });
      await name.fill('Menu review');
      await name.press('Enter');
    }
    await picker.getByRole('button', { name: 'Add to task' }).click();
    await expect(picker.getByRole('listitem')).toHaveCount(count);
    await picker.getByRole('button', { name: 'Done' }).click();
  };
  await page.getByTestId('jk-build-pick').click();
  await page.getByRole('menuitemcheckbox', { name: /#4/ }).click();
  await expect(build).toHaveAttribute('data-number', '4');
  await save(1);
  await page.goto('/#/git/' + repoId + '/graph/main');
  const commit = page.getByText('Publish edition 5', { exact: true }).first();
  await expect(commit).toBeVisible({ timeout: 20_000 });
  await save(2);
  await page.goto('/#/ide?' + new URLSearchParams({ root: dir, file: join(dir, 'menu.txt') }));
  const editor = page.locator('.ide-editor-area .cm-content:visible').first();
  await expect(editor).toContainText('Edition 5', { timeout: 25_000 });
  await save(3);
  await page.goto('/#/product/' + story.id);
  const failure = page.getByTestId('load-error').filter({ hasText: 'Jira details' });
  await expect(failure).toContainText('Jira is limiting requests', { timeout: 20_000 });
  await expect(page.getByTestId('jira-source')).toContainText('Saved story may be out of date');
  // Right after boot one read may repeat a 5xx by itself; count from here.
  const outage = reads.issue;
  await save(4);
  await failure.scrollIntoViewIfNeeded();
  await taskEvidence(page, 'jira-offline', true);

  const open = async (destination: RegExp) => {
    const picker = await showTasks(page);
    await expect(picker.getByLabel('Saved task')).toHaveValue(/.+/);
    await expect(picker.locator('option:checked')).toHaveText('Menu review');
    await expect(picker.getByRole('listitem')).toHaveCount(4);
    await picker.getByRole('button', { name: destination }).click();
    await expect(picker).toBeHidden();
  };
  const saved = () => page.evaluate(() => Object.keys(localStorage).filter(k => k.startsWith('otto.tasks.v1.')).map(k => localStorage.getItem(k)));
  const before = await saved();
  await open(/^Git · Menu · main/);
  await expect(commit).toBeVisible();
  await open(/^File · menu.txt/);
  await expect(editor).toContainText('Edition 5');
  await open(/^Build · Kitchen CI · Menu #4/);
  await expect(build).toHaveAttribute('data-number', '4');
  expect(reads.issue).toBe(outage);
  await open(/^Story · FOOD-12/);
  await expect(failure).toContainText('Jira is limiting requests');
  // The page was kept: coming back alone asks Jira nothing, only Retry does.
  expect(reads.issue).toBe(outage);
  const partial = { ...reads };
  const fetches = blocked.length;
  offline = false;
  await failure.getByRole('button', { name: 'Retry' }).click();
  await expect(page.getByTestId('jira-source')).toContainText('Jira checked');
  await expect(page.getByText('In review', { exact: true })).toBeVisible();
  await expect.poll(() => reads.meta).toBe(1);
  expect(reads).toEqual({ ...partial, issue: partial.issue + 1, meta: 1 });
  const comment = page.getByRole('textbox', { name: 'Comment', exact: true });
  await comment.fill('Keep this draft local');
  await page.getByRole('button', { name: /^Development/ }).click();
  const dev = page.getByTestId('load-error').filter({ hasText: 'development info' });
  await expect(dev).toContainText('Jira is unavailable');
  await expect(dev).not.toContainText('unrelated provider detail');
  await expect(page.getByText('In review', { exact: true })).toBeVisible();
  await taskEvidence(page, 'jira-partial');
  const devReads = reads.dev;
  devOffline = false;
  await dev.getByRole('button', { name: 'Retry' }).click();
  await expect(page.getByTestId('story-dev-open')).toBeVisible();
  await expect(comment).toHaveValue('Keep this draft local');
  await comment.clear();
  expect(reads).toEqual({ ...partial, issue: partial.issue + 1, meta: 1, dev: devReads + 1 });
  expect(blocked).toHaveLength(fetches);
  expect(await saved()).toEqual(before);
  await taskEvidence(page, 'jira-recovered');
  await open(/^Build · Kitchen CI · Menu #4/);
  await expect(build).toHaveAttribute('data-number', '4');
  expect(writes).toEqual(blocked);
});
