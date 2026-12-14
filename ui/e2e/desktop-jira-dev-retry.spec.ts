// I8-203 (synthetic Jira replies only; zero external requests or /issue writes):
// Verifies that a failed Jira Refresh never fires spurious /devstatus requests
// or leaves an expanded Development card stuck on stale devError when the user
// clicks Retry; covers missing access (403/404), collapsed Development refresh,
// and unrelated Overview controls staying interactive without corrupting retry state.
import { expect, test, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block' });

type IssueMode = 'ok' | '503' | '403' | '404';
type DevMode = 'v1' | 'v2' | 'v3' | '503' | '403';

function devPayload(mode: 'v1' | 'v2' | 'v3') {
  if (mode === 'v1') {
    return {
      branches: [{ name: 'feat/dev-203-v1', url: 'https://forge.example.invalid/team/repo/tree/feat/dev-203-v1', repo: 'otto-fixture' }],
      commits: [],
      pull_requests: [{
        id: '101', name: '#101 Initial PR', repo: 'otto-fixture', status: 'OPEN',
        url: 'https://forge.example.invalid/team/repo/pull/101', last_update: '2026-12-14T00:00:00Z',
      }],
    };
  }
  if (mode === 'v2') {
    return {
      branches: [{ name: 'feat/dev-203-v2', url: 'https://forge.example.invalid/team/repo/tree/feat/dev-203-v2', repo: 'otto-fixture' }],
      commits: [],
      pull_requests: [{
        id: '202', name: '#202 Recovered PR', repo: 'otto-fixture', status: 'MERGED',
        url: 'https://forge.example.invalid/team/repo/pull/202', last_update: '2026-12-14T01:00:00Z',
      }],
    };
  }
  return {
    branches: [{ name: 'feat/dev-203-v3', url: 'https://forge.example.invalid/team/repo/tree/feat/dev-203-v3', repo: 'otto-fixture' }],
    commits: [],
    pull_requests: [{
      id: '303', name: '#303 Post-refresh PR', repo: 'otto-fixture', status: 'OPEN',
      url: 'https://forge.example.invalid/team/repo/pull/303', last_update: '2026-12-14T02:00:00Z',
    }],
  };
}

async function setupJiraStoryFixture(
  page: Page,
  ctx: Awaited<ReturnType<typeof apiCtx>>['ctx'],
  base: string,
  token: string,
  workspace: string,
  opts: {
    issueMode?: IssueMode;
    issueStatus?: string;
    devMode?: DevMode;
    withUnrelatedDraft?: boolean;
  } = {},
) {
  const errors: string[] = [];
  const issueWrites: string[] = [];
  const unexpectedExternal: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));

  await page.context().route(/https:\/\/(?:jira|forge)\.example\.invalid\/.*/, (route) => {
    unexpectedExternal.push(route.request().url());
    return route.abort();
  });

  const created = await ctx.post(`${base}/api/v1/workspaces/${workspace}/product/drafts`, {
    data: { title: 'DEV-203 Jira Development Retry', body_md: 'Current story description body.' },
  });
  await expect(created).toBeOK();
  const draft = await created.json();
  const id: string = draft.story.id;

  let jiraStory = {
    ...draft.story,
    source_kind: 'jira',
    account_id: 'fx',
    source_key: 'DEV-203',
    stage: 'imported',
    watch_enabled: false,
    url: 'https://jira.example.invalid/browse/DEV-203',
  };
  const currentSource = {
    ...draft.source,
    version_no: 2,
    body_md: 'Current story description body.',
  };
  const historicalVersion = {
    ...draft.source,
    id: `${draft.source.id}-v1`,
    version_no: 1,
    kind: 'source',
    body_md: 'Historical v1 snapshot description.',
    change_notes: 'Initial import',
    created_at: '2026-12-13T12:00:00Z',
  };

  let unrelatedDraftStory: typeof draft.story | null = null;
  if (opts.withUnrelatedDraft) {
    const other = await ctx.post(`${base}/api/v1/workspaces/${workspace}/product/drafts`, {
      data: { title: 'Local Scratch Draft', body_md: 'Unrelated local draft content.' },
    });
    await expect(other).toBeOK();
    unrelatedDraftStory = (await other.json()).story;
  }

  const state = {
    issueMode: (opts.issueMode ?? 'ok') as IssueMode,
    issueStatus: opts.issueStatus ?? 'In Progress',
    devMode: (opts.devMode ?? 'v1') as DevMode,
  };
  const counts = { full: 0, dev: 0, refresh: 0, storyPatch: 0 };

  await page.route(`**/api/v1/workspaces/${workspace}/product/stories`, (route) => {
    if (route.request().method() !== 'GET') return route.fallback();
    return route.fulfill({ json: unrelatedDraftStory ? [jiraStory, unrelatedDraftStory] : [jiraStory] });
  });
  await page.route(`**/product/stories/${id}`, (route) => {
    const req = route.request();
    if (req.method() === 'PATCH') {
      counts.storyPatch++;
      const patch = req.postDataJSON() as Record<string, unknown>;
      jiraStory = { ...jiraStory, ...patch };
      return route.fulfill({ json: jiraStory });
    }
    return route.fulfill({
      json: {
        ...draft,
        story: jiraStory,
        source: currentSource,
        counts: { ...draft.counts, versions: 2 },
      },
    });
  });
  await page.route(`**/product/stories/${id}/refresh`, (route) => {
    counts.refresh++;
    return route.fulfill({ json: { ok: true } });
  });
  await page.route(`**/product/stories/${id}/versions`, (route) =>
    route.fulfill({ json: [currentSource, historicalVersion] }),
  );
  await page.route(`**/product/versions/${historicalVersion.id}`, (route) =>
    route.fulfill({ json: historicalVersion }),
  );

  await page.route('**/api/v1/issue/**', (route) => {
    const req = route.request();
    const path = new URL(req.url()).pathname;
    if (req.method() !== 'GET') {
      issueWrites.push(`${req.method()} ${path}`);
      return route.abort();
    }
    if (path.endsWith('/full')) {
      counts.full++;
      if (state.issueMode === '503') {
        return route.fulfill({ status: 503, json: { message: 'Jira upstream temporarily unavailable' } });
      }
      if (state.issueMode === '403') {
        return route.fulfill({ status: 403, json: { message: 'forbidden: No browse permission for DEV-203' } });
      }
      if (state.issueMode === '404') {
        return route.fulfill({ status: 404, json: { message: 'Issue DEV-203 does not exist' } });
      }
      return route.fulfill({
        json: {
          key: 'DEV-203',
          id: '2030',
          status: state.issueStatus,
          issue_type: 'Story',
          summary: jiraStory.title,
          url: jiraStory.url,
          description_md: currentSource.body_md,
          priority: 'High',
          labels: ['product', 'retry'],
          fields: [],
          comments: [
            {
              id: 'c-1',
              author: 'Alex Reviewer',
              created: '2026-12-14T00:00:00Z',
              body_md: 'Verify Development panel recovers on Retry.',
            },
          ],
          history: [],
          attachments: [],
          links: [],
        },
      });
    }
    if (path.endsWith('/devstatus')) {
      counts.dev++;
      if (state.devMode === '503') {
        return route.fulfill({ status: 503, json: { message: 'Dev status upstream unavailable' } });
      }
      if (state.devMode === '403') {
        return route.fulfill({ status: 403, json: { message: 'forbidden: Dev status permission denied' } });
      }
      return route.fulfill({ json: devPayload(state.devMode) });
    }
    if (path.endsWith('/editmeta')) {
      return route.fulfill({ json: [] });
    }
    return route.fulfill({ json: [] });
  });

  await taskTheme(page);
  await page.addInitScript(({ ws, baseUrl, authToken }) => {
    if (!localStorage.getItem('otto_base')) localStorage.setItem('otto_base', baseUrl);
    if (!localStorage.getItem('otto_token')) localStorage.setItem('otto_token', authToken);
    localStorage.setItem('otto_workspace', ws);
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem('otto_firstrun_dismissed', '1');
  }, { ws: workspace, baseUrl: base, authToken: token });

  const jiraPanel = page.locator('.col-right .jira-section');
  const activityPanel = page.locator('.col-left .jira-activity');

  return {
    id,
    unrelatedDraftStory,
    state,
    counts,
    jiraPanel,
    activityPanel,
    assertClean() {
      expect(issueWrites).toEqual([]);
      expect(unexpectedExternal).toEqual([]);
      expect(errors, errors.join('\n')).toEqual([]);
    },
  };
}

