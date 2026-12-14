// I7 (inert): which repository "Prepare pull request" offers for a finding,
// per forge. The repository list is fulfilled in the page from synthetic
// rows. Composer tests intercept repository and link requests in the page.
// The boundary is Otto's UI and outgoing request shape. Provider services
// are deliberately outside this test.
import { expect, test } from '@playwright/test';
import { writeFileSync } from 'node:fs';
import { dirname } from 'node:path';
import { apiCtx } from './seed';
import { createProject, report, saveReport } from './securityReviewFixture';
import { openReviewProject } from './reviewProject';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block' });

test('each forge offers only the exact folder in this workspace; nested, outer and unsupported repositories never match', async ({ page }, info) => {
  test.setTimeout(120_000);
  const { ctx, base } = await apiCtx();
  try {
    const name = 'Forge choice ' + info.project.name + ' ' + info.repeatEachIndex;
    const project = await createProject(ctx, base, name, 1);
    await saveReport(ctx, project, report(1));
    await taskTheme(page);
    const workspace = await openReviewProject(page, ctx, base, project, name);

    const root = project.root;
    const row = (id: string, path: string, forge: string | null, remote: string | null, ws = workspace) => ({
      id, workspace_id: ws, name: id, path, remote_url: remote, provider: forge === 'unrecognized' ? null : forge,
      git_account_id: null, created_at: '2026-12-14T00:00:00Z', forge,
    });
    const repos = [
      row('exact-github', root, 'github', 'https://github.example.invalid/acme/app.git'),
      row('exact-gitlab', root, 'gitlab', 'https://gitlab.example.invalid/acme/app.git'),
      row('exact-bitbucket', root, 'bitbucket', 'https://bitbucket.example.invalid/acme/app.git'),
      row('outer-github', dirname(root), 'github', 'https://github.example.invalid/acme/outer.git'),
      row('nested-github', root + '/packages/inner', 'github', 'https://github.example.invalid/acme/inner.git'),
      row('sibling-github', root + '-other', 'github', 'https://github.example.invalid/acme/sibling.git'),
      row('slash-github', root + '/', 'github', 'https://github.example.invalid/acme/slash.git'),
      row('other-ws-github', root, 'github', 'https://github.example.invalid/acme/elsewhere.git', 'wsp_other_fixture'),
      row('server-unrecognized', root, 'unrecognized', 'https://git.example.invalid/scm/acme/app.git'),
      row('no-remote', root, null, null),
    ];
    const forgeCalls: string[] = [];
    await page.route('**/api/v1/git/repos', (route) => route.request().method() === 'GET'
      ? route.fulfill({ json: repos }) : route.abort());
    // Anything past the choice (branches, PR creation, forge APIs) must not run.
    // Local repository lookups (GET …/git/repos/resolve) read the daemon's own table and pass.
    await page.route(/\/api\/v1\/git\/(?!repos$)/, (route) => {
      const req = route.request();
      const path = new URL(req.url()).pathname;
      if (req.method() === 'GET' && !/\/(pulls?|prs?|branches|forks?|permissions|remote|fetch)\b/.test(path)) return route.continue();
      forgeCalls.push(req.method() + ' ' + path);
      return route.abort();
    });

    await page.getByRole('button', { name: 'Security', exact: true }).click({ timeout: 15_000 });
    const group = page.getByTestId('ide-security-page').getByTestId('security-finding-group').first();
    await expect(group).toBeVisible({ timeout: 20_000 });
    const show = group.getByRole('button', { name: 'Show details' });
    if (await show.count()) await show.first().click({ timeout: 10_000 });
    await group.getByRole('button', { name: 'Follow up…' }).click({ timeout: 15_000 });
    const draft = page.getByRole('dialog', { name: 'Follow up on finding' });
    await draft.getByRole('button', { name: 'Prepare pull request' }).click({ timeout: 15_000 });
    await expect(draft).toContainText('Creating the PR marks this finding in progress. Otto leaves the code unchanged.');
    const offered = draft.getByRole('button', { name: /^Review PR · / });
    await expect(offered).toHaveCount(3);
    const labels = (await offered.allTextContents()).map((t) => t.replace(/\s+/g, ' ').trim()).sort();
    expect(labels).toEqual(['Review PR · exact-bitbucket · bitbucket', 'Review PR · exact-github · github', 'Review PR · exact-gitlab · gitlab']);
    await taskEvidence(page, 'forge-choice', true);
    // Closing without choosing sends nothing.
    await draft.getByRole('button', { name: 'Close' }).first().click({ timeout: 10_000 }).catch(async () => page.keyboard.press('Escape'));
    await expect(draft).toBeHidden();
    expect(forgeCalls).toEqual([]);

    const entries = {
      github: { selection: 'pass (inert: exact folder offered; outer, nested, sibling, trailing-slash and other-workspace repos excluded)', live: 'out of scope' },
      gitlab: { selection: 'pass (inert)', live: 'out of scope' },
      bitbucket: { selection: 'pass (inert, Bitbucket Cloud)', live: 'out of scope' },
      unrecognized: { selection: 'blocked: remote that is not GitHub, GitLab or Bitbucket Cloud (for example Bitbucket Server) is not offered', live: 'unsupported connection type' },
      noRemote: { selection: 'blocked: repository without a remote is not offered', live: 'n/a' },
    };
    writeFileSync(info.outputPath('forges.json'), JSON.stringify({ offered: labels, entries }, null, 2));
  } finally {
    await ctx.dispose();
  }
});

