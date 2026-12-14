// I8-205 (saved references only): a linked pull request's state on the forge
// is read, never written. A reopened, deleted (404) or inaccessible (403) PR
// and a merged PR all leave the saved review exactly as it was: "In progress ·
// PR #N", one history event, no new work offered. Merged is not resolved. And
// a page reload between "PR created" and its local link save documents what
// survives. Every Git and forge call is answered inside the browser: no
// provider, remote or forge host is contacted.
import { expect, test, type Page } from '@playwright/test';
import { writeFileSync } from 'node:fs';
import { apiCtx } from './seed';
import { createProject, report, saveReport } from './securityReviewFixture';
import { openReviewProject } from './reviewProject';
import { taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block' });

const at = '2026-12-14T00:00:00Z';
const clean = { branch: 'main', upstream: null, ahead: 0, behind: 0, changes: [] };

/** Records any http(s)/ws(s) request that leaves loopback. */
function guard(page: Page) {
  const external: string[] = [];
  const errors: string[] = [];
  page.on('pageerror', e => errors.push(e.message));
  page.on('request', r => {
    const { protocol, hostname } = new URL(r.url());
    if (/^(https?|wss?):$/.test(protocol) && !['127.0.0.1', 'localhost', '[::1]'].includes(hostname)) external.push(r.method() + ' ' + hostname);
  });
  return { external, errors };
}

function fixtureRepo(workspace: string, root: string) {
  return { id: 'local-fixture', workspace_id: workspace, path: root, name: 'Local fixture',
    provider: 'github', forge: 'github', remote_url: 'https://forge.example.invalid/team/fixture.git',
    git_account_id: null, created_at: at };
}

function prBody(number: number, state: string) {
  return { number, title: 'Review update', state, author: 'reviewer', source_branch: 'review', target_branch: 'main',
    url: 'https://forge.example.invalid/team/fixture/pull/' + number, updated_at: at, draft: false, head_sha: 'abc1234',
    description_md: '', approved_by: [], reviewers: [], mergeable: state === 'open', comments: [] };
}

type Forge = 'reopened' | 'deleted' | 'inaccessible' | 'merged';

// What the linked PR's page reads as, per forge answer. "reopened" is a PR
// first read as closed, then read again as open.
for (const forge of ['reopened', 'deleted', 'inaccessible', 'merged'] as Forge[]) {
  test('a linked PR that is ' + forge + ' on the forge keeps the saved review in progress with one event and no writes', async ({ page }, info) => {
    test.setTimeout(90_000);
    const { ctx, base } = await apiCtx();
    try {
      const name = 'PR state ' + forge + ' ' + info.project.name + ' ' + info.repeatEachIndex;
      const project = await createProject(ctx, base, name, 2);
      const { saved, security, scanId } = await saveReport(ctx, project, report(2));
      const { findings } = await (await ctx.get(saved)).json();
      const fingerprint: string = findings.find((f: { rule: string }) => f.rule === 'sample-00001').fingerprint;
      const decision = { state: 'in_progress', repo_id: 'local-fixture', number: 12 };
      await expect(await ctx.post(security + '/manage', { data: {
        action: 'review_finding', scan_id: scanId, fingerprint, previous: null, decision,
      } })).toBeOK();
      const status = async () => (await ctx.get(saved + '/review-status')).json();
      const history = async () => (await ctx.get(saved + '/review-history?fingerprint=' + encodeURIComponent(fingerprint))).json();
      const before = await status();
      expect(before).toMatchObject({ open: 1, in_progress: 1, not_relevant: 0 });
      const { external, errors } = guard(page);
      const writes: string[] = [];
      let reads = 0;
      // The forge's current answer for PR #12.
      let answer: { status: number; json: unknown } =
        forge === 'deleted' ? { status: 404, json: { message: 'Not Found' } }
          : forge === 'inaccessible' ? { status: 403, json: { message: 'forbidden: Resource not accessible by integration' } }
            : { status: 200, json: prBody(12, forge === 'reopened' ? 'declined' : 'merged') };
      await taskTheme(page);
      await page.addInitScript(() => localStorage.setItem('otto_git_auto_fetch', JSON.stringify({ enabled: false })));
      const workspace = await openReviewProject(page, ctx, base, project, name);
      await page.route('**/api/v1/git/repos', route => {
        if (route.request().method() === 'GET') return route.fulfill({ json: [fixtureRepo(workspace, project.root)] });
        writes.push(route.request().method() + ' git/repos');
        return route.abort();
      });
      await page.route('**/api/v1/repos/local-fixture/**', route => {
        const req = route.request();
        const path = new URL(req.url()).pathname.split('/local-fixture/')[1];
        if (req.method() === 'POST' && path === 'fetch') return route.fulfill({ json: clean });
        if (req.method() !== 'GET') {
          writes.push(req.method() + ' ' + path);
          return route.abort();
        }
        if (path === 'status') return route.fulfill({ json: clean });
        if (path === 'refs') return route.fulfill({ json: { head: 'abc1234', branch: 'main', local: [{ name: 'main', sha: 'abc1234' }], remote: [], tags: [] } });
        if (path === 'prs/12') {
          reads++;
          return route.fulfill(answer);
        }
        if (path.startsWith('prs/12/') && answer.status !== 200) return route.fulfill(answer);
        if (path === 'prs/12/checks') return route.fulfill({ json: { ci: { state: 'success', total: 0, passed: 0, failed: 0, url: null }, checks: [] } });
        if (path === 'prs/12/diff') return route.fulfill({ json: { files: [], total_added: 0, total_deleted: 0 } });
        if (path === 'prs') return route.fulfill({ json: { items: [], page: 1, per_page: 30, has_more: false } });
        return route.fulfill({ json: [] });
      });
      // Reading a PR never writes the saved review (no auto-resolve, no auto-reopen).
      await page.route('**/api/v1/ide/**/security/**', route => {
        const req = route.request();
        if (req.method() === 'GET') return route.fallback();
        writes.push(req.method() + ' review');
        return route.abort();
      });

      await page.getByRole('button', { name: 'Security', exact: true }).click();
      await expect(page).toHaveURL(/#\/ide\/security$/);
      const panel = page.getByTestId('ide-security-page');
      const groups = panel.getByTestId('security-finding-group');
      const row = groups.filter({ hasText: 'sample-00001' });
      const link = row.getByRole('button', { name: 'In progress · PR #12', exact: true });
      const checkPending = async () => {
        await expect(row).toHaveCount(1, { timeout: 20_000 });
        const expand = row.getByRole('button', { name: 'Show details' });
        if (await expand.count()) await expand.first().click();
        await expect(link).toBeVisible();
        await expect(row.getByRole('button', { name: 'Follow up…' })).toHaveCount(0);
        // Never a terminal word: the PR's state is not the finding's verification.
        await expect(row.getByRole('button', { name: /^(Resolved|Fixed|Verified|Closed)\b/ })).toHaveCount(0);
      };
      await expect(groups).toHaveCount(1, { timeout: 20_000 });
      await panel.getByRole('button', { name: 'Include reviewed findings' }).click();
      await checkPending();
      const prStatus = page.getByTestId('pr-status');
      const open = async () => {
        await link.click();
        await expect(page).toHaveURL(/#\/git$/, { timeout: 20_000 });
      };
      const back = async () => {
        await page.goBack();
        await expect(page).toHaveURL(/#\/ide\/security$/, { timeout: 20_000 });
        await checkPending();
      };
      const seen: string[] = [];
      await open();
      if (forge === 'deleted' || forge === 'inaccessible') {
        // The PR page says it could not be read and why; it does not pretend a state.
        await expect(page.getByText('Couldn’t load this pull request')).toBeVisible({ timeout: 20_000 });
        await expect(page.getByText(forge === 'deleted' ? 'It no longer exists, or this daemon doesn’t serve it.'
          : /^You don’t have access to this/)).toBeVisible();
        await expect(page.getByRole('button', { name: 'Retry' }).first()).toBeVisible();
        await expect(prStatus).toHaveCount(0);
        seen.push(forge === 'deleted' ? '404 error view' : '403 error view');
      } else if (forge === 'merged') {
        await expect(prStatus).toHaveText('Merged', { timeout: 20_000 });
        seen.push('Merged');
      } else {
        await expect(prStatus).toHaveText('Closed without merging', { timeout: 20_000 });
        seen.push('Closed without merging');
        await back();
        answer = { status: 200, json: prBody(12, 'open') };
        const readsBefore = reads;
        await open();
        // ACTUAL: the PR page first paints its stale-while-revalidate copy
        // (fresh for 45 s), so the reopen is not shown on arrival.
        await expect(prStatus).toBeVisible({ timeout: 20_000 });
        seen.push('on return: ' + (await prStatus.innerText()).trim() + ' (reads ' + readsBefore + ' -> ' + reads + ')');
        await page.getByRole('button', { name: 'More pull request actions' }).click();
        await page.getByRole('menuitem', { name: 'Refresh' }).click();
        await expect(prStatus).toHaveText('Waiting for review', { timeout: 20_000 });
        expect(reads).toBeGreaterThan(readsBefore);
        seen.push('after Refresh: Waiting for review (reads ' + reads + ')');
      }
      await page.screenshot({ path: info.outputPath('pr-' + forge + '.png'), animations: 'disabled' });
      await back();
      await page.screenshot({ path: info.outputPath('review-after-' + forge + '.png'), animations: 'disabled' });
      expect(reads).toBeGreaterThan(0);
      expect(await status()).toEqual(before);
      const log = await history();
      expect(log.current).toEqual(decision);
      expect(log.events.map((e: { decision: unknown }) => e.decision)).toEqual([decision]);
      expect(writes).toEqual([]);
      expect(external).toEqual([]);
      expect(errors).toEqual([]);
      writeFileSync(info.outputPath('pr-state.json'), JSON.stringify({ forge, seen, reads, status: before, events: 1, writes, external }, null, 2));
    } finally {
      await ctx.dispose();
    }
  });
}

// Interrupted creation: the forge PR exists (#21) but the page reloads while
// its local link save is still in flight. This records the ACTUAL behaviour:
// nothing creates a second PR on its own, the saved review has no link, and
// the row offers "Follow up…" again with no trace of PR #21 (the receipt was
// component state). The identity is not recoverable from the Security page.
test('a reload between PR creation and its link save recovers the original PR without creating another', async ({ page }, info) => {
  test.setTimeout(120_000);
  const { ctx, base } = await apiCtx();
  let release!: () => void;
  const held = new Promise<void>(resolve => { release = resolve; });
  try {
    const name = 'Interrupted ' + info.project.name + ' ' + info.repeatEachIndex;
    const project = await createProject(ctx, base, name, 2);
    const { saved, scanId } = await saveReport(ctx, project, report(2));
    const { findings } = await (await ctx.get(saved)).json();
    const fingerprint: string = findings.find((f: { rule: string }) => f.rule === 'sample-00001').fingerprint;
    const history = async () => (await ctx.get(saved + '/review-history?fingerprint=' + encodeURIComponent(fingerprint))).json();
    const { external, errors } = guard(page);
    const writes: string[] = [];
    const creates: Record<string, unknown>[] = [];
    const dialogs: string[] = [];
    let linkSaves = 0;
    page.on('dialog', d => { dialogs.push(d.type()); void d.accept(); });
    await taskTheme(page);
    await page.addInitScript(() => localStorage.setItem('otto_git_auto_fetch', JSON.stringify({ enabled: false })));
    const workspace = await openReviewProject(page, ctx, base, project, name);
    const created = { ...prBody(21, 'open'), source_branch: 'fix/sample', head_sha: 'def5678' };
    await page.route('**/api/v1/git/repos', route => {
      if (route.request().method() === 'GET') return route.fulfill({ json: [fixtureRepo(workspace, project.root)] });
      writes.push(route.request().method() + ' git/repos');
      return route.abort();
    });
    await page.route('**/api/v1/repos/local-fixture/**', route => {
      const req = route.request();
      const path = new URL(req.url()).pathname.split('/local-fixture/')[1];
      if (req.method() === 'GET') {
        if (path === 'branches') return route.fulfill({ json: [
          { name: 'main', is_current: true, upstream: null },
          { name: 'fix/sample', is_current: false, upstream: null },
        ] });
        if (path === 'refs') return route.fulfill({ json: { head: 'abc1234', branch: 'main',
          local: [{ name: 'main', sha: 'abc1234' }, { name: 'fix/sample', sha: 'def5678' }], remote: [], tags: [] } });
        if (path === 'status') return route.fulfill({ json: clean });
        return route.fulfill({ json: [] });
      }
      if (path === 'push/preflight') return route.fulfill({ json: { ok: true } });
      if (path === 'push' || path === 'fetch') return route.fulfill({ json: clean });
      if (path === 'prs') {
        const body = req.postDataJSON() as Record<string, unknown>;
        creates.push(body);
        return route.fulfill({ json: { ...created, title: body.title } });
      }
      writes.push(req.method() + ' ' + path);
      return route.abort();
    });
    // The link save is held in the browser until after the reload, then dropped:
    // the daemon never sees it.
    await page.route('**/api/v1/ide/**/security/**', async route => {
      const req = route.request();
      if (req.method() === 'GET') return route.fallback();
      if ((req.postDataJSON() as { action?: string } | null)?.action === 'review_finding') {
        linkSaves++;
        if (linkSaves > 1) return route.fallback();
        await held;
        return route.abort().catch(() => undefined);
      }
      writes.push(req.method() + ' review');
      return route.abort();
    });

    await page.getByRole('button', { name: 'Security', exact: true }).click();
    await expect(page).toHaveURL(/#\/ide\/security$/);
    const panel = page.getByTestId('ide-security-page');
    const groups = panel.getByTestId('security-finding-group');
    const row = groups.filter({ hasText: 'sample-00001' });
    const expand = async () => {
      await expect(row).toHaveCount(1, { timeout: 20_000 });
      const show = row.getByRole('button', { name: 'Show details' });
      if (await show.count()) await show.first().click();
    };
    await expand();
    await row.getByRole('button', { name: 'Follow up…' }).click();
    const followUp = page.getByRole('dialog', { name: 'Follow up on finding' });
    await expect(followUp.getByLabel('Title', { exact: true })).not.toHaveValue('');
    await followUp.getByRole('button', { name: 'Prepare pull request' }).click();
    await followUp.getByRole('button', { name: /^Review PR · Local fixture/ }).click();
    const composer = page.getByRole('dialog', { name: 'New pull request' });
    await composer.locator('#pr-src').selectOption('fix/sample');
    await composer.locator('#pr-tgt').selectOption('main');
    await composer.getByRole('button', { name: 'Open pull request' }).click();

    // PR #21 exists on the forge; its link save is in flight.
    await expect(followUp.getByText('PR #21 created')).toBeVisible({ timeout: 20_000 });
    await expect(followUp.getByText('Linking the pull request…')).toBeVisible();
    await expect.poll(() => linkSaves).toBe(1);
    expect(creates).toHaveLength(1);
    await page.screenshot({ path: info.outputPath('interrupted-linking.png'), animations: 'disabled' });

    await page.reload();
    release();
    await expect(panel).toBeVisible({ timeout: 20_000 });
    await expect(groups).toHaveCount(2, { timeout: 20_000 });
    await expand();
    const recover = row.getByRole('button', { name: 'Finish linking PR #21…' });
    await expect(recover).toBeVisible();
    await expect(row.getByRole('button', { name: 'Follow up…' })).toHaveCount(0);
    await expect(page.getByRole('dialog', { name: 'New pull request' })).toHaveCount(0);
    await page.screenshot({ path: info.outputPath('interrupted-after-reload.png'), animations: 'disabled' });
    expect((await history()).current ?? null).toBeNull();
    expect(linkSaves).toBe(1);
    await recover.click();
    await expect(followUp.getByText('PR #21 created')).toBeVisible();
    await followUp.getByRole('button', { name: 'Retry', exact: true }).click();
    await expect(followUp).toBeHidden();
    await expect(groups).toHaveCount(1);
    await panel.getByRole('button', { name: 'Include reviewed findings' }).click();
    await expand();
    await expect(row.getByRole('button', { name: 'In progress · PR #21', exact: true })).toBeVisible();
    await expect(recover).toHaveCount(0);
    await expect(row.getByRole('button', { name: 'Follow up…' })).toHaveCount(0);
    const log = await history();
    expect(log.current).toMatchObject({ state: 'in_progress', repo_id: 'local-fixture', number: 21 });
    expect(log.events).toHaveLength(1);
    expect(await (await ctx.get(saved + '/review-status')).json()).toMatchObject({ open: 1, in_progress: 1, not_relevant: 0 });
    expect(creates).toHaveLength(1);
    expect(linkSaves).toBe(2);
    expect(writes).toEqual([]);
    expect(external).toEqual([]);
    expect(errors).toEqual([]);
    writeFileSync(info.outputPath('interrupted.json'), JSON.stringify({
      creates: creates.length, linkSaves, dialogs, followUpOffered: false, identityShownOnFinding: true,
      savedCurrent: log.current ?? null, events: (log.events ?? []).length, writes, external,
    }, null, 2));
  } finally {
    release();
    await ctx.dispose();
  }
});
