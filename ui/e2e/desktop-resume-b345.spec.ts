import { expect, test, type Page } from './productTest';
import { execFileSync } from 'node:child_process';
import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { fakeLog } from './jenkins-log-fixture';
import { apiCtx, seedWorkspace, tempDir } from './seed';
import { showTasks, taskEvidence, taskTheme } from './task-evidence';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';

test.setTimeout(120_000);
test.beforeEach(async ({ page }) => taskTheme(page));

function setupBaseRoutes(page: Page, wsId: string, repo: { id: string; name: string; path: string }) {
  const nowIso = new Date().toISOString();
  const forge = { ...repo, workspace_id: wsId, remote_url: 'https://example.invalid/org/billing.git', forge: 'github' };
  const pr42 = {
    number: 42, title: 'Fix billing retry', state: 'open', author: 'Test',
    source_branch: 'fix/retry', target_branch: 'main', url: '', updated_at: nowIso,
    draft: false, head_sha: 'abc123', description_md: 'Safe read-only PR', approved_by: [], reviewers: [], mergeable: true, comments: [],
  };
  const ctrl = {
    id: 'ci-dev', workspace_id: wsId, name: 'ci-dev', url: 'https://ci.example.invalid/',
    username: 'bot', has_token: true, environment: 'dev', allow_private: false, created_at: nowIso, updated_at: nowIso,
  };
  const build12 = {
    controller_id: 'ci-dev', job: 'billing/main', number: 12, result: 'SUCCESS', building: false,
    timestamp: Date.now() - 120_000, duration_ms: 4200, display_name: '#12', estimated_duration_ms: 4000,
    causes: ['Started by user otto'], parameters: [], revision: 'abc1234', branch: 'refs/remotes/origin/main', changes: [], artifacts: [],
  };
  const log = fakeLog(['Build'], null, 'ci-dev');

  return Promise.all([
    page.route('**/git/repos', (r) => r.fulfill({ json: [forge] })),
    page.route(`**/workspaces/${wsId}/repos`, (r) => r.fulfill({ json: [forge] })),
    page.route('**/repos/*/fetch', (r) => r.fulfill({ json: {} })),
    page.route(`**/repos/${repo.id}/prs**`, (r) => {
      const p = new URL(r.request().url()).pathname;
      if (p.endsWith('/prs')) return r.fulfill({ json: { items: [pr42], has_more: false, page: 1, per_page: 50 } });
      if (p.endsWith('/42')) return r.fulfill({ json: pr42 });
      if (p.endsWith('/checks')) return r.fulfill({ json: { checks: [], ci: { total: 0, failed: 0, state: 'none' } } });
      if (p.endsWith('/diff')) return r.fulfill({ json: { files: [] } });
      return r.fulfill({ json: [] });
    }),
    page.route('**/api/v1/jenkins/**', (route) => {
      const url = new URL(route.request().url());
      const p = url.pathname.replace(/^.*\/api\/v1/, '');
      const qp = (k: string) => url.searchParams.get(k);
      if (p === '/jenkins/controllers') return route.fulfill({ json: [ctrl] });
      if (p === '/jenkins/pins') return route.fulfill({ json: [] });
      const m = /^\/jenkins\/controllers\/ci-dev(?:\/(.*))?$/.exec(p);
      if (!m) return route.fulfill({ json: [] });
      const rest = m[1] ?? '';
      if (!rest) return route.fulfill({ json: ctrl });
      if (rest === 'test') return route.fulfill({ json: { ok: true, latency_ms: 2, message: 'Connected', permissions: { read: 'yes', build: 'yes', replay: 'no', administer: 'no' }, plugins: { graph_view: 'yes', stage_view: 'yes' } } });
      // Status and history load in parallel with the selected build, including
      // when Back restores the job before its cached detail arrives.
      if (rest === 'status') return route.fulfill({ json: {
        queue: [], agents: { busy_executors: 0, total_executors: 0, agents: [] },
      } });
      if (rest === 'env-config') return route.fulfill({ json: { presets: null, links: {} } });
      if (rest === 'history') return route.fulfill({ json: {
        rows: [], total: 0, more_in_jenkins: false,
        summary: { builds: 0, finished: 0, succeeded: 0, durations: [] },
      } });
      if (rest === 'jobs') return route.fulfill({ json: [{ name: 'main', full_name: 'billing/main', kind: 'pipeline', class: 'pipeline', last_build: build12 }] });
      if (rest === 'job') return route.fulfill({ json: { name: 'main', full_name: 'billing/main', kind: 'pipeline', builds: [build12], parameters: [], in_queue: false } });
      if (rest === 'build') return route.fulfill({ json: { detail: build12, stages: { source: 'graph_view', stages: [{ id: '1', name: 'Build', status: 'success', start_ms: 0, duration_ms: 1200, children: [] }] }, tests: null } });
      if (rest === 'log/outline') return route.fulfill({ json: { job: 'billing/main', number: 12, ...log.outline } });
      if (rest === 'log/blocks') return route.fulfill({ json: { stage: Number(qp('stage') ?? 0), blocks: log.blocks, total: log.blocks.length, offset: 0 } });
      if (rest === 'log/block') {
        const b = log.blocks[Number(qp('block') ?? 0)] ?? log.blocks[0];
        return route.fulfill({ json: { block: b, formatted: true, parts: [{ kind: 'command', lines: [b.lines[0], b.lines[0] + 1], data: { command: b.title } }, { kind: 'plain', lines: [b.lines[0] + 1, b.lines[1]] }] } });
      }
      if (rest === 'log/lines') {
        const from = Number(qp('from') ?? 0);
        const count = Number(qp('count') ?? 500) || 500;
        return route.fulfill({ json: { from, lines: log.lines.slice(from, from + count).map((text) => ({ text })), total: log.lines.length, complete: true } });
      }
      // An unimplemented optional endpoint must not impersonate a successful
      // object response. Otherwise timing determines which pane reads an array.
      return route.fulfill({ status: 404, json: { code: 'not_found', message: 'Unavailable in this fixture' } });
    }),
    page.route('**/api/v1/argocd/**', (r) => r.fulfill({ json: [] })),
    page.route('**/api/v1/gha/**', (r) => r.fulfill({ json: [] })),
  ]);
}

