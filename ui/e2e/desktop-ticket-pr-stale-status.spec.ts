// I8 follow-up (saved local link records and mocked providers only): a delayed,
// stale copy of a saved report must never hide a pull request that is already
// linked, another client's link appears on the next read, and unavailable or
// reopened PR / Jira ticket states present accurate live status without
// leaking stale closed state or altering saved local reviews.
// PR and Jira references are local/synthetic; no forge, Jira or remote is contacted.
import { expect, test, type Route } from '@playwright/test';
import { writeFileSync } from 'node:fs';
import { apiCtx, seedWorkspace } from './seed';
import { createProject, report, saveReport } from './securityReviewFixture';
import { openReviewProject } from './reviewProject';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block' });

test('a delayed or joined pre-link copy of the report never reverts a linked PR to open work; another client’s link shows on the next read', async ({ page }, info) => {
  test.setTimeout(120_000);
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  const { ctx, base } = await apiCtx();
  try {
    const name = `PR stale ${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;
    const project = await createProject(ctx, base, name, 3);
    const a = await saveReport(ctx, project, report(2));
    const stale = await (await ctx.get(a.saved)).json();
    const b = await saveReport(ctx, project, report(3));
    const fpOf = (rule: string) => (stale.findings as { fingerprint: string; rule: string }[]).find((f) => f.rule === rule)!.fingerprint;
    const link = (rule: string, number: number) => ctx.post(a.security + '/manage', { data: {
      action: 'review_finding', scan_id: a.scanId, fingerprint: fpOf(rule), previous: null,
      decision: { state: 'in_progress', repo_id: 'local-fixture', number } } });
    await expect(await link('sample-00001', 12)).toBeOK();

    // While armed, the next read of report A is held and answered with the copy taken before the link.
    let armed = false;
    let held = false;
    let served = false;
    let release = () => {};
    let detailReads = 0;
    const arm = () => { armed = true; held = false; served = false; };
    await page.route(new RegExp(`/security/scans/${a.scanId}$`), async (route: Route) => {
      if (route.request().method() === 'GET') detailReads++;
      if (route.request().method() !== 'GET' || !armed) return route.continue();
      armed = false;
      held = true;
      await new Promise<void>((resolve) => { release = resolve; });
      await route.fulfill({ json: stale });
      served = true;
    });
    const writes: string[] = [];
    page.on('request', (r) => { if (r.method() !== 'GET' && r.url().includes('/security')) writes.push(r.method() + ' ' + r.url()); });

    await taskTheme(page);
    await openReviewProject(page, ctx, base, project, name);
    await page.getByRole('button', { name: 'Security', exact: true }).click({ timeout: 15_000 });
    const panel = page.getByTestId('ide-security-page');
    const picker = panel.getByRole('combobox', { name: 'Report', exact: true });
    const groups = panel.getByTestId('security-finding-group');
    await expect(picker).toHaveValue(b.scanId, { timeout: 20_000 });
    await expect(groups).toHaveCount(3, { timeout: 20_000 });
    // Report A hides linked work by default; show reviewed findings there (the choice may persist).
    const showA = async () => {
      await expect(groups.first()).toBeVisible({ timeout: 20_000 });
      const include = panel.getByRole('button', { name: 'Include reviewed findings' });
      if (await groups.count() < 2 && await include.count()) await include.click();
      await expect(groups).toHaveCount(2);
    };
    const row = (rule: string) => groups.filter({ hasText: rule });
    const expand = async (rule: string) => {
      const show = row(rule).getByRole('button', { name: 'Show details' });
      if (await show.count()) await show.first().click({ timeout: 10_000 });
    };

    // 1) A late pre-link reply for A, arriving after the user moved to B, never attaches to B.
    arm();
    await picker.selectOption(a.scanId);
    await expect.poll(() => held).toBe(true);
    await picker.selectOption(b.scanId);
    await expect(groups).toHaveCount(3);
    release();
    await expect.poll(() => served).toBe(true);
    await expect(picker).toHaveValue(b.scanId);
    await expect(groups).toHaveCount(3);
    await expect(panel.getByRole('button', { name: /PR #12/ })).toHaveCount(0);
    // The next read of A is fresh and shows the link, with no Follow up for it.
    await picker.selectOption(a.scanId);
    await showA();
    await expand('sample-00001');
    await expect(row('sample-00001').getByRole('button', { name: 'In progress · PR #12' })).toBeVisible();
    await expect(row('sample-00001').getByRole('button', { name: 'Follow up…' })).toHaveCount(0);
    await taskEvidence(page, 'pr-stale-dropped', true);

    // 2) Re-selecting A while its pre-link read is still pending starts a fresh read: the page shows
    //    the link, never offers Follow up for it, and the late pre-link reply is dropped.
    await picker.selectOption(b.scanId);
    await expect(groups).toHaveCount(3);
    arm();
    await picker.selectOption(a.scanId);
    await expect.poll(() => held).toBe(true);
    await picker.selectOption(b.scanId);
    await expect(groups).toHaveCount(3);
    const readsBefore = detailReads;
    await picker.selectOption(a.scanId);
    await expect.poll(() => detailReads).toBe(readsBefore + 1);
    await showA();
    await expand('sample-00001');
    await expect(row('sample-00001').getByRole('button', { name: 'In progress · PR #12' })).toBeVisible();
    await expect(row('sample-00001').getByRole('button', { name: 'Follow up…' })).toHaveCount(0);
    release();
    await expect.poll(() => served).toBe(true);
    await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))));
    const joinedShowsLink = await row('sample-00001').getByRole('button', { name: 'In progress · PR #12' }).isVisible();
    const joinedOffersFollowUp = await row('sample-00001').getByRole('button', { name: 'Follow up…' }).isVisible();
    expect(joinedShowsLink).toBe(true);
    expect(joinedOffersFollowUp).toBe(false);
    await taskEvidence(page, 'pr-joined-read', true);
    const duplicate = await link('sample-00001', 13);
    expect(duplicate.status()).toBe(409);
    expect((await duplicate.json()).message).toContain('The review changed. Refresh this report before updating it.');
    await picker.selectOption(b.scanId);
    await expect(groups).toHaveCount(3);
    await picker.selectOption(a.scanId);
    await showA();
    await expand('sample-00001');
    await expect(row('sample-00001').getByRole('button', { name: 'In progress · PR #12' })).toBeVisible();

    // Another client links PR #14 on the second finding while this page is open.
    await expand('sample-00002');
    await expect(row('sample-00002').getByRole('button', { name: 'Follow up…' })).toBeVisible();
    await expect(await link('sample-00002', 14)).toBeOK();
    // The next read (re-selecting the report) shows the link instead of offering new work.
    await picker.selectOption(b.scanId);
    await expect(groups).toHaveCount(3);
    await picker.selectOption(a.scanId);
    await showA();
    await expand('sample-00002');
    await expect(row('sample-00002').getByRole('button', { name: 'In progress · PR #14' })).toBeVisible();
    await expect(row('sample-00002').getByRole('button', { name: 'Follow up…' })).toHaveCount(0);
    await taskEvidence(page, 'pr-other-client', true);

    const status = await (await ctx.get(a.saved + '/review-status')).json();
    expect(status).toMatchObject({ open: 0, in_progress: 2, not_relevant: 0 });
    writeFileSync(info.outputPath('pr-stale.json'), JSON.stringify({ lateReplyAttachedToOtherReport: false, joinedRead: { showsLink: joinedShowsLink, offersFollowUp: joinedOffersFollowUp }, duplicateLinkRefused: 409, status }, null, 2));
    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  } finally {
    await ctx.dispose();
  }
});

test('unavailable and reopened PR states keep live status accurate without mutating the saved report link', async ({ page }, info) => {
  test.setTimeout(90_000);
  const errors: string[] = [];
  const writes: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  const { ctx, base } = await apiCtx();
  try {
    const name = `PR states ${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;
    const project = await createProject(ctx, base, name, 1);
    const saved = await saveReport(ctx, project, report(1));
    const findings: { fingerprint: string; rule: string }[] = (await (await ctx.get(saved.saved)).json()).findings;
    const fp = findings[0].fingerprint;
    const decision = { state: 'in_progress', repo_id: 'local-fixture', number: 12 };
    await expect(await ctx.post(saved.security + '/manage', { data: {
      action: 'review_finding', scan_id: saved.scanId, fingerprint: fp, previous: null, decision,
    } })).toBeOK();

    await taskTheme(page);
    await page.addInitScript(() => localStorage.setItem('otto_git_auto_fetch', JSON.stringify({ enabled: false })));
    const workspace = await openReviewProject(page, ctx, base, project, name);
    const at = '2026-12-14T00:00:00Z';
    const repo = {
      id: 'local-fixture', workspace_id: workspace, path: project.root, name: 'Local fixture',
      provider: 'github', forge: 'github', remote_url: 'https://forge.example.invalid/team/fixture.git',
      git_account_id: null, created_at: at,
    };
    const clean = { branch: 'main', upstream: null, ahead: 0, behind: 0, changes: [] };
    let prMode: '404' | '403' | 'declined' | 'reopened' = '404';
    const basePr = {
      number: 12, title: 'Review update', author: 'reviewer',
      source_branch: 'review', target_branch: 'main',
      url: 'https://forge.example.invalid/team/fixture/pull/12',
      updated_at: at, draft: false, head_sha: 'abc1234', description_md: 'Synthetic PR body.',
      approved_by: [], reviewers: [], comments: [],
    };
    await page.route('**/api/v1/git/repos', (route) => route.fulfill({ json: [repo] }));
    await page.route('**/api/v1/repos/local-fixture/**', (route) => {
      const req = route.request();
      const path = new URL(req.url()).pathname.split('/local-fixture/')[1];
      if (req.method() === 'POST' && path === 'fetch') return route.fulfill({ json: clean });
      if (req.method() !== 'GET') {
        writes.push(`${req.method()} ${path}`);
        return route.abort();
      }
      if (path === 'status') return route.fulfill({ json: clean });
      if (path === 'refs') return route.fulfill({ json: { head: 'abc1234', branch: 'main', local: [{ name: 'main', sha: 'abc1234' }], remote: [], tags: [] } });
      if (path === 'prs') {
        const items = prMode === 'declined' || prMode === 'reopened'
          ? [{ ...basePr, state: prMode === 'declined' ? 'declined' : 'open', ci_status: 'success' }]
          : [];
        return route.fulfill({ json: { items, page: 1, per_page: 30, has_more: false } });
      }
      if (path === 'prs/12') {
        if (prMode === '404') return route.fulfill({ status: 404, json: { message: 'Pull request not found' } });
        if (prMode === '403') return route.fulfill({ status: 403, json: { message: 'forbidden: Repository permissions revoked' } });
        if (prMode === 'declined') return route.fulfill({ json: { ...basePr, state: 'declined', mergeable: false } });
        return route.fulfill({ json: { ...basePr, state: 'open', mergeable: true } });
      }
      if (path === 'prs/12/checks') {
        return route.fulfill({ json: { ci: { state: 'success', total: 1, passed: 1, failed: 0, url: null }, checks: [{ name: 'ci', state: 'success', url: null }] } });
      }
      if (path === 'prs/12/diff') return route.fulfill({ json: { files: [], total_added: 0, total_deleted: 0 } });
      return route.fulfill({ json: [] });
    });
    await page.route('**/api/v1/ide/**/security/**', (route) => {
      if (route.request().method() === 'GET') return route.fallback();
      writes.push(`${route.request().method()} review`);
      return route.abort();
    });

    await page.getByRole('button', { name: 'Security', exact: true }).click({ timeout: 15_000 });
    const panel = page.getByTestId('ide-security-page');
    const groups = panel.getByTestId('security-finding-group');
    const openLinkedPr = async () => {
      const include = panel.getByRole('button', { name: 'Include reviewed findings' });
      await expect(include.or(groups.first())).toBeVisible({ timeout: 20_000 });
      if (await groups.count() < 1 && await include.count()) await include.click();
      await expect(groups).toHaveCount(1, { timeout: 20_000 });
      const show = groups.first().getByRole('button', { name: 'Show details' });
      if (await show.count()) await show.first().click({ timeout: 10_000 });
      const linkBtn = groups.first().getByRole('button', { name: 'In progress · PR #12', exact: true });
      await expect(linkBtn).toBeVisible();
      await expect(groups.first().getByRole('button', { name: 'Follow up…' })).toHaveCount(0);
      await linkBtn.click();
    };

    // 1) Unavailable PR on initial open (404, then 403 on Retry): no fabricated pr-status badge.
    await openLinkedPr();
    const loadErr = page.getByTestId('load-error');
    await expect(loadErr).toBeVisible({ timeout: 20_000 });
    await expect(loadErr).toHaveAttribute('role', 'alert');
    await expect(loadErr).toContainText('Couldn’t load this pull request');
    await expect(loadErr).toContainText('It no longer exists, or this daemon doesn’t serve it.');
    await expect(page.getByTestId('pr-status')).toHaveCount(0);

    prMode = '403';
    await loadErr.getByRole('button', { name: 'Retry', exact: true }).click();
    await expect(loadErr).toContainText('You don’t have access to this: Repository permissions revoked');
    await expect(page.getByTestId('pr-status')).toHaveCount(0);
    await taskEvidence(page, 'pr-unavailable');

    // Return to report: saved local link remains untouched.
    await page.getByRole('button', { name: 'Back to report', exact: true }).click({ timeout: 10_000 });
    await expect(page).toHaveURL(/#\/ide\/security$/);

    // 2) Closed PR transitions to Reopened on Refresh, clearing stale closed status and restoring Review.
    prMode = 'declined';
    await openLinkedPr();
    const prStatus = page.getByTestId('pr-status');
    await expect(prStatus).toHaveText('Closed without merging', { timeout: 20_000 });
    await expect(page.getByTestId('pr-review')).toHaveCount(0);

    prMode = 'reopened';
    await page.getByRole('button', { name: 'More pull request actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Refresh', exact: true }).click();
    await expect(prStatus).toHaveText('Waiting for review', { timeout: 20_000 });
    await expect(prStatus).not.toContainText('Closed without merging');
    await expect(page.getByTestId('pr-review')).toBeVisible();
    await taskEvidence(page, 'pr-reopened');

    // 3) A removed PR must clear the last good status and review action, even on refresh.
    prMode = '404';
    await page.getByRole('button', { name: 'More pull request actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Refresh', exact: true }).click();
    await expect(loadErr).toBeVisible({ timeout: 20_000 });
    await expect(loadErr).toContainText('It no longer exists, or this daemon doesn’t serve it.');
    await expect(loadErr.getByRole('button', { name: 'Retry', exact: true })).toBeVisible();
    await expect(page.getByTestId('load-stale')).toHaveCount(0);
    await expect(prStatus).toHaveCount(0);
    await expect(page.getByTestId('pr-review')).toHaveCount(0);
    await taskEvidence(page, 'pr-removed-on-refresh');

    const reviewStatus = await (await ctx.get(saved.saved + '/review-status')).json();
    expect(reviewStatus).toMatchObject({ open: 0, in_progress: 1, not_relevant: 0 });
    writeFileSync(info.outputPath('pr-unavailable-reopened.json'), JSON.stringify({ reviewStatus, writes, errors }, null, 2));
    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  } finally {
    await ctx.dispose();
  }
});

test('Jira ticket clears stale closed status when unavailable and shows reopened status on recovery', async ({ page }, info) => {
  test.setTimeout(90_000);
  const errors: string[] = [];
  const writes: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));
  const { ctx, base } = await apiCtx();
  try {
    const workspace = await seedWorkspace(ctx, base, `Jira states ${info.project.name} ${Date.now().toString(36)}`);
    const created = await ctx.post(`${base}/api/v1/workspaces/${workspace}/product/drafts`, {
      data: { title: 'Disputed billing BILL-433' },
    });
    await expect(created).toBeOK();
    const draft = await created.json();
    const id: string = draft.story.id;
    const jiraStory = { ...draft.story, source_kind: 'jira', account_id: 'fx', source_key: 'BILL-433' };
    await page.route(`**/product/stories/${id}`, (route) => route.fulfill({ json: { ...draft, story: jiraStory } }));
    await page.route(`**/product/stories/${id}/refresh`, (route) => route.fulfill({ json: { ok: true } }));
    await page.route(`**/api/v1/workspaces/${workspace}/product/stories`, (route) => {
      if (route.request().method() !== 'GET') {
        writes.push(`${route.request().method()} stories`);
        return route.abort();
      }
      return route.fulfill({ json: [jiraStory] });
    });

    let ticketMode: 'closed' | '404' | '403' | 'reopened' = 'closed';
    let devMode: 'declined' | 'unavailable' | 'open' = 'declined';
    await page.route('**/api/v1/issue/**', (route) => {
      const req = route.request();
      const path = new URL(req.url()).pathname;
      if (req.method() !== 'GET') {
        writes.push(`${req.method()} ${path}`);
        return route.abort();
      }
      if (path.endsWith('/full')) {
        if (ticketMode === '404') return route.fulfill({ status: 404, json: { message: 'Issue does not exist' } });
        if (ticketMode === '403') return route.fulfill({ status: 403, json: { message: 'forbidden: No browse permission' } });
        return route.fulfill({ json: {
          key: 'BILL-433', id: '433', status: ticketMode === 'closed' ? 'Closed' : 'Reopened',
          issue_type: 'Story', summary: 'Disputed billing BILL-433', url: '', description_md: 'Synthetic.',
          priority: 'High', labels: [], fields: [], comments: [], history: [], attachments: [], links: [],
        } });
      }
      if (path.endsWith('/devstatus')) {
        if (devMode === 'unavailable') return route.fulfill({ status: 503, json: { message: 'Provider detail should stay hidden' } });
        return route.fulfill({ json: {
          branches: [], commits: [], pull_requests: [{
            id: '12', name: 'Review update', repo: 'local-fixture',
            status: devMode === 'declined' ? 'Declined' : 'Open',
            url: 'https://forge.example.invalid/team/fixture/pull/12', last_update: '2026-12-14T00:00:00Z',
          }],
        } });
      }
      return route.fulfill({ json: [] });
    });

    await taskTheme(page);
    await page.addInitScript((ws) => {
      localStorage.setItem('otto_workspace', ws);
      localStorage.setItem('otto_bar_pref', 'hidden');
      localStorage.setItem('otto_firstrun_dismissed', '1');
    }, workspace);

    await page.goto(`/#/product/${id}`);
    const panel = page.locator('.jira-section');
    const badge = panel.locator('.status-badge');
    const source = panel.getByTestId('jira-source');

    // 1) Initial live load: Closed ticket + Declined linked PR.
    await expect(badge).toHaveText('Closed', { timeout: 20_000 });
    await expect(source).toContainText('Jira checked · ');
    const development = panel.getByRole('button', { name: /^Development/ });
    if (await development.getAttribute('aria-expanded') === 'false') await development.click();
    await expect(panel.locator('.dev-pr-status')).toHaveText('Declined');

    // 2) Ticket becomes unavailable (404, then 403): stale Closed badge is cleared (never leaked)
    //    and the last successful check timestamp stays labeled as possibly out of date.
    ticketMode = '404';
    devMode = 'unavailable';
    await page.getByRole('button', { name: 'Refresh story', exact: true }).click();
    const jiraErr = panel.getByTestId('load-error');
    await expect(jiraErr).toBeVisible({ timeout: 20_000 });
    await expect(jiraErr).toHaveAttribute('role', 'alert');
    await expect(jiraErr).toContainText('Couldn’t load Jira details.');
    await expect(jiraErr).toContainText('This issue or account is no longer available. Check its address and access.');
    await expect(badge).toHaveCount(0);
    await expect(source).toContainText('Saved story may be out of date. Last Jira check · ');
    await taskEvidence(page, 'jira-unavailable');

    ticketMode = '403';
    await jiraErr.getByRole('button', { name: 'Retry', exact: true }).click();
    await expect(jiraErr).toContainText('Access denied. Check permissions for this issue and account.');
    await expect(badge).toHaveCount(0);

    // 3) Ticket is reopened on Jira: Retry clears the error alert and renders Reopened (not Closed).
    ticketMode = 'reopened';
    devMode = 'open';
    await jiraErr.getByRole('button', { name: 'Retry', exact: true }).click();
    await expect(badge).toHaveText('Reopened', { timeout: 20_000 });
    await expect(badge).not.toContainText('Closed');
    await expect(source).toContainText('Jira checked · ');
    await expect(source).not.toContainText('Saved story may be out of date');

    // Fresh reload confirms both the Reopened ticket status and the Open linked PR status.
    await page.reload();
    await expect(badge).toHaveText('Reopened', { timeout: 20_000 });
    const devAfterReload = panel.getByRole('button', { name: /^Development/ });
    if (await devAfterReload.getAttribute('aria-expanded') === 'false') await devAfterReload.click();
    await expect(panel.locator('.dev-pr-status')).toHaveText('Open');
    await taskEvidence(page, 'jira-reopened');

    writeFileSync(info.outputPath('jira-unavailable-reopened.json'), JSON.stringify({ writes, errors }, null, 2));
    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  } finally {
    await ctx.dispose();
  }
});
