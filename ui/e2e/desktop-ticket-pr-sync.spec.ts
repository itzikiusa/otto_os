// I8 (saved references only): a linked pull request on a saved finding is
// one durable record. Repeated and late updates never add a second link or
// silently replace it, and the link survives reload as "in progress" (never
// resolved) because the PR's real state is unknown here. The PR is a local
// reference ("local-fixture"); no forge, Jira or remote is contacted.
import { expect, test, type Page, type TestInfo } from '@playwright/test';
import { writeFileSync } from 'node:fs';
import { apiCtx, seedWorkspace } from './seed';
import { createProject, report, saveReport } from './securityReviewFixture';
import { openReviewProject } from './reviewProject';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block' });

test('a late launch toolbar cannot move Security during a click', async ({ page }, info) => {
  const { ctx, base } = await apiCtx();
  let release!: () => void;
  const ready = new Promise<void>(resolve => { release = resolve; });
  try {
    const name = 'Late launch ' + info.project.name + ' ' + info.repeatEachIndex;
    const project = await createProject(ctx, base, name, 1);
    await taskTheme(page);
    let held = false;
    await page.route(/\/IdeRunToolbar(?:-[\w-]+\.js|\.svelte)(?:\?.*)?$/, async route => {
      held = true;
      await ready;
      await route.continue();
    });
    await openReviewProject(page, ctx, base, project, name);
    await expect.poll(() => held).toBe(true);
    const button = page.getByRole('button', { name: 'Security', exact: true });
    const launch = page.getByRole('group', { name: 'Launch controls' });
    await expect(launch).toHaveCount(0);
    await button.hover();
    await page.mouse.down();
    release();
    await expect(launch).toBeVisible();
    await expect(button).toBeVisible();
    await page.screenshot({ path: info.outputPath('launch-ready.png'), animations: 'disabled' });
    await page.mouse.up();
    await expect(page).toHaveURL(/#\/ide\/security$/);
    await expect(page.getByTestId('ide-security-page')).toBeVisible();
  } finally {
    release();
    await ctx.dispose();
  }
});

test('repeated and late link updates keep one PR record; the link stays pending after reload', async ({ page }, info) => {
  test.setTimeout(120_000);
  const { ctx, base } = await apiCtx();
  try {
    const name = 'PR sync ' + info.project.name + ' ' + info.repeatEachIndex;
    const project = await createProject(ctx, base, name, 2);
    const { saved, security, scanId } = await saveReport(ctx, project, report(2));
    const findings: { fingerprint: string; rule: string }[] = (await (await ctx.get(saved)).json()).findings;
    const fp = findings.find((f) => f.rule === 'sample-00001')!.fingerprint;
    const pr = (number: number) => ({ state: 'in_progress', repo_id: 'local-fixture', number });
    const manage = (data: Record<string, unknown>) =>
      ctx.post(security + '/manage', { data: { action: 'review_finding', scan_id: scanId, fingerprint: fp, ...data } });
    const history = async () => (await ctx.get(saved + '/review-history?fingerprint=' + encodeURIComponent(fp))).json();
    const conflict = async (r: Awaited<ReturnType<typeof manage>>, text: string) => {
      expect(r.status()).toBe(409);
      expect((await r.json()).message).toContain(text);
    };

    // Two clients link the same PR (a retried request after a lost reply): one record.
    await expect(await manage({ previous: null, decision: pr(12) })).toBeOK();
    await expect(await manage({ previous: null, decision: pr(12) })).toBeOK();
    // A late client that saw the finding open cannot link another PR over it.
    await conflict(await manage({ previous: null, decision: pr(13) }), 'The review changed. Refresh this report before updating it.');
    // Even a client that saw the link cannot swap or dismiss it without restoring first.
    await conflict(await manage({ previous: pr(12), decision: pr(13) }), 'A pull request is already linked. Restore this finding before changing its review.');
    await conflict(await manage({ previous: pr(12), decision: { state: 'not_relevant', reason: 'Merged' } }), 'A pull request is already linked.');
    const log = await history();
    expect(log.current).toEqual(pr(12));
    expect(log.events.map((e: { decision: unknown }) => e.decision)).toEqual([pr(12)]);
    expect(await (await ctx.get(saved + '/review-status')).json()).toMatchObject({ open: 1, in_progress: 1, not_relevant: 0 });

    // UI: the link is shown as in progress, never as resolved, before and after reload.
    await taskTheme(page);
    await openReviewProject(page, ctx, base, project, name);
    await page.getByRole('button', { name: 'Security', exact: true }).click({ timeout: 15_000 });
    const panel = page.getByTestId('ide-security-page');
    const groups = panel.getByTestId('security-finding-group');
    const check = async () => {
      // Linked work is hidden by default, like dismissed work; Include reviewed shows it
      // (the choice may persist across a reload).
      await expect(groups.first()).toBeVisible({ timeout: 20_000 });
      if (await groups.count() === 1) await panel.getByRole('button', { name: 'Include reviewed findings' }).click({ timeout: 10_000 });
      await expect(groups).toHaveCount(2, { timeout: 10_000 });
      const group = panel.getByTestId('security-finding-group').filter({ hasText: 'sample-00001' });
      const show = group.getByRole('button', { name: 'Show details' });
      if (await show.count()) await show.first().click({ timeout: 10_000 });
      await expect(group.getByRole('button', { name: 'In progress · PR #12' })).toBeVisible();
      await expect(group.getByRole('button', { name: /PR #13/ })).toHaveCount(0);
    };
    // Default view: the linked row is not offered as new work.
    await expect(groups).toHaveCount(1, { timeout: 20_000 });
    await check();
    await taskEvidence(page, 'pr-pending', true);
    await page.reload();
    await expect(panel).toBeVisible({ timeout: 20_000 });
    await check();
    expect((await history()).events).toHaveLength(1);
    writeFileSync(info.outputPath('pr-sync.json'), JSON.stringify({ events: 1, current: pr(12) }, null, 2));
  } finally {
    await ctx.dispose();
  }
});

// I8 recovery (saved references only): the UI path that creates the reference.
// A PR opened from "Follow up…" whose local link save loses its reply once.
// Every Git and forge call is answered inside the browser, so no provider or
// remote is contacted; only the saved-review write reaches the isolated daemon.
test('a failed PR link save recovers once from a double-clicked Retry, keeps the edited draft and the one PR, and survives reload', async ({ page }, info) => {
  test.setTimeout(120_000);
  const { ctx, base } = await apiCtx();
  try {
    const name = 'Link retry ' + info.project.name + ' ' + info.repeatEachIndex;
    const project = await createProject(ctx, base, name, 2);
    const { saved, scanId } = await saveReport(ctx, project, report(2));
    const { findings } = await (await ctx.get(saved)).json();
    const fingerprint: string = findings.find((f: { rule: string }) => f.rule === 'sample-00001').fingerprint;
    const linkedPr = { state: 'in_progress', repo_id: 'local-fixture', number: 21 };
    const writes: string[] = [];
    const errors: string[] = [];
    const external: string[] = [];
    const creates: Record<string, unknown>[] = [];
    let linkSaves = 0;
    page.on('pageerror', e => errors.push(e.message));
    page.on('request', r => {
      const { protocol, hostname } = new URL(r.url());
      if (/^(https?|wss?):$/.test(protocol) && !['127.0.0.1', 'localhost', '[::1]'].includes(hostname)) external.push(r.method() + ' ' + hostname);
    });
    await taskTheme(page);
    await page.addInitScript(() => localStorage.setItem('otto_git_auto_fetch', JSON.stringify({ enabled: false })));
    const workspace = await openReviewProject(page, ctx, base, project, name);
    const at = '2026-12-14T00:00:00Z';
    const repo = { id: 'local-fixture', workspace_id: workspace, path: project.root, name: 'Local fixture',
      provider: 'github', forge: 'github', remote_url: 'https://forge.example.invalid/team/fixture.git',
      git_account_id: null, created_at: at };
    const clean = { branch: 'main', upstream: null, ahead: 0, behind: 0, changes: [] };
    await page.route('**/api/v1/git/repos', route => {
      if (route.request().method() === 'GET') return route.fulfill({ json: [repo] });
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
      // Answered here: the push and the new PR never leave the browser.
      if (path === 'push/preflight') return route.fulfill({ json: { ok: true } });
      if (path === 'push' || path === 'fetch') return route.fulfill({ json: clean });
      if (path === 'prs') {
        const body = req.postDataJSON() as Record<string, unknown>;
        creates.push(body);
        return route.fulfill({ json: { number: 21, title: body.title, state: 'open', author: 'reviewer',
          source_branch: 'fix/sample', target_branch: 'main', url: 'https://forge.example.invalid/team/fixture/pull/21',
          updated_at: at, draft: false, head_sha: 'def5678', description_md: '', approved_by: [], reviewers: [],
          mergeable: true, comments: [] } });
      }
      writes.push(req.method() + ' ' + path);
      return route.abort();
    });
    // The local saved-review write. The first link save loses its reply.
    await page.route('**/api/v1/ide/**/security/**', route => {
      const req = route.request();
      if (req.method() === 'GET') return route.fallback();
      if ((req.postDataJSON() as { action?: string } | null)?.action === 'review_finding') {
        linkSaves++;
        if (linkSaves === 1) return route.fulfill({ status: 503, json: { message: 'Synthetic: the link was not saved' } });
        return route.fallback();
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

    // The person's own edits, kept exactly (including the trailing spaces).
    const followUp = page.getByRole('dialog', { name: 'Follow up on finding' });
    const title = followUp.getByLabel('Title', { exact: true });
    const description = followUp.getByLabel('Description', { exact: true });
    await expect(title).not.toHaveValue('');
    await title.fill((await title.inputValue()) + ' (team)');
    await description.fill((await description.inputValue()) + '\n\nOwner note: check the retry path.  ');
    const draft = { title: await title.inputValue(), description: await description.inputValue() };

    await followUp.getByRole('button', { name: 'Prepare pull request' }).click();
    await followUp.getByRole('button', { name: /^Review PR · Local fixture/ }).click();
    const composer = page.getByRole('dialog', { name: 'New pull request' });
    await expect(composer.locator('#pr-title')).toHaveValue(draft.title);
    await expect(composer.locator('#pr-desc')).toHaveValue(draft.description);
    await composer.locator('#pr-src').selectOption('fix/sample');
    await composer.locator('#pr-tgt').selectOption('main');
    await composer.getByRole('button', { name: 'Open pull request' }).click();

    // PR #21 exists; its local link did not save.
    const receipt = page.getByRole('dialog', { name: 'Follow up on finding' });
    await expect(receipt.getByText('PR #21 created')).toBeVisible({ timeout: 20_000 });
    const retry = receipt.getByRole('button', { name: 'Retry', exact: true });
    await expect(retry).toBeVisible();
    expect(linkSaves).toBe(1);
    expect(creates).toEqual([{ title: draft.title, description: draft.description, source_branch: 'fix/sample', target_branch: 'main' }]);
    await taskEvidence(page, 'pr-link-failed');

    // A duplicate activation of the recovery control.
    await retry.dblclick();
    await expect(receipt).toBeHidden({ timeout: 20_000 });
    const history = async () => (await ctx.get(saved + '/review-history?fingerprint=' + encodeURIComponent(fingerprint))).json();
    await expect.poll(async () => (await history()).current).toEqual(linkedPr);
    expect((await history()).events.map((e: { decision: unknown }) => e.decision)).toEqual([linkedPr]);
    expect(creates).toHaveLength(1);

    // Durable: after reload the finding shows the one link and offers no new work.
    await page.reload();
    await expect(panel).toBeVisible({ timeout: 20_000 });
    // Linked work is hidden by default: one open group, then Include reviewed shows both.
    await expect(groups).toHaveCount(1, { timeout: 20_000 });
    await panel.getByRole('button', { name: 'Include reviewed findings' }).click();
    await expect(groups).toHaveCount(2, { timeout: 10_000 });
    await expand();
    await expect(row.getByRole('button', { name: 'In progress · PR #21', exact: true })).toBeVisible();
    await expect(row.getByRole('button', { name: 'Follow up…' })).toHaveCount(0);
    await taskEvidence(page, 'pr-link-recovered');
    expect(await (await ctx.get(saved + '/review-status')).json()).toMatchObject({ open: 1, in_progress: 1, not_relevant: 0 });
    expect(creates).toHaveLength(1);
    expect(writes).toEqual([]);
    expect(external).toEqual([]);
    expect(errors).toEqual([]);
    writeFileSync(info.outputPath('pr-link-retry.json'), JSON.stringify({ scanId, linkSaves, creates: creates.length, writes, external }, null, 2));
    // One save per recovery: Retry is disabled ("Retrying…") while its save is in
    // flight and link() drops a repeat, so the double-click sends ONE more write.
    expect(linkSaves, 'link saves after one failure and a double-clicked Retry').toBe(2);
  } finally {
    await ctx.dispose();
  }
});

// The tracker and the saved review have separate read models. A merged PR
// is not confirmation that a new report verified the original occurrence.
for (const via of ['Browser Back', 'Back to report', 'Git tab switch', 'another reviewer linking while away',
  'sibling PR', 'Forward after Browser Back', 'Forward after Back to report']) {
  test('a merged PR with unknown verification leaves the linked saved review in progress via ' + via, async ({ page }, info) => {
    test.setTimeout(90_000);
    const { ctx, base } = await apiCtx();
    try {
      const name = 'Merge status ' + via + ' ' + info.project.name + ' ' + info.repeatEachIndex;
      const project = await createProject(ctx, base, name, 2);
      const { saved, security, scanId } = await saveReport(ctx, project, report(2));
      const { findings } = await (await ctx.get(saved)).json();
      const fingerprint = findings.find((f: { rule: string }) => f.rule === 'sample-00001').fingerprint;
      const decision = { state: 'in_progress', repo_id: 'local-fixture', number: 12 };
      await expect(await ctx.post(security + '/manage', { data: {
        action: 'review_finding', scan_id: scanId, fingerprint, previous: null, decision,
      } })).toBeOK();
      const status = async () => (await ctx.get(saved + '/review-status')).json();
      const before = await status();
      expect(before).toMatchObject({ open: 1, in_progress: 1, not_relevant: 0 });
      const writes: string[] = [];
      const errors: string[] = [];
      page.on('pageerror', e => errors.push(e.message));
      await taskTheme(page);
      await page.addInitScript(() => localStorage.setItem('otto_git_auto_fetch', JSON.stringify({ enabled: false })));
      const workspace = await openReviewProject(page, ctx, base, project, name);
      const updated = '2026-12-14T00:00:00Z';
      const repo = { id: decision.repo_id, workspace_id: workspace, path: project.root, name: 'Local fixture',
        provider: 'github', forge: 'github', remote_url: 'https://forge.example.invalid/team/fixture.git',
        git_account_id: null, created_at: updated };
      const merged = { number: 12, title: 'Review update', state: 'merged', author: 'reviewer',
        source_branch: 'review', target_branch: 'main', url: 'https://forge.example.invalid/team/fixture/pull/12',
        updated_at: updated, draft: false, head_sha: 'abc1234', description_md: '',
        approved_by: [], reviewers: [], mergeable: false, comments: [] };
      const sibling = { ...merged, number: 13, title: 'New worksheet', state: 'open', draft: true,
        source_branch: 'worksheet', mergeable: true, url: 'https://forge.example.invalid/team/fixture/pull/13' };
      let reads = 0;
      let arrivalFetches = 0;
      const clean = { branch: 'main', upstream: null, ahead: 0, behind: 0, changes: [] };
      await page.route('**/api/v1/git/repos', route => route.fulfill({ json: [repo] }));
      await page.route('**/api/v1/repos/local-fixture/**', route => {
        const req = route.request();
        const path = new URL(req.url()).pathname.split('/local-fixture/')[1];
        // Git fetches the active repository once on arrival even with
        // periodic polling paused. This never reaches a real repository.
        if (req.method() === 'POST' && path === 'fetch') {
          arrivalFetches++;
          return route.fulfill({ json: clean });
        }
        if (req.method() !== 'GET') {
          writes.push(req.method() + ' ' + path);
          return route.abort();
        }
        if (path === 'status') return route.fulfill({ json: clean });
        if (path === 'refs') return route.fulfill({ json: {
          head: merged.head_sha, branch: 'main', local: [{ name: 'main', sha: merged.head_sha }], remote: [], tags: [],
        } });
        if (path === 'prs/12') {
          reads++;
          return route.fulfill({ json: merged });
        }
        if (path === 'prs/13') return route.fulfill({ json: sibling });
        const items = via === 'sibling PR' ? [sibling] : [];
        if (path === 'prs') return route.fulfill({ json: { items, page: 1, per_page: 30, has_more: false } });
        if (path === 'prs/12/checks' || path === 'prs/13/checks') return route.fulfill({ json: {
          ci: { state: 'unknown', total: 0, passed: 0, failed: 0, url: null }, checks: [],
        } });
        if (path === 'prs/12/diff' || path === 'prs/13/diff') return route.fulfill({ json: { files: [], total_added: 0, total_deleted: 0 } });
        return route.fulfill({ json: [] });
      });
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
      };
      await expect(groups).toHaveCount(1, { timeout: 20_000 });
      await panel.getByRole('button', { name: 'Include reviewed findings' }).click();
      await checkPending();
      await link.click();
      await expect(page.getByTestId('pr-status')).toHaveText('Merged', { timeout: 20_000 });
      expect(reads).toBeGreaterThan(0);
      const tabs = page.getByRole('tablist', { name: 'Pull request views' });
      await expect(tabs.getByRole('tab')).toHaveCount(3);
      for (const [i, title] of ['Conversation', 'Commits', 'Files'].entries()) {
        await expect(tabs.getByRole('tab').nth(i)).toHaveAccessibleName(title);
      }
      const back = page.getByRole('button', { name: 'Back to report', exact: true });
      const checkConsumed = async (number: number, status: string) => {
        await expect(page.locator('.prd[data-pr="' + number + '"]').getByTestId('pr-status')).toHaveText(status);
        await expect(page).toHaveURL(/#\/git$/);
        await page.evaluate(() => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r))));
        expect(await back.count()).toBe(0);
      };
      if (via !== 'Browser Back') await expect(back).toBeVisible({ timeout: 8_000 });
      await taskEvidence(page, 'linked-pr-merged');
      const changed = via === 'another reviewer linking while away';
      if (changed) {
        const other = findings.find((f: { rule: string }) => f.rule === 'sample-00002');
        await expect(await ctx.post(security + '/manage', { data: {
          action: 'review_finding', scan_id: scanId, fingerprint: other.fingerprint, previous: null,
          decision: { ...decision, number: 14 },
        } })).toBeOK();
      }
      if (via === 'sibling PR') {
        // The PR route has already been consumed. Only the foreground
        // selection changes. Returning to #12 must not revive its old link.
        await expect(page).toHaveURL(/#\/git$/);
        await page.locator('.pr-row[data-pr="13"] .tr-main').click();
        for (const [number, status] of [[13, 'Draft'], [12, 'Merged']] as const) {
          const tab = page.locator('[data-pr-tab="' + number + '"]');
          if (number === 12) await tab.click();
          await expect(tab).toHaveAttribute('aria-current', 'page');
          await checkConsumed(number, status);
          await taskEvidence(page, 'sibling-pr-' + number);
        }
        await page.goBack();
        await expect(page).toHaveURL(/#\/ide\/security$/);
        await checkPending();
        await expect(panel.getByRole('combobox', { name: 'Report', exact: true })).toHaveValue(scanId);
      } else if (via === 'Git tab switch') {
        const views = page.locator('.rv-tabs');
        await views.getByRole('tab', { name: 'History' }).click();
        await expect(back).toHaveCount(0);
        await views.getByRole('tab', { name: 'Pull requests' }).click();
        await expect(page.getByTestId('pr-status')).toHaveText('Merged');
        await expect(back).toHaveCount(0);
        await taskEvidence(page, 'consumed-backlink');
      } else {
        if (!via.endsWith('Browser Back')) await back.click({ timeout: 8_000 });
        else await page.goBack();
        await expect(page).toHaveURL(/#\/ide\/security$/);
        await checkPending();
        await expect(panel.getByRole('combobox', { name: 'Report', exact: true })).toHaveValue(scanId);
        await expect(back).toHaveCount(0);
        if (changed) {
          const other = groups.filter({ hasText: 'sample-00002' });
          const expand = other.getByRole('button', { name: 'Show details' });
          if (await expand.count()) await expand.first().click();
          const secondLink = other.getByRole('button', { name: 'In progress · PR #14' });
          await secondLink.scrollIntoViewIfNeeded();
          await expect(secondLink).toBeInViewport();
          await expect(other.getByRole('button', { name: 'Follow up…' })).toHaveCount(0);
        }
        await taskEvidence(page, changed ? 'second-link-on-return' : 'merged-still-pending');
        if (via.startsWith('Forward after')) {
          await page.goForward();
          await checkConsumed(12, 'Merged');
          await taskEvidence(page, 'forward-without-report-link');
          await page.goBack();
          await expect(page).toHaveURL(/#\/ide\/security$/);
          await checkPending();
        }
        // The PR is a detour. Returning to the report must not leave the
        // same PR behind it in the browser's history.
        await page.goBack();
        await expect(page).toHaveURL(/#\/ide$/, { timeout: 3_000 });
        await expect(page.getByTestId('ide-target-switcher')).toContainText(name);
      }
      expect(await status()).toEqual(changed ? { ...before, open: 0, in_progress: 2 } : before);
      const history = await (await ctx.get(saved + '/review-history?fingerprint=' + encodeURIComponent(fingerprint))).json();
      expect(history.current).toEqual(decision);
      expect(history.events.map((event: { decision: unknown }) => event.decision)).toEqual([decision]);
      expect(arrivalFetches).toBeLessThanOrEqual(1);
      expect(writes).toEqual([]);
      expect(errors).toEqual([]);
      writeFileSync(info.outputPath('merged-pending.json'), JSON.stringify({ via, reads, arrivalFetches, events: 1, writes, errors }));
    } finally {
      await ctx.dispose();
    }
  });
}

// The Jira panel has its own source of truth. Hold an older issue reply
// through a story switch, then read the current issue again from scratch.
test('late and repeated Jira reads keep the selected ticket and one merged PR without writes', async ({ page }, info) => {
  await ticketReads(page, info, 'prior');
});

for (const direction of ['Back', 'Forward'] as const) {
  for (const delayed of ['current', 'development'] as const) {
    const kind = delayed === 'current' ? 'issue' : 'linked PR';
    test('Jira history return via ' + direction + ' ignores stale ' + kind + ' status', async ({ page }, info) => {
      await ticketReads(page, info, delayed, direction);
    });
  }
}

async function ticketReads(page: Page, info: TestInfo, delayed: 'prior' | 'current' | 'development', direction?: 'Back' | 'Forward') {
  test.setTimeout(90_000);
  const { ctx, base } = await apiCtx();
  let release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  try {
    const workspace = await seedWorkspace(ctx, base, ['Ticket reads', delayed, direction, info.project.name, info.repeatEachIndex].join(' '));
    const story = async (key: string) => {
      const result = await ctx.post(base + '/api/v1/workspaces/' + workspace + '/product/drafts', {
        data: { title: 'Disputed billing ' + key },
      });
      await expect(result).toBeOK();
      const draft = await result.json();
      const id = draft.story.id;
      await page.route('**/product/stories/' + id, route => route.fulfill({ json: {
        ...draft, story: { ...draft.story, source_kind: 'jira', account_id: 'fx', source_key: key },
      } }));
      return '/#/product/' + id;
    };
    const first = await story('BILL-432');
    const current = await story('BILL-433');
    // Product is a global library. The other engine creates two distinct
    // drafts with the same titles. Keep every row from this workspace so
    // an accidental duplicate here would still be visible and fail.
    const list = '/api/v1/workspaces/' + workspace + '/product/stories';
    const ownStories = async () => {
      const response = await ctx.get(base + list);
      await expect(response).toBeOK();
      const stories: { id: string; workspace_id: string }[] = await response.json();
      return stories.filter(row => row.workspace_id === workspace);
    };
    const checkStored = async () => {
      const urls = (await ownStories()).map(row => '/#/product/' + row.id);
      expect(urls.sort()).toEqual([first, current].sort());
    };
    await checkStored();
    const reads = { prior: 0, current: 0, development: 0 };
    const writes: string[] = [];
    const errors: string[] = [];
    page.on('pageerror', e => errors.push(e.message));
    await page.route('**' + list, async route => {
      if (route.request().method() !== 'GET') {
        writes.push(route.request().method() + ' stories');
        return route.abort();
      }
      return route.fulfill({ json: await ownStories() });
    });
    await page.route('**/api/v1/issue/**', async route => {
      const request = route.request();
      const path = new URL(request.url()).pathname;
      if (request.method() !== 'GET') {
        writes.push(request.method() + ' ' + path);
        return route.abort();
      }
      const key = path.includes('/BILL-432/') ? 'BILL-432' : 'BILL-433';
      const prior = key === 'BILL-432';
      if (path.endsWith('/full')) {
        const kind = prior ? 'prior' : 'current';
        const held = ++reads[kind] === 1 && delayed === kind;
        if (held) await pending;
        return route.fulfill({ json: { key, id: key.slice(5), status: prior || held ? 'Closed' : 'In review',
          issue_type: 'Story', summary: 'Disputed billing ' + key, url: '', description_md: 'Synthetic.',
          priority: 'High', labels: [], fields: [], comments: [], history: [], attachments: [], links: [] } });
      }
      if (path.endsWith('/devstatus')) {
        const held = !prior && ++reads.development === 1 && delayed === 'development';
        if (held) await pending;
        return route.fulfill({ json: { branches: [], commits: [], pull_requests: prior ? [] : [
          { id: '12', name: 'Review update', repo: 'local-fixture', status: held ? 'Open' : 'Merged',
            url: 'https://forge.example.invalid/team/fixture/pull/12', last_update: '2026-12-14T00:00:00Z' },
        ] } });
      }
      return route.fulfill({ json: [] });
    });
    await taskTheme(page);
    await page.addInitScript(ws => {
      localStorage.setItem('otto_workspace', ws);
      localStorage.setItem('otto_bar_pref', 'hidden');
      localStorage.setItem('otto_firstrun_dismissed', '1');
    }, workspace);
    const panel = page.locator('.jira-section');
    const openDevelopment = async () => {
      await expect(page).toHaveURL(url => url.hash === current.slice(1));
      const rows = page.locator('.story-list .story-row');
      await expect(rows).toHaveCount(2);
      await expect(rows.filter({ hasText: 'BILL-432' })).toHaveCount(1);
      const selected = rows.filter({ hasText: 'BILL-433' });
      await expect(selected).toHaveCount(1);
      await expect(selected).toHaveAttribute('aria-current', 'true');
      await expect(panel.locator('.status-badge')).toHaveText('In review', { timeout: 20_000 });
      await expect(panel.getByTestId('ov-transition-btn')).toHaveAttribute('title', /BILL-433/);
      const development = panel.getByRole('button', { name: /^Development/ });
      if (await development.getAttribute('aria-expanded') === 'false') await development.click();
    };
    const checkCurrent = async () => {
      await openDevelopment();
      const pr = panel.locator('.dev-row').filter({ hasText: 'Review update' });
      await expect(pr).toHaveCount(1);
      await expect(pr.locator('.dev-pr-status')).toHaveText('Merged');
      await expect(pr).toHaveAttribute('href', 'https://forge.example.invalid/team/fixture/pull/12');
    };
    if (delayed === 'prior') {
      await page.goto(first);
      await expect.poll(() => reads.prior, { timeout: 20_000 }).toBe(1);
      await page.goto(current);
    } else {
      // Sibling story selection replaces the history entry. Use Home to
      // unmount the panel without replacing the document or the in-flight GET.
      const home = page.getByRole('region', { name: 'Home dashboard' });
      if (direction === 'Forward') {
        await page.goto('/#/home');
        await expect(home).toBeVisible();
      }
      await page.goto(current);
      if (delayed === 'development') await openDevelopment();
      await expect.poll(() => reads[delayed], { timeout: 20_000 }).toBe(1);
      if (direction === 'Forward') await page.goBack();
      else await page.goto('/#/home');
      await expect(home).toBeVisible();
      await expect(panel).toHaveCount(0);
      if (direction === 'Forward') await page.goForward();
      else await page.goBack();
      await expect(page).toHaveURL(url => url.hash === current.slice(1));
      await expect(page.locator('.story-row[aria-current=true]')).toContainText('BILL-433');
      if (delayed === 'development') await openDevelopment();
      // A second caller joining the first pending request would return
      // Closed or Open from the old visit, with a brand-new check time.
      await expect.poll(() => reads[delayed], { timeout: 8_000 }).toBeGreaterThan(1);
    }
    await checkCurrent();
    const heldKey = delayed === 'prior' ? 'BILL-432' : 'BILL-433';
    const heldPath = '/issue/fx/' + heldKey + (delayed === 'development' ? '/devstatus' : '/full');
    const delivered = page.waitForResponse(response => new URL(response.url()).pathname.endsWith(heldPath));
    release();
    expect(await (await delivered).finished()).toBeNull();
    await page.evaluate(() => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r))));
    await checkCurrent();
    await taskEvidence(page, delayed === 'prior' ? 'ticket-late-reply' : 'ticket-' + delayed + '-return');
    if (delayed === 'prior') {
      const priorReads = { ...reads };
      await page.reload();
      await checkCurrent();
      expect(reads.current).toBeGreaterThan(priorReads.current);
      expect(reads.development).toBeGreaterThan(priorReads.development);
    }
    await checkStored();
    expect(writes).toEqual([]);
    expect(errors).toEqual([]);
    writeFileSync(info.outputPath('ticket-reads.json'), JSON.stringify({ delayed, direction, reads, writes, errors }));
  } finally {
    release();
    await ctx.dispose();
  }
}