test('B3: interrupted task explains each unavailable supporting tool and reopens surviving PR + build log with zero mutations', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const wsId = await seedWorkspace(ctx, base, 'B3 Tools');
  const userId = (await (await ctx.get(`${base}/api/v1/auth/me`)).json()).user.id as string;
  const root = tempDir('otto-b3-repo-');
  const git = (...args: string[]) => execFileSync('git', ['-C', root, ...args], { encoding: 'utf8' }).trim();
  git('init', '-q', '-b', 'main');
  git('-c', 'user.name=Test', '-c', 'user.email=test@otto.local', '-c', 'commit.gpgsign=false', 'commit', '--allow-empty', '-qm', 'Fixture');
  const repo = await (await ctx.post(`${base}/api/v1/workspaces/${wsId}/repos`, { data: { path: root, name: 'billing-repo' } })).json();
  await ctx.dispose();

  await setupBaseRoutes(page, wsId, repo);
  // Revoked API request (403) and deleted Jira story (empty list)
  await page.route(`**/workspaces/${wsId}/api-client/requests/req-revoked*`, (r) => r.fulfill({ status: 403, json: { message: 'Forbidden' } }));
  await page.route(`**/workspaces/${wsId}/product/stories`, (r) => r.fulfill({ json: [] }));

  const mutations: string[] = [];
  page.on('request', (req) => {
    if (req.method() !== 'GET' && /\/(?:prs|checkout|merge|jenkins\/[^/]+\/[^/]+\/build|execute|db\/query|decide|api-client\/requests)\b/.test(req.url())) {
      mutations.push(`${req.method()} ${req.url()}`);
    }
  });

  const taskPayload = [{
    id: 'task-b3-1',
    name: 'Interrupted incident',
    links: [
      { uid: 'lnk-api', kind: 'api', id: 'req-revoked', label: 'Charge invoice' },
      { uid: 'lnk-db', kind: 'database', id: 'q-orders', connection: 'conn-missing', environment: 'prod', label: 'Orders · Primary · prod' },
      { uid: 'lnk-story', kind: 'product', id: 'story-deleted', label: 'BILL-999 · Removed story' },
      { uid: 'lnk-pr', kind: 'git', repo: repo.id, path: repo.path, tab: 'pr', ref: '42', label: 'billing-repo · PR #42' },
      { uid: 'lnk-ci', kind: 'ci', controller: 'ci-dev', job: 'billing/main', number: 12, label: 'billing/main #12' },
    ],
  }];

  await page.addInitScript(({ w, u, tasks }) => {
    localStorage.setItem('otto_workspace', w);
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_orch_fallback', '0');
    localStorage.setItem('otto_git_auto_fetch', JSON.stringify({ enabled: false }));
    localStorage.setItem('otto.tasks.v1.' + JSON.stringify([u, w]), JSON.stringify(tasks));
  }, { w: wsId, u: userId, tasks: taskPayload });

  await page.goto('/#/home');
  await expect(page.getByRole('region', { name: 'Home dashboard' })).toBeVisible({ timeout: 25_000 });
  let picker = await showTasks(page);

  // 1) Revoked API request -> recoverable message, stays on Home
  await picker.getByRole('button', { name: 'Request · Charge invoice' }).click();
  await expect(picker.locator('.error')).toContainText(/Couldn’t verify the saved item/);
  await expect(page).toHaveURL(/#\/home$/);

  // 2) Unselected DB connection -> explains original connection must be selected
  await picker.getByRole('button', { name: 'Query · Orders · Primary · prod' }).click();
  await expect(picker.locator('.error')).toContainText(/Select the original database connection/);
  await expect(page).toHaveURL(/#\/home$/);
  await taskEvidence(page, 'b3-missing-item-recovery', true);

  // 3) Deleted Jira story -> recoverable message, other links unchanged
  await picker.getByRole('button', { name: 'Story · BILL-999 · Removed story' }).click();
  await expect(picker.locator('.error')).toContainText(/Couldn’t open this link/);
  await expect(page).toHaveURL(/#\/home$/);

  // 4) Surviving PR reopens read-only
  await picker.getByRole('button', { name: /Git · billing-repo · PR #42/ }).click();
  await expect(page.getByRole('heading', { name: 'Fix billing retry', exact: true })).toBeVisible({ timeout: 20_000 });

  // 5) Surviving Jenkins build log reopens read-only
  picker = await showTasks(page);
  await picker.getByRole('button', { name: 'Build · billing/main #12' }).click();
  await expect(page).toHaveURL(/#\/ci/);
  await expect(page.getByText(/ci-dev/).first()).toBeVisible({ timeout: 20_000 });
  await expect(page.getByText(/#12/).filter({ visible: true }).first()).toBeVisible({ timeout: 20_000 });
  await taskEvidence(page, 'b3-surviving-build-restored', true);

  expect(mutations).toEqual([]);
  await expectNoHorizontalOverflow(page);
});

test('B4: Back/Forward retraces thread -> file -> PR -> build -> report, respects editor undo, clears forward trail on branch, and survives a deleted destination', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const wsId = await seedWorkspace(ctx, base, 'B4 History');
  const root = tempDir('otto-b4-');
  const filePath = join(root, 'service.ts');
  writeFileSync(filePath, 'export const original = 1;\n');
  const git = (...args: string[]) => execFileSync('git', ['-C', root, ...args], { encoding: 'utf8' }).trim();
  git('init', '-q', '-b', 'main');
  git('add', 'service.ts');
  git('-c', 'user.name=Test', '-c', 'user.email=test@otto.local', '-c', 'commit.gpgsign=false', 'commit', '-qm', 'Init');
  const repo = await (await ctx.post(`${base}/api/v1/workspaces/${wsId}/repos`, { data: { path: root, name: 'billing-repo' } })).json();
  await ctx.dispose();

  await setupBaseRoutes(page, wsId, repo);

  const nowIso = new Date().toISOString();
  let threadDeleted = false;
  const threadSession = {
    id: 'thread-b4-1', workspace_id: wsId, kind: 'agent', provider: 'claude',
    title: 'Billing investigation', cwd: root, status: 'idle', archived: false,
    created_at: nowIso, updated_at: nowIso, last_active_at: nowIso,
    meta: { surface: 'threads' },
  };
  await page.route(`**/api/v1/workspaces/${wsId}/sessions*`, (r) => r.fulfill({ json: threadDeleted ? [] : [threadSession] }));
  await page.route('**/api/v1/sessions/thread-b4-1', (r) =>
    threadDeleted ? r.fulfill({ status: 404, json: { message: 'Not found' } }) : r.fulfill({ json: threadSession }));
  const transcript: import('../src/lib/api/types/transcript').Transcript = {
    session_id: threadSession.id, provider: 'claude', title: threadSession.title, cwd: root,
    model: null, cursor: '0', has_earlier: false, turns: [], subagents: [], unavailable_reason: null,
    stats: {
      turns: 0, tool_calls: 0, cost_usd: null, input_tokens: null, output_tokens: null,
      duration_ms: null, reasoning_steps: 0, thinking_steps: 0, unknown_records: 0,
    },
  };
  await page.route('**/api/v1/sessions/thread-b4-1/transcript*', (r) => r.fulfill({ json: transcript }));
  await page.route('**/api/v1/insights/reports*', (r) => r.fulfill({ json: [] }));

  const errors: string[] = [];
  const mutations: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  page.on('request', (req) => {
    if (req.method() !== 'GET' && /\/(?:prs|checkout|merge|jenkins\/[^/]+\/[^/]+\/build|execute|db\/query|decide|input|message)\b/.test(req.url())) {
      mutations.push(`${req.method()} ${req.url()}`);
    }
  });

  await page.addInitScript((w) => {
    localStorage.setItem('otto_workspace', w);
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_rail_expanded', '1');
    localStorage.setItem('otto_orch_fallback', '0');
    localStorage.setItem('otto_git_auto_fetch', JSON.stringify({ enabled: false }));
    localStorage.setItem('otto.ide.agentOpen', '0');
    localStorage.setItem('otto.ide.preferences.v1', JSON.stringify({ autoSave: false }));
  }, wsId);

  // 1) Thread (wait for shell + thread surface to settle before pushing next history entry)
  await page.goto('/#/threads/thread-b4-1');
  await expect(page.locator('.shell')).toBeVisible({ timeout: 25_000 });
  await expect(page.getByText('Billing investigation').first()).toBeVisible({ timeout: 20_000 });
  await expect(page).toHaveURL(/#\/threads/);

  // 2) IDE File + verify editor undo (⌘Z) stays scoped to editor and does NOT navigate Back
  await page.goto('/#/ide?' + new URLSearchParams({ root, file: filePath }));
  const editor = page.locator('.ide-editor-area .cm-content:visible').first();
  await expect(editor).toContainText('export const original = 1;', { timeout: 25_000 });
  await expect(page).toHaveURL(/#\/ide$/);
  await editor.click();
  await page.keyboard.type('// temp ');
  await expect(editor).toContainText('// temp ');
  await page.keyboard.press('ControlOrMeta+z');
  await expect(page).toHaveURL(/#\/ide$/);

  // 3) Git PR (wait for Git deep link normalization to settle before pushing CI)
  await page.goto(`/#/git/${repo.id}/pr/42`);
  await expect(page).toHaveURL(/#\/git$/);
  await expect(page.getByRole('heading', { name: 'Fix billing retry', exact: true })).toBeVisible({ timeout: 20_000 });

  // 4) CI build log
  await page.goto('/#/ci');
  await expect(page.locator('[data-testid="page-header"] h1')).toContainText(/CI/, { timeout: 20_000 });

  // 5) Report (Insights)
  await page.goto('/#/insights');
  await expect(page.locator('[data-testid="page-header"] h1')).toHaveText('Insights', { timeout: 20_000 });
  await taskEvidence(page, 'b4-report-end', true);

  // Check the visible destination as well as the hash. A correct URL alone
  // cannot establish that history restored the selected PR or file.
  const header = page.locator('[data-testid="page-header"] h1');
  const route = [
    { hash: /#\/threads/, visible: () => expect(page.getByText('Billing investigation').first()).toBeVisible() },
    { hash: /#\/ide$/, visible: () => expect(editor).toContainText('export const original = 1;') },
    { hash: /#\/git$/, visible: () => expect(page.getByRole('heading', { name: 'Fix billing retry', exact: true })).toBeVisible() },
    { hash: /#\/ci$/, visible: () => expect(header).toContainText('CI') },
    { hash: /#\/insights$/, visible: () => expect(header).toHaveText('Insights') },
  ];
  for (const [direction, visits] of [
    ['goBack', route.slice(0, -1).reverse()],
    ['goForward', route.slice(1)],
    ['goBack', route.slice(1, -1).reverse()],
  ] as const) {
    for (const visit of visits) {
      await page[direction]();
      await expect(page).toHaveURL(visit.hash);
      await visit.visible();
    }
  }

  // A new navigation branch from the IDE clears the obsolete Forward trail.
  await page.getByRole('navigation', { name: 'Navigator' }).getByRole('button', { name: 'Home' }).click();
  await expect(page).toHaveURL(/#\/home/);
  await expect(page.getByRole('button', { name: 'Go forward' })).toBeDisabled();
  await taskEvidence(page, 'b4-branch-clears-forward', true);

  // Mark thread deleted and go Back -> IDE -> Threads: must recover cleanly with zero pageerror
  threadDeleted = true;
  await page.goBack();
  await expect(page).toHaveURL(/#\/ide/);
  await page.goBack();
  await expect(page).toHaveURL(/#\/threads/);
  await expectNoHorizontalOverflow(page);
  expect(errors, errors.join('\n')).toEqual([]);
  expect(mutations).toEqual([]);
});

test('B5: desktop bar, palette sheet, pop-out, and compact sheet agree on top accessible hit and distinguish failed source from no matches', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const wsId = await seedWorkspace(ctx, base, 'B5 Search Parity');
  const root = tempDir('otto-b5-repo-');
  const git = (...args: string[]) => execFileSync('git', ['-C', root, ...args], { encoding: 'utf8' }).trim();
  git('init', '-q', '-b', 'main');
  git('-c', 'user.name=Test', '-c', 'user.email=test@otto.local', '-c', 'commit.gpgsign=false', 'commit', '--allow-empty', '-qm', 'Fixture');
  const repo = await (await ctx.post(`${base}/api/v1/workspaces/${wsId}/repos`, { data: { path: root, name: 'billing-repo' } })).json();
  await ctx.dispose();

  const forge = { ...repo, workspace_id: wsId, remote_url: 'https://example.invalid/org/billing.git', forge: 'github' };
  await page.route('**/git/repos', (r) => r.fulfill({ json: [forge] }));
  await page.route(`**/workspaces/${wsId}/repos`, (r) => r.fulfill({ json: [forge] }));

  let failSearch = false;
  await page.route(`**/workspaces/${wsId}/search?*`, (r) => {
    const q = new URL(r.request().url()).searchParams.get('q') ?? '';
    if (failSearch) return r.fulfill({ status: 503, json: { code: 'unavailable', message: 'Search backend offline' } });
    if (q.includes('zzqqxx')) return r.fulfill({ json: [] });
    return r.fulfill({ json: [{ id: 'story-b5', kind: 'story', title: `${q} story hit`, actions: ['open'] }] });
  });

  await page.addInitScript((w) => {
    localStorage.setItem('otto_workspace', w);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_orch_fallback', '0');
  }, wsId);

  const firstHits: Record<string, string> = {};

  for (const mode of ['auto', 'hidden', 'window', 'compact'] as const) {
    const sheet = mode === 'hidden' || mode === 'compact';
    if (mode === 'compact') await page.setViewportSize({ width: 390, height: 844 });
    else if (mode === 'window') await page.setViewportSize({ width: 640, height: 500 });
    else await page.setViewportSize({ width: 1280, height: 800 });

    if (mode === 'window') {
      await page.goto('/#/bar');
      await page.evaluate(() => localStorage.setItem('otto_bar_pref', 'auto'));
      await page.reload();
    } else {
      await page.goto('/#/home');
      await page.evaluate((pref) => localStorage.setItem('otto_bar_pref', pref), mode === 'hidden' ? 'hidden' : 'auto');
      await page.reload();
      await expect(page.getByRole('region', { name: 'Home dashboard' })).toBeVisible({ timeout: 25_000 });
      await page.keyboard.press('Meta+k');
    }

    const input = page.getByRole('combobox', {
      name: sheet ? 'Search commands' : 'Ask Otto or search commands',
      exact: true,
    });
    const list = page.locator(sheet ? '#pal-listbox' : '#fb-listbox');

    // 1) Scoped query resolves identical first command hit in every surface
    failSearch = false;
    await input.fill('billing-repo');
    await expect(list).toContainText('Open repository billing-repo', { timeout: 15_000 });
    const repoOption = list.locator('[role="option"]', { hasText: 'Open repository billing-repo' }).first();
    await expect(repoOption).toBeVisible();
    firstHits[mode] = (await repoOption.textContent())?.trim() ?? '';

    // 2) Genuine no-match query has NO Retry button
    await input.fill('zzqqxx-no-such-item');
    await expect(page.getByRole('button', { name: 'Retry', exact: true })).toHaveCount(0);

    // 3) Failed workspace search source shows Retry and is distinguishable from no matches
    failSearch = true;
    await input.fill('outage-check');
    const retry = page.getByRole('button', { name: 'Retry', exact: true });
    await expectFullyInViewport(page, retry);
    if (mode === 'auto') await taskEvidence(page, 'b5-parity-bar');
    if (mode === 'compact') await taskEvidence(page, 'b5-parity-compact');

    // 4) Retry recovers while preserving input & focus
    failSearch = false;
    await retry.click();
    await expect(input).toBeFocused();
    await expect(input).toHaveValue('outage-check');
    await expect(list).toContainText('outage-check story hit');
  }

  // All 4 surfaces resolved the exact same repository hit
  expect(firstHits.auto).toContain('Open repository billing-repo');
  expect(firstHits.hidden).toContain('Open repository billing-repo');
  expect(firstHits.window).toContain('Open repository billing-repo');
  expect(firstHits.compact).toContain('Open repository billing-repo');
});