// Per forge: only the exact folder in this workspace is offered. The outer folder,
// a nested repository, a shared-prefix sibling and the same root in another
// workspace are each present for that forge and must never be offered.
for (const forge of ['github', 'gitlab', 'bitbucket'] as const) {
  test(`${forge}: outer, nested, sibling and other-workspace repositories are never offered`, async ({ page }, info) => {
    test.setTimeout(120_000);
    const { ctx, base } = await apiCtx();
    try {
      const name = `Forge ${forge} ${info.project.name} ${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;
      const project = await createProject(ctx, base, name, 1);
      await saveReport(ctx, project, report(1));
      await taskTheme(page);
      const workspace = await openReviewProject(page, ctx, base, project, name);
      const root = project.root;
      const remote = (repo: string) => `https://${forge}.example.invalid/acme/${repo}.git`;
      const row = (id: string, path: string, ws = workspace) => ({
        id, workspace_id: ws, name: id, path, remote_url: remote(id), provider: forge,
        git_account_id: null, created_at: '2026-12-14T00:00:00Z', forge,
      });
      const excluded = {
        outer: row(`outer-${forge}`, dirname(root)),
        nested: row(`nested-${forge}`, root + '/packages/inner'),
        sibling: row(`sibling-${forge}`, root + '-other'),
        otherWorkspace: row(`elsewhere-${forge}`, root, 'wsp_other_fixture'),
      };
      const repos = [row(`exact-${forge}`, root), ...Object.values(excluded)];
      const forgeCalls: string[] = [];
      await page.route('**/api/v1/git/repos', (route) => route.request().method() === 'GET'
        ? route.fulfill({ json: repos }) : route.abort());
      await page.route(/\/api\/v1\/git\/(?!repos$)/, (route) => {
        const req = route.request();
        const path = new URL(req.url()).pathname;
        if (req.method() === 'GET' && !/\/(pulls?|prs?|branches|forks?|permissions|remote|fetch)\b/.test(path)) return route.continue();
        forgeCalls.push(req.method() + ' ' + path);
        return route.abort();
      });

      await page.getByRole('button', { name: 'Security', exact: true }).click({ timeout: 15_000 });
      const group = page.getByTestId('ide-security-page').getByTestId('security-finding-group').first();
      await expect(group).toBeVisible({ timeout: 20_000 });
      const show = group.getByRole('button', { name: 'Show details' });
      if (await show.count()) await show.first().click({ timeout: 10_000 });
      await group.getByRole('button', { name: 'Follow up…' }).click({ timeout: 15_000 });
      const draft = page.getByRole('dialog', { name: 'Follow up on finding' });
      await draft.getByRole('button', { name: 'Prepare pull request' }).click({ timeout: 15_000 });
      const offered = draft.getByRole('button', { name: /^Review PR · / });
      await expect(offered).toHaveText([`Review PR · exact-${forge} · ${forge}`]);
      const labels = (await offered.allTextContents()).map((t) => t.replace(/\s+/g, ' ').trim());
      const shown = await draft.innerText();
      const leaked = Object.values(excluded).map((r) => r.id).filter((id) => shown.includes(id));
      expect(leaked).toEqual([]);
      await taskEvidence(page, `forge-${forge}-exclusions`, true);
      await draft.getByRole('button', { name: 'Close' }).first().click({ timeout: 10_000 }).catch(async () => page.keyboard.press('Escape'));
      await expect(draft).toBeHidden();
      expect(forgeCalls).toEqual([]);
      writeFileSync(info.outputPath(`forge-${forge}.json`), JSON.stringify({
        forge, supplied: repos.map((r) => ({ id: r.id, kind: r.id.split('-')[0], sameWorkspace: r.workspace_id === workspace, relation: r.path === root ? 'exact' : r.path.startsWith(root + '/') ? 'nested' : root.startsWith(r.path + '/') ? 'outer' : 'sibling' })),
        offered: labels, leakedExcludedNames: leaked, forgeCalls,
      }, null, 2));
    } finally {
      await ctx.dispose();
    }
  });

  test(`${forge}: fork origin, existing request, denied submission and deliberate retry stay on the chosen repository`, async ({ page }, info) => {
    test.setTimeout(90_000);
    const { ctx, base } = await apiCtx();
    let release!: () => void;
    const held = new Promise<void>(resolve => { release = resolve; });
    try {
      const name = `Forge draft ${forge} ${info.testId.slice(-8)}-${info.repeatEachIndex}`;
      const project = await createProject(ctx, base, name, 1);
      const { scanId, saved } = await saveReport(ctx, project, report(1));
      const detail = await (await ctx.get(saved)).json();
      const fingerprint = detail.findings[0].fingerprint;
      await taskTheme(page);
      const workspace = await openReviewProject(page, ctx, base, project, name);
      const provider = { github: 'GitHub', gitlab: 'GitLab', bitbucket: 'Bitbucket' }[forge];
      const repo = (owner: string, path: string) => ({
        id: `${forge}-${owner}`, workspace_id: workspace, name: `${owner}/sample`, path, forge, provider: forge,
        remote_url: `https://${forge}.example.invalid/${owner}/sample.git`, git_account_id: null, created_at: '2026-12-14T00:00:00Z',
      });
      const fork = repo('contributor', project.root);
      const parent = repo('upstream', dirname(project.root));
      const branches = ['work', 'existing', 'update/docs', 'main'].map(name => ({ name, is_current: name === 'work' }));
      const remote = ['origin/main', 'upstream/main', 'origin/release/next'].map(name => ({ name }));
      const duplicate = forge === 'gitlab' ? 'Merge request !23 already exists.' : 'Pull request #23 already exists.';
      const denied = 'This project requires contributor access.';
      const attempts: { path: string; body: unknown }[] = [];
      const unexpected: string[] = [];
      let submissions = 0;
      let links = 0;
      // Even a failing assertion cannot send the fake push, request or link
      // outside this page. Only unrelated local UI reads use the test daemon.
      await page.route(/^https?:\/\//, async route => {
        const req = route.request();
        const { hostname, pathname } = new URL(req.url());
        const method = req.method();
        const reject = () => {
          unexpected.push(method + ' ' + pathname);
          return route.abort();
        };
        if (!['127.0.0.1', 'localhost', '[::1]'].includes(hostname)) return reject();
        const path = pathname.replace(/^\/api\/v1\//, '');
        if (method === 'POST' && path === 'ide/fs/watch') return route.fulfill({ json: { watched: [] } });
        if ((method === 'POST' && path === `workspaces/${workspace}/repos/detect`) ||
          (method === 'GET' && path === 'git/repos/resolve')) {
          return route.fulfill({ status: 404, json: { message: 'No local checkout' } });
        }
        if (path === 'git/repos' && method === 'GET') return route.fulfill({ json: [parent, fork] });
        if (method === 'GET' && pathname === new URL(saved).pathname) return route.fulfill({ json: detail });
        if (path === `ide/projects/${project.id}/security/manage` && method === 'POST') {
          attempts.push({ path: 'link', body: req.postDataJSON() });
          if (++links === 1) return route.fulfill({ status: 503, json: { message: 'Link temporarily unavailable.' } });
          detail.annotations.in_progress = { [fingerprint]: { repo_id: fork.id, number: 42 } };
          return route.fulfill({ json: {} });
        }
        const prefix = `repos/${fork.id}/`;
        if (!path.startsWith(prefix)) {
          if (/^(?:git|repos)\//.test(path) || !['GET', 'OPTIONS'].includes(method)) return reject();
          return route.fallback();
        }
        const op = path.slice(prefix.length);
        if (method === 'GET') {
          if (op === 'branches') return route.fulfill({ json: branches });
          if (op === 'refs') return route.fulfill({ json: { local: branches, remote, tags: [] } });
          if (op === 'file') return route.fulfill({ json: { exists: false } });
          return reject();
        }
        if (method !== 'POST') return reject();
        attempts.push({ path: op, body: req.postDataJSON() });
        if (op === 'push/preflight') return route.fulfill({ json: { ok: true } });
        if (op === 'push') return route.fulfill({ json: { branch: 'work', changes: [], ahead: 0, behind: 0 } });
        if (op !== 'prs') return reject();
        if (++submissions === 1) {
          await held;
          return route.fulfill({ status: 409, json: { code: 'conflict', message: duplicate } });
        }
        if (submissions === 2) return route.fulfill({ status: 403, json: { code: 'forbidden', message: denied } });
        return route.fulfill({ json: { number: 42, title: 'Updated example' } });
      });

      await page.getByRole('button', { name: 'Security', exact: true }).click();
      const group = page.getByTestId('ide-security-page').getByTestId('security-finding-group').first();
      await expect(group).toBeVisible({ timeout: 20_000 });
      const show = group.getByRole('button', { name: 'Show details' });
      if (await show.count()) await show.first().click();
      await group.getByRole('button', { name: 'Follow up…' }).click();
      const draft = page.getByRole('dialog', { name: 'Follow up on finding' });
      await draft.getByLabel('Title', { exact: true }).fill('Updated example');
      await draft.getByLabel('Description').fill('Review this sample.');
      await draft.getByRole('button', { name: 'Prepare pull request' }).click();
      const offered = draft.getByRole('button', { name: /^Review PR · / });
      await expect(offered).toHaveText([`Review PR · ${fork.name} · ${forge}`]);
      await offered.click();
      const composer = page.getByRole('dialog', { name: 'New pull request' });
      const source = composer.getByLabel('Source', { exact: true });
      const target = composer.getByLabel('Target', { exact: true });
      const submit = composer.getByRole('button', { name: 'Open pull request', exact: true });
      await expect(source).toHaveValue('work');
      await expect(target).toHaveValue('main');
      await expect(composer).toContainText(`${provider} in ${fork.name}`);
      await source.selectOption('main');
      await expect(submit).toBeDisabled();
      await source.selectOption('existing');
      await target.selectOption('release/next');
      const assertDraft = async (head: string) => {
        await expect(source).toHaveValue(head);
        await expect(target).toHaveValue('release/next');
        await expect(composer.getByLabel('Title', { exact: true })).toHaveValue('Updated example');
        await expect(composer.getByLabel('Description')).toHaveValue('Review this sample.');
        await expect(submit).toBeEnabled();
      };
      const submission = (branch: string) => [
        { path: 'push/preflight', body: { branch } },
        { path: 'push', body: { branch, preflight_ack: true } },
        { path: 'prs', body: { title: 'Updated example', description: 'Review this sample.', source_branch: branch, target_branch: 'release/next' } },
      ];
      await assertDraft('existing');
      await taskEvidence(page, `${forge}-fork-preview`);
      expect(attempts).toEqual([]);
      await submit.dblclick();
      await expect(composer.getByRole('button', { name: 'Opening…' })).toBeDisabled();
      await expect(source).toBeDisabled();
      await expect(target).toBeDisabled();
      await expect.poll(() => submissions).toBe(1);
      expect(attempts).toEqual(submission('existing'));
      release();
      const creationError = page.locator('.toasts [role="alert"]').filter({ hasText: 'Couldn’t open the pull request' });
      await expect(creationError).toContainText(duplicate);
      await expect(creationError.getByRole('button', { name: 'Copy error' })).toBeVisible();
      await assertDraft('existing');
      await taskEvidence(page, `${forge}-existing-request`);
      expect(attempts).toEqual(submission('existing'));
      await source.selectOption('update/docs');
      await submit.click();
      await expect(creationError).toContainText(denied);
      await expect(creationError).not.toContainText(duplicate);
      await expect(creationError.getByRole('button', { name: 'Dismiss' })).toBeVisible();
      await assertDraft('update/docs');
      await taskEvidence(page, `${forge}-permission-denied`);
      const beforeRetry = [...submission('existing'), ...submission('update/docs')];
      expect(attempts).toEqual(beforeRetry);
      await submit.click();
      await expect(composer).toBeHidden();
      await expect(draft).toContainText('PR #42 created');
      await expect(creationError).toHaveCount(0);
      const link = {
        path: 'link', body: { action: 'review_finding', scan_id: scanId, fingerprint,
          decision: { state: 'in_progress', repo_id: fork.id, number: 42 } },
      };
      const created = [...beforeRetry, ...submission('update/docs'), link];
      await expect(draft).toContainText('Link temporarily unavailable.');
      expect(attempts).toEqual(created);
      await taskEvidence(page, `${forge}-link-failed`);
      await draft.getByRole('button', { name: 'Retry' }).click();
      await expect(draft).toBeHidden();
      const panel = page.getByTestId('ide-security-page');
      await expect(panel).toContainText('1 in progress · 0 not relevant');
      await panel.getByRole('button', { name: 'Include reviewed findings' }).click();
      await expect(group.getByRole('button', { name: 'In progress · PR #42' })).toBeVisible();
      await expect(group.getByRole('button', { name: 'Follow up…' })).toHaveCount(0);
      await expect(page.getByRole('button', { name: 'Open PR', exact: true })).toBeVisible();
      const resolution = group.locator('.resolution');
      await expect(resolution).toHaveText('In progress');
      await expect.poll(() => resolution.evaluate(el => {
        const rect = el.getBoundingClientRect();
        return el.contains(document.elementFromPoint(rect.left + rect.width / 2, rect.top + rect.height / 2));
      })).toBe(true);
      await taskEvidence(page, `${forge}-linked`);
      expect(attempts).toEqual([...created, link]);
      expect(unexpected).toEqual([]);
      writeFileSync(info.outputPath(`forge-${forge}-attempts.json`), JSON.stringify({
        forge, repository: fork.id, submissions, operations: attempts.map(a => a.path), unexpected,
      }, null, 2));
    } finally {
      release();
      await ctx.dispose();
    }
  });
}
