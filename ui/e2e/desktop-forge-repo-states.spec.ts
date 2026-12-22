// I7 follow-up (inert): provider choice when no repository qualifies, and while
// the repository list is slow or fails. Rows are synthetic and served in the
// page; any git call past the choice is aborted and recorded; nothing is posted.
import { expect, test, type Page, type Route } from '@playwright/test';
import { dirname } from 'node:path';
import { apiCtx } from './seed';
import { createProject, report, saveReport } from './securityReviewFixture';
import { openReviewProject } from './reviewProject';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block' });

type Row = Record<string, unknown>;
const row = (workspace: string, id: string, path: string, forge: string | null, remote: string | null, ws = workspace): Row => ({
  id, workspace_id: ws, name: id, path, remote_url: remote, provider: forge === 'unrecognized' ? null : forge,
  git_account_id: null, created_at: '2026-12-14T00:00:00Z', forge,
});

async function setup(page: Page, label: string) {
  const { ctx, base } = await apiCtx();
  const name = `Forge states ${label} ${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;
  const project = await createProject(ctx, base, name, 1);
  await saveReport(ctx, project, report(1));
  await taskTheme(page);
  const workspace = await openReviewProject(page, ctx, base, project, name);
  const forgeCalls: string[] = [];
  await page.route(/\/api\/v1\/git\/(?!repos$)/, (route) => {
    const req = route.request();
    const path = new URL(req.url()).pathname;
    if (req.method() === 'GET' && !/\/(pulls?|prs?|branches|forks?|permissions|remote|fetch)\b/.test(path)) return route.continue();
    forgeCalls.push(req.method() + ' ' + path);
    return route.abort();
  });
  const openDraft = async () => {
    await page.getByRole('button', { name: 'Security', exact: true }).click({ timeout: 15_000 });
    const group = page.getByTestId('ide-security-page').getByTestId('security-finding-group').first();
    await expect(group).toBeVisible({ timeout: 20_000 });
    const show = group.getByRole('button', { name: 'Show details' });
    if (await show.count()) await show.first().click({ timeout: 10_000 });
    await group.getByRole('button', { name: 'Follow up…' }).click({ timeout: 15_000 });
    return page.getByRole('dialog', { name: 'Follow up on finding' });
  };
  return { ctx, project, workspace, forgeCalls, openDraft };
}

test('no qualifying repository: every forge is missing, nothing is offered and the reason names the exact folder', async ({ page }) => {
  const { ctx, project, workspace, forgeCalls, openDraft } = await setup(page, 'none');
  try {
    const root = project.root;
    const rows = [
      row(workspace, 'outer-github', dirname(root), 'github', 'https://github.example.invalid/acme/outer.git'),
      row(workspace, 'nested-gitlab', root + '/packages/inner', 'gitlab', 'https://gitlab.example.invalid/acme/inner.git'),
      row(workspace, 'sibling-bitbucket', root + '-other', 'bitbucket', 'https://bitbucket.example.invalid/acme/sibling.git'),
      row(workspace, 'elsewhere-github', root, 'github', 'https://github.example.invalid/acme/elsewhere.git', 'wsp_other_fixture'),
      row(workspace, 'server-unrecognized', root, 'unrecognized', 'https://git.example.invalid/scm/acme/app.git'),
      row(workspace, 'no-remote', root, null, null),
    ];
    await page.route('**/api/v1/git/repos', (route) => route.request().method() === 'GET' ? route.fulfill({ json: rows }) : route.abort());
    const draft = await openDraft();
    await draft.getByRole('button', { name: 'Prepare pull request' }).click({ timeout: 15_000 });
    await expect(draft).toContainText('Connect this exact folder to GitHub, GitLab or Bitbucket Cloud in this workspace’s Git view.');
    await expect(draft.getByRole('button', { name: /^Review PR · / })).toHaveCount(0);
    for (const id of ['outer-github', 'nested-gitlab', 'sibling-bitbucket', 'elsewhere-github', 'server-unrecognized', 'no-remote']) {
      await expect(draft).not.toContainText(id);
    }
    await taskEvidence(page, 'forge-none', true);
    // The draft itself is still usable and nothing was sent.
    await expect(draft.getByRole('button', { name: 'Copy draft' })).toBeEnabled();
    expect(forgeCalls).toEqual([]);
  } finally {
    await ctx.dispose();
  }
});

test('a slow, then failing repository list offers nothing until a successful retry, and never a stale choice', async ({ page }) => {
  const { ctx, project, workspace, forgeCalls, openDraft } = await setup(page, 'delay');
  try {
    const exact = [row(workspace, 'exact-gitlab', project.root, 'gitlab', 'https://gitlab.example.invalid/acme/app.git')];
    let mode: 'hold' | 'fail' | 'ok' = 'hold';
    let release = () => {};
    let held = false;
    let reads = 0;
    await page.route('**/api/v1/git/repos', async (route: Route) => {
      if (route.request().method() !== 'GET') return route.abort();
      reads++;
      if (mode === 'hold') {
        held = true;
        await new Promise<void>((resolve) => { release = resolve; });
        return route.fulfill({ status: 503, json: { message: 'Repository list temporarily unavailable' } });
      }
      if (mode === 'fail') return route.fulfill({ status: 503, json: { message: 'Repository list temporarily unavailable' } });
      return route.fulfill({ json: exact });
    });
    const draft = await openDraft();
    const prepare = draft.getByRole('button', { name: 'Prepare pull request' });
    await prepare.click({ timeout: 15_000 });
    await expect.poll(() => held).toBe(true);
    // While the list is pending: a loading state, no choice, the draft locked.
    await expect(draft.getByText(/Loading repositories/i)).toBeVisible();
    await expect(draft.getByRole('button', { name: /^Review PR · / })).toHaveCount(0);
    await expect(prepare).toBeDisabled();
    await expect(draft.getByRole('textbox', { name: 'Title' })).toBeDisabled();
    await taskEvidence(page, 'forge-loading', true);
    // The delayed reply fails, and so does every read until the service is back
    // (the client repeats a 503 right after a boot): an inline error with
    // Retry, still no choice.
    mode = 'fail';
    release();
    await expect(draft.getByRole('button', { name: 'Retry' })).toBeVisible();
    await expect(draft).toContainText('Repository list temporarily unavailable');
    await expect(draft.getByRole('button', { name: /^Review PR · / })).toHaveCount(0);
    await taskEvidence(page, 'forge-failed', true);
    const failed = reads;
    await draft.getByRole('button', { name: 'Retry' }).click();
    await expect.poll(() => reads).toBeGreaterThan(failed);
    await expect(draft.getByRole('button', { name: 'Retry' })).toBeVisible();
    await expect(draft.getByRole('button', { name: /^Review PR · / })).toHaveCount(0);
    mode = 'ok';
    await draft.getByRole('button', { name: 'Retry' }).click();
    await expect(draft.getByRole('button', { name: /^Review PR · / })).toHaveText(['Review PR · exact-gitlab · gitlab']);
    await expect(draft.getByRole('textbox', { name: 'Title' })).toBeEnabled();
    // A later refresh that fails must not keep offering the earlier list.
    mode = 'fail';
    await prepare.click();
    await expect(draft.getByRole('button', { name: /^Review PR · / })).toHaveCount(0);
    await prepare.click();
    await expect(draft.getByRole('button', { name: 'Retry' })).toBeVisible();
    await expect(draft.getByRole('button', { name: /^Review PR · / })).toHaveCount(0);
    expect(forgeCalls).toEqual([]);
  } finally {
    await ctx.dispose();
  }
});