test('expanded Development section recovers on a single Retry after failed Refresh and collapsed Development skips hidden fetches', async ({ page }, info) => {
  test.setTimeout(90_000);
  const { ctx, base, token } = await apiCtx();
  try {
    const workspace = await seedWorkspace(ctx, base, `Jira Dev Retry ${info.project.name} ${Date.now().toString(36)}`);
    const fx = await setupJiraStoryFixture(page, ctx, base, token, workspace, {
      issueMode: 'ok',
      issueStatus: 'In Progress',
      devMode: 'v1',
    });

    await page.goto(`/#/product/${fx.id}`);
    const badge = fx.jiraPanel.locator('.status-badge');
    await expect(badge).toHaveText('In Progress', { timeout: 20_000 });
    expect(fx.counts.dev).toBe(0);

    // Expand Development -> initial lazy fetch loads PR #101 and branch v1.
    const devToggle = fx.jiraPanel.getByRole('button', { name: /^Development/ });
    await expect(devToggle).toHaveAttribute('aria-expanded', 'false');
    await devToggle.click();
    await expect(devToggle).toHaveAttribute('aria-expanded', 'true');
    await expect(fx.jiraPanel.locator('.dev-pr-name')).toHaveText('#101 Initial PR');
    await expect(fx.jiraPanel.locator('.dev-branch-name')).toHaveText('feat/dev-203-v1');
    expect(fx.counts.dev).toBe(1);

    // Outage: Refresh story while Jira returns 503.
    // Must clear stale status and fire ZERO unnecessary /devstatus requests.
    fx.state.issueMode = '503';
    fx.state.devMode = '503';
    await page.getByRole('button', { name: 'Refresh story', exact: true }).click();
    const jiraErr = fx.jiraPanel.getByTestId('load-error');
    await expect(jiraErr).toBeVisible({ timeout: 20_000 });
    await expect(jiraErr).toHaveAttribute('role', 'alert');
    await expect(jiraErr).toContainText('Couldn’t load Jira details.');
    await expect(jiraErr).toContainText('Jira is unavailable. Check the connection and retry.');
    await expect(badge).toHaveCount(0);
    await expect(fx.jiraPanel.getByTestId('jira-source')).toContainText('Saved story may be out of date. Last Jira check · ');
    expect(fx.counts.dev).toBe(1);
    await taskEvidence(page, 'jira-dev-outage-error');

    // Jira recovers with updated status + updated Development PR/branch.
    // Clicking Retry ONCE must recover BOTH Jira status and expanded Development
    // with zero stale devError and no second retry needed.
    fx.state.issueMode = 'ok';
    fx.state.issueStatus = 'In Review';
    fx.state.devMode = 'v2';
    await jiraErr.getByRole('button', { name: 'Retry', exact: true }).click();
    await expect(badge).toHaveText('In Review', { timeout: 20_000 });
    await expect(fx.jiraPanel.getByTestId('load-error')).toHaveCount(0);
    await expect(fx.jiraPanel.getByRole('button', { name: /^Development/ })).toHaveAttribute('aria-expanded', 'true');
    await expect(fx.jiraPanel.locator('.dev-pr-name')).toHaveText('#202 Recovered PR');
    await expect(fx.jiraPanel.locator('.dev-branch-name')).toHaveText('feat/dev-203-v2');
    expect(fx.counts.dev).toBe(2);
    await taskEvidence(page, 'jira-dev-retry-recovered');

    // Collapse Development, then Refresh while Jira is healthy:
    // must NOT fire a hidden /devstatus request while collapsed, and must clear
    // stale v2 data so re-expanding fetches fresh v3 data.
    await fx.jiraPanel.getByRole('button', { name: /^Development/ }).click();
    await expect(fx.jiraPanel.getByRole('button', { name: /^Development/ })).toHaveAttribute('aria-expanded', 'false');
    fx.state.issueStatus = 'Done';
    fx.state.devMode = 'v3';
    await page.getByRole('button', { name: 'Refresh story', exact: true }).click();
    await expect(badge).toHaveText('Done', { timeout: 20_000 });
    expect(fx.counts.dev).toBe(2);

    await fx.jiraPanel.getByRole('button', { name: /^Development/ }).click();
    await expect(fx.jiraPanel.locator('.dev-pr-name')).toHaveText('#303 Post-refresh PR');
    await expect(fx.jiraPanel.locator('.dev-branch-name')).toHaveText('feat/dev-203-v3');
    expect(fx.counts.dev).toBe(3);

    fx.assertClean();
  } finally {
    await ctx.dispose();
  }
});

test('missing Jira access (403 and 404) clears stale status without spurious devstatus calls and recovers cleanly on Retry', async ({ page }, info) => {
  test.setTimeout(90_000);
  const { ctx, base, token } = await apiCtx();
  try {
    const workspace = await seedWorkspace(ctx, base, `Jira Access ${info.project.name} ${Date.now().toString(36)}`);
    const fx = await setupJiraStoryFixture(page, ctx, base, token, workspace, {
      issueMode: '403',
      devMode: '403',
    });

    await page.goto(`/#/product/${fx.id}`);
    const badge = fx.jiraPanel.locator('.status-badge');
    const jiraErr = fx.jiraPanel.getByTestId('load-error');

    // 1) Initial 403 access denied: explicit alert, no status badge, zero /devstatus calls.
    await expect(jiraErr).toBeVisible({ timeout: 20_000 });
    await expect(jiraErr).toHaveAttribute('role', 'alert');
    await expect(jiraErr).toContainText('Access denied. Check permissions for this issue and account.');
    await expect(badge).toHaveCount(0);
    expect(fx.counts.dev).toBe(0);
    await taskEvidence(page, 'jira-missing-access-403');

    // 2) Refresh story while Jira returns 404: explicit unavailable alert, zero /devstatus calls.
    fx.state.issueMode = '404';
    await page.getByRole('button', { name: 'Refresh story', exact: true }).click();
    await expect(jiraErr).toContainText('This issue or account is no longer available. Check its address and access.');
    await expect(badge).toHaveCount(0);
    expect(fx.counts.dev).toBe(0);

    // 3) Access returns: Retry restores issue; Development stays lazy until expanded.
    fx.state.issueMode = 'ok';
    fx.state.issueStatus = 'Open';
    fx.state.devMode = 'v1';
    await jiraErr.getByRole('button', { name: 'Retry', exact: true }).click();
    await expect(badge).toHaveText('Open', { timeout: 20_000 });
    expect(fx.counts.dev).toBe(0);

    await fx.jiraPanel.getByRole('button', { name: /^Development/ }).click();
    await expect(fx.jiraPanel.locator('.dev-pr-name')).toHaveText('#101 Initial PR');
    expect(fx.counts.dev).toBe(1);

    // 4) Access revoked (403) while Development is expanded: stale badge disappears,
    //    zero /devstatus calls during refresh, single Retry recovers both sections.
    fx.state.issueMode = '403';
    fx.state.devMode = '403';
    await page.getByRole('button', { name: 'Refresh story', exact: true }).click();
    await expect(jiraErr).toBeVisible({ timeout: 20_000 });
    await expect(jiraErr).toContainText('Access denied. Check permissions for this issue and account.');
    await expect(badge).toHaveCount(0);
    expect(fx.counts.dev).toBe(1);

    fx.state.issueMode = 'ok';
    fx.state.issueStatus = 'Reopened';
    fx.state.devMode = 'v2';
    await jiraErr.getByRole('button', { name: 'Retry', exact: true }).click();
    await expect(badge).toHaveText('Reopened', { timeout: 20_000 });
    await expect(fx.jiraPanel.getByTestId('load-error')).toHaveCount(0);
    await expect(fx.jiraPanel.locator('.dev-pr-name')).toHaveText('#202 Recovered PR');
    expect(fx.counts.dev).toBe(2);

    fx.assertClean();
  } finally {
    await ctx.dispose();
  }
});

test('unrelated Overview controls stay interactive without corrupting Jira or Development retry state', async ({ page }, info) => {
  test.setTimeout(90_000);
  const { ctx, base, token } = await apiCtx();
  try {
    const workspace = await seedWorkspace(ctx, base, `Jira Controls ${info.project.name} ${Date.now().toString(36)}`);
    const fx = await setupJiraStoryFixture(page, ctx, base, token, workspace, {
      issueMode: 'ok',
      issueStatus: 'In Progress',
      devMode: 'v1',
      withUnrelatedDraft: true,
    });

    await page.goto(`/#/product/${fx.id}`);
    const badge = fx.jiraPanel.locator('.status-badge');
    await expect(badge).toHaveText('In Progress', { timeout: 20_000 });

    // Expand Development, then enter a 503 failure via Refresh story.
    await fx.jiraPanel.getByRole('button', { name: /^Development/ }).click();
    await expect(fx.jiraPanel.locator('.dev-pr-name')).toHaveText('#101 Initial PR');
    expect(fx.counts.dev).toBe(1);

    fx.state.issueMode = '503';
    fx.state.devMode = '503';
    await page.getByRole('button', { name: 'Refresh story', exact: true }).click();
    const jiraErr = fx.jiraPanel.getByTestId('load-error');
    await expect(jiraErr).toBeVisible({ timeout: 20_000 });
    expect(fx.counts.dev).toBe(1);

    // 1) Lifecycle stage menu stays interactive during Jira outage and does not fire /devstatus.
    const stageBtn = page.locator('.ov-stage-btn');
    await stageBtn.click();
    await page.getByRole('menuitemcheckbox', { name: 'Approved', exact: true }).click();
    await expect(stageBtn).toHaveAttribute('aria-label', 'Lifecycle stage: Approved. Change stage');

    // 2) Watch toggle stays interactive during Jira outage.
    const watchBtn = page.getByRole('button', { name: /^Watch(?:ing)?$/ });
    await expect(watchBtn).toHaveAttribute('aria-pressed', 'false');
    await watchBtn.click();
    await expect(watchBtn).toHaveAttribute('aria-pressed', 'true');

    // 3) Version select loads historical v1 and switches back to Current cleanly.
    const verSelect = page.locator('#ov-version-select');
    await verSelect.focus();
    await expect(verSelect.locator('option')).toHaveCount(2);
    const v1Value = await verSelect.locator('option').nth(1).getAttribute('value');
    expect(v1Value).toBeTruthy();
    await verSelect.selectOption(v1Value!);
    await expect(page.locator('.version-banner')).toContainText('Viewing v1');
    await expect(page.locator('.md-body').first()).toContainText('Historical v1 snapshot description.');
    await verSelect.selectOption('');
    await expect(page.locator('.version-banner')).toHaveCount(0);
    await expect(page.locator('.md-body').first()).toContainText('Current story description body.');

    // Jira error state and /devstatus count remain untouched by all unrelated controls.
    await expect(jiraErr).toBeVisible();
    expect(fx.counts.dev).toBe(1);

    // 4) Single Retry recovers Jira + expanded Development while preserving stage & watch choices.
    fx.state.issueMode = 'ok';
    fx.state.issueStatus = 'Ready';
    fx.state.devMode = 'v2';
    await jiraErr.getByRole('button', { name: 'Retry', exact: true }).click();
    await expect(badge).toHaveText('Ready', { timeout: 20_000 });
    await expect(fx.jiraPanel.locator('.dev-pr-name')).toHaveText('#202 Recovered PR');
    await expect(stageBtn).toHaveAttribute('aria-label', 'Lifecycle stage: Approved. Change stage');
    await expect(watchBtn).toHaveAttribute('aria-pressed', 'true');
    expect(fx.counts.dev).toBe(2);

    // 5) Collapsible Details and Comments toggles work cleanly without touching Development.
    const detailsToggle = fx.jiraPanel.getByRole('button', { name: /^Details/ });
    await expect(detailsToggle).toHaveAttribute('aria-expanded', 'true');
    await detailsToggle.click();
    await expect(detailsToggle).toHaveAttribute('aria-expanded', 'false');
    await detailsToggle.click();
    await expect(detailsToggle).toHaveAttribute('aria-expanded', 'true');

    const commentsToggle = fx.activityPanel.getByRole('button', { name: /^Comments/ });
    await expect(commentsToggle).toHaveAttribute('aria-expanded', 'true');
    await commentsToggle.click();
    await expect(commentsToggle).toHaveAttribute('aria-expanded', 'false');
    await commentsToggle.click();
    await expect(commentsToggle).toHaveAttribute('aria-expanded', 'true');
    await expect(fx.jiraPanel.locator('.dev-pr-name')).toHaveText('#202 Recovered PR');
    expect(fx.counts.dev).toBe(2);
    await taskEvidence(page, 'jira-unrelated-controls');

    // 6) Switch to unrelated local draft story and back to the Jira story.
    await page.locator('button.story-row', { hasText: 'Local Scratch Draft' }).click();
    await expect(page.locator('.jira-section')).toHaveCount(0);
    expect(fx.counts.dev).toBe(2);

    await page.locator('button.story-row', { hasText: 'DEV-203 Jira Development Retry' }).click();
    await expect(badge).toHaveText('Ready', { timeout: 20_000 });
    await expect(fx.jiraPanel.getByRole('button', { name: /^Development/ })).toHaveAttribute('aria-expanded', 'false');
    expect(fx.counts.dev).toBe(2);
    await fx.jiraPanel.getByRole('button', { name: /^Development/ }).click();
    await expect(fx.jiraPanel.locator('.dev-pr-name')).toHaveText('#202 Recovered PR');
    expect(fx.counts.dev).toBe(3);

    fx.assertClean();
  } finally {
    await ctx.dispose();
  }
});
