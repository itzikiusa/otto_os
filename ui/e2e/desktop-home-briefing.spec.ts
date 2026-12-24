import { expect, test, type Page } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';
import { taskEvidence, taskTheme } from './task-evidence';

async function prepare(page: Page, workspace: string) {
  await taskTheme(page);
  await page.addInitScript((wsId) => {
    localStorage.setItem('otto_workspace', wsId);
    localStorage.setItem('otto_bar_pref', 'hidden');
    localStorage.setItem('otto_firstrun_dismissed', '1');
    localStorage.setItem('otto_rail_expanded', '1');
  }, workspace);
}

async function mockHealthyEmpty(page: Page, wsId: string) {
  const nowIso = new Date().toISOString();
  await page.route('**/api/v1/mcp/approvals?status=pending', (r) => r.fulfill({ json: [] }));
  await page.route(/\/api\/v1\/notifications(\?.*)?$/, (r) => r.fulfill({ json: [] }));
  await page.route(`**/api/v1/workspaces/${wsId}/scheduled-tasks`, (r) => r.fulfill({ json: [] }));
  await page.route(`**/api/v1/workspaces/${wsId}/personal-agents*`, (r) => r.fulfill({ json: [] }));
  await page.route(`**/api/v1/workspaces/${wsId}/repos`, (r) => r.fulfill({ json: [] }));
  await page.route('**/api/v1/git/accounts', (r) => r.fulfill({ json: [] }));
  await page.route('**/api/v1/jenkins/controllers', (r) => r.fulfill({ json: [] }));
  await page.route('**/api/v1/jenkins/pins', (r) => r.fulfill({ json: [] }));
  await page.route('**/api/v1/k8s/monitor/overview*', (r) => r.fulfill({ json: [] }));
  await page.route('**/api/v1/insights/reports*', (r) => r.fulfill({ json: [] }));
  await page.route('**/api/v1/usage/status', (r) => r.fulfill({
    json: {
      available: true, enabled: true, binary: '/bin/ch', version: '1', data_dir: '/tmp',
      retention_days: 30, metrics_interval_secs: 60, usage_rows: 10, metric_rows: 10, disk_bytes: 100,
    },
  }));
  await page.route('**/api/v1/usage/limits', (r) => r.fulfill({
    json: {
      generated_at: nowIso,
      stale_after_secs: 3600,
      accounts: [{
        key: 'claude:default', provider: 'claude', account_id: null, label: 'Claude', source: 'default',
        status: 'ok', reason: null, plan: 'Pro', taken_at: nowIso,
        windows: [{ id: 'primary', name: '5-hour', window_minutes: 300, used_percent: 20, left_percent: 80, resets_at: null, reset_since_snapshot: false }],
        credits: null, limit_reached: null,
      }],
    },
  }));
}

test('X9/X10: opt-in boundary keeps default route intact, makes zero automatic calls, and isolates workspaces', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const wsA = await seedWorkspace(ctx, base, 'Briefing Alpha');
  const wsB = await seedWorkspace(ctx, base, 'Briefing Beta');
  await ctx.dispose();
  await prepare(page, wsA);

  const briefingFetches: string[] = [];
  const forbiddenWrites: string[] = [];
  page.on('request', (req) => {
    const u = req.url();
    // The app-wide "agents working" count and the plan limits (the sidebar's
    // "8% left") are read on every page, not by the briefing. Its own usage read
    // asks for the engine's status first.
    if (new URL(u).pathname !== '/api/v1/personal-agents/runs/active' && u.includes('/api/v1/') && /\/(usage\/status|k8s\/monitor\/overview|insights\/reports|jenkins\/pins|personal-agents)/.test(u)) {
      briefingFetches.push(u);
    }
    if (u.includes('/api/v1/') && req.method() !== 'GET' && /\/(run|decide|claude-check|notifications\/send|chat-session|build)/.test(u)) {
      forbiddenWrites.push(`${req.method()} ${u}`);
    }
  });

  const nowIso = new Date().toISOString();
  await mockHealthyEmpty(page, wsA);
  await mockHealthyEmpty(page, wsB);
  await page.route('**/api/v1/mcp/approvals?status=pending', (r) => r.fulfill({
    json: [
      { id: 'ap-a', title: 'Alpha release approval', workspace_id: wsA, status: 'pending', server_name: 'Deploy', created_at: nowIso, requested_by: 'other', requested_by_kind: 'agent' },
      { id: 'ap-b', title: 'Beta private approval', workspace_id: wsB, status: 'pending', server_name: 'Secret', created_at: nowIso, requested_by: 'other', requested_by_kind: 'agent' },
    ],
  }));
  await page.route(`**/api/v1/workspaces/${wsA}/repos`, (r) => r.fulfill({
    json: [{ id: 'repo-a', workspace_id: wsA, name: 'alpha-svc', provider: 'github', git_account_id: 'acc1' }],
  }));
  await page.route(`**/api/v1/workspaces/${wsB}/repos`, (r) => r.fulfill({
    json: [{ id: 'repo-b', workspace_id: wsB, name: 'beta-svc', provider: 'github', git_account_id: 'acc1' }],
  }));
  await page.route('**/api/v1/git/accounts', (r) => r.fulfill({ json: [{ id: 'acc1', provider: 'github', label: 'gh' }] }));
  await page.route('**/api/v1/repos/repo-a/prs*', (r) => r.fulfill({
    json: { items: [{ number: 42, title: 'Fix billing precision', state: 'open', draft: false, updated_at: nowIso, author: 'alex' }] },
  }));
  await page.route('**/api/v1/repos/repo-b/prs*', (r) => r.fulfill({
    json: { items: [{ number: 99, title: 'Beta confidential PR', state: 'open', draft: false, updated_at: nowIso, author: 'sam' }] },
  }));
  await page.route('**/api/v1/repos/*/local-reviews', (r) => r.fulfill({ json: [] }));
  await page.route(/\/api\/v1\/notifications(\?.*)?$/, (r) => r.fulfill({
    json: [
      { id: 'n-pr-dup', created_at: nowIso, read: false, kind: 'system', severity: 'warn', title: 'Fix billing precision', body: 'Ready for review', source_key: 'review:pr:42', action: { type: 'open_route', route: 'git/repo-a/pr/42', workspace_id: wsA } },
      { id: 'n-beta', created_at: nowIso, read: false, kind: 'system', severity: 'error', title: 'Beta failed job', body: 'Failed', source_key: 'automation:scheduled_task:tb', action: { type: 'open_route', route: 'scheduled-tasks/tb/runs/rb', workspace_id: wsB } },
    ],
  }));

  // Default route stays unchanged (#/ -> Agents, never Home or briefing)
  await page.goto('/');
  await expect(page).not.toHaveURL(/#\/home/);
  await expect(page.getByTestId('morning-briefing')).toHaveCount(0);

  // Home loads with briefing closed and ZERO automatic briefing fetches
  await page.goto('/#/home');
  await expect(page.getByTestId('home-briefing-toggle')).toBeVisible();
  await expect(page.getByTestId('morning-briefing')).toHaveCount(0);
  expect(briefingFetches).toEqual([]);

  // Opt in: open Catch up on demand
  await page.getByTestId('home-briefing-toggle').click();
  const panel = page.getByTestId('morning-briefing');
  await expect(panel).toBeVisible();
  await expect(panel.locator('[data-briefing-item="approval:ap-a"]')).toBeVisible();
  await expect(panel.locator('[data-briefing-item="pr:repo-a:42"]')).toHaveCount(1);
  // Strict workspace isolation: zero Beta items leak into Alpha
  await expect(panel).not.toContainText('Beta private approval');
  await expect(panel).not.toContainText('Beta confidential PR');
  await expect(panel).not.toContainText('Beta failed job');
  await taskEvidence(page, 'briefing-isolated', true);
  expect(forbiddenWrites).toEqual([]);
});

test('X9/X10: missing usage and failed source never show clean slate, and source-specific retry recovers cleanly', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const wsId = await seedWorkspace(ctx, base, 'Briefing Degraded');
  await ctx.dispose();
  await prepare(page, wsId);

  const nowIso = new Date().toISOString();
  let prFails = true;
  let usageStale = false;
  let prHits = 0;
  let usageHits = 0;

  await mockHealthyEmpty(page, wsId);
  await page.route(`**/api/v1/workspaces/${wsId}/repos`, (r) => r.fulfill({
    json: [{ id: 'repo-1', workspace_id: wsId, name: 'core', provider: 'github', git_account_id: 'acc1' }],
  }));
  await page.route('**/api/v1/git/accounts', (r) => r.fulfill({ json: [{ id: 'acc1', provider: 'github', label: 'gh' }] }));
  await page.route('**/api/v1/repos/repo-1/prs*', (r) => {
    prHits++;
    if (prFails) return r.fulfill({ status: 503, json: { message: 'Forge temporarily unavailable' } });
    return r.fulfill({ json: { items: [{ number: 12, title: 'Harden webhook parser', state: 'open', draft: false, updated_at: nowIso }] } });
  });
  await page.route('**/api/v1/repos/repo-1/local-reviews', (r) => r.fulfill({ json: [] }));
  // Counted on the engine's status: the sidebar reads the limits on its own.
  await page.route('**/api/v1/usage/status', (r) => {
    usageHits++;
    return r.fulfill({
      json: { available: usageStale, enabled: usageStale, binary: null, version: null, data_dir: '/tmp', retention_days: 30, metrics_interval_secs: 60, usage_rows: 0, metric_rows: 0, disk_bytes: 0 },
    });
  });
  await page.route('**/api/v1/usage/limits', (r) => {
    if (!usageStale) return r.fulfill({ json: { generated_at: nowIso, stale_after_secs: 3600, accounts: [] } });
    return r.fulfill({
      json: {
        generated_at: nowIso,
        stale_after_secs: 3600,
        accounts: [{
          key: 'codex:default', provider: 'codex', account_id: null, label: 'Codex', source: 'default',
          status: 'stale', reason: 'Snapshot is 5 hours old', plan: null, taken_at: new Date(Date.now() - 5 * 3600_000).toISOString(),
          windows: [{ id: 'primary', name: '5-hour', window_minutes: 300, used_percent: 30, left_percent: 70, resets_at: null, reset_since_snapshot: false }],
          credits: null, limit_reached: null,
        }],
      },
    });
  });

  await page.goto('/#/home');
  await page.getByTestId('home-briefing-toggle').click();
  const panel = page.getByTestId('morning-briefing');
  await expect(panel.getByTestId('briefing-incomplete-note')).toBeVisible();
  await expect(panel.locator('[data-briefing-source="reviews"]')).toHaveAttribute('data-status', 'error');
  await expect(panel.locator('[data-briefing-source="usage"]')).toHaveAttribute('data-status', 'unavailable');
  await expect(panel.locator('[data-briefing-usage="usage:unavailable"]')).toContainText('Usage engine is off');
  await taskEvidence(page, 'briefing-degraded', true);

  // Source-specific retry on reviews only
  const usageBefore = usageHits;
  prFails = false;
  await panel.locator('[data-briefing-source="reviews"]').getByRole('button', { name: 'Retry' }).click();
  await expect(panel.locator('[data-briefing-item="pr:repo-1:12"]')).toBeVisible();
  expect(prHits).toBeGreaterThanOrEqual(2);
  expect(usageHits).toBe(usageBefore);

  // Source-specific retry on usage surfaces Stale reading explicitly
  usageStale = true;
  await panel.locator('[data-briefing-source="usage"]').getByRole('button', { name: 'Retry' }).click();
  await expect(panel.locator('[data-briefing-source="usage"]')).toHaveAttribute('data-status', 'stale');
  await expect(panel.locator('[data-briefing-usage="usage:codex:default"]')).toContainText('Stale');
});

test('X10: double open avoids duplicates, snooze/dismiss manage focus, refresh clears completed review, prefs persist', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const wsId = await seedWorkspace(ctx, base, 'Briefing Triage');
  await ctx.dispose();
  await prepare(page, wsId);

  const nowIso = new Date().toISOString();
  let prOpen = true;
  await mockHealthyEmpty(page, wsId);
  await page.route('**/api/v1/mcp/approvals?status=pending', (r) => r.fulfill({
    json: [{ id: 'req-1', title: 'Approve schema patch', workspace_id: wsId, status: 'pending', server_name: 'DB', created_at: nowIso, requested_by: 'other', requested_by_kind: 'agent' }],
  }));
  await page.route(`**/api/v1/workspaces/${wsId}/repos`, (r) => r.fulfill({
    json: [{ id: 'repo-1', workspace_id: wsId, name: 'api', provider: 'github', git_account_id: 'acc1' }],
  }));
  await page.route('**/api/v1/git/accounts', (r) => r.fulfill({ json: [{ id: 'acc1', provider: 'github', label: 'gh' }] }));
  await page.route('**/api/v1/repos/repo-1/prs*', (r) => r.fulfill({
    json: {
      items: prOpen
        ? [{ number: 55, title: 'Migrate invoice route', state: 'open', draft: false, updated_at: nowIso }]
        : [],
    },
  }));
  await page.route('**/api/v1/repos/repo-1/local-reviews', (r) => r.fulfill({ json: [] }));
  await page.route('**/api/v1/jenkins/controllers', (r) => r.fulfill({
    json: [{ id: 'ci-1', workspace_id: wsId, name: 'Staging CI', url: 'https://ci.example', username: 'bot', has_token: true, environment: 'staging', allow_private: false, created_at: nowIso, updated_at: nowIso }],
  }));
  await page.route('**/api/v1/jenkins/pins', (r) => r.fulfill({
    json: [{
      controller_id: 'ci-1', controller_name: 'Staging CI', job: 'api/main', created_at: nowIso,
      last_build: { controller_id: 'ci-1', job: 'api/main', number: 88, result: 'FAILURE', building: false, timestamp: Date.now() - 120_000, duration_ms: 4000, display_name: '#88', parameters: [] },
    }],
  }));

  await page.goto('/#/home');
  const toggle = page.getByTestId('home-briefing-toggle');
  // Open, close, and open again -> zero duplicates
  await toggle.click();
  const panel = page.getByTestId('morning-briefing');
  await expect(panel.locator('[data-briefing-item]')).toHaveCount(3);
  await page.getByTestId('home-now-tab').click();
  await expect(panel).toHaveCount(0);
  await expect(page.getByTestId('home-now-tab')).toBeFocused();
  await toggle.click();
  await expect(toggle).toHaveAttribute('aria-selected', 'true');
  await expect(panel.locator('[data-briefing-item]')).toHaveCount(3);
  await expectFullyInViewport(page, panel.getByRole('heading', { name: /^Since / }));
  await taskEvidence(page, 'briefing-triage', true);

  // Narrow ↔ desktop viewport resize preserves the open briefing and stays within viewport
  const origViewport = page.viewportSize() ?? { width: 1280, height: 800 };
  await page.setViewportSize({ width: 390, height: 844 });
  await expect(panel.locator('[data-briefing-item]')).toHaveCount(3);
  await expectNoHorizontalOverflow(page);
  await page.setViewportSize(origViewport);
  await expect(panel.locator('[data-briefing-item]')).toHaveCount(3);

  // Shared snooze on approval removes it from both Briefing and Home Needs you, keeping focus inside Briefing
  await panel.getByRole('button', { name: 'Snooze Approve schema patch for 15 minutes' }).click();
  await expect(panel.locator('[data-briefing-item="approval:req-1"]')).toHaveCount(0);
  await expect(page.getByTestId('home-row-approval:req-1')).toHaveCount(0);
  const focusedInside = await panel.evaluate((el) => el.contains(document.activeElement));
  expect(focusedInside).toBe(true);

  // Dismiss failed build
  await panel.getByRole('button', { name: 'Dismiss api/main #88' }).click();
  await expect(panel.locator('[data-briefing-item="build:ci-1:api/main"]')).toHaveCount(0);

  // Complete review elsewhere, then Refresh -> completed PR disappears
  prOpen = false;
  await panel.getByRole('button', { name: 'Refresh', exact: true }).click();
  await expect(panel.locator('[data-briefing-item="pr:repo-1:55"]')).toHaveCount(0);
  await expect(panel.locator('[data-briefing-item]')).toHaveCount(0);

  // Save timezone & quiet hours and confirm persistence across reload
  await page.getByTestId('page-header').getByRole('button', { name: 'More actions' }).click();
  await page.getByRole('menuitem', { name: /Time zone and quiet hours/ }).click();
  const times = page.getByRole('dialog', { name: 'Time zone and quiet hours' });
  await times.getByLabel('Timezone (IANA)').fill('America/New_York');
  await times.getByLabel('Mark quiet hours').check();
  await times.getByLabel('Quiet start (HH:MM)').fill('00:00');
  await times.getByLabel('Quiet end (HH:MM)').fill('23:59');
  await times.getByRole('button', { name: 'Save preferences' }).click();
  await expect(times).toBeHidden();
  await expect(panel).toContainText('Quiet hours');
  await expect(panel).toContainText('America/New_York');

  await page.reload();
  await page.getByTestId('home-briefing-toggle').click();
  const reopened = page.getByTestId('morning-briefing');
  await expect(reopened).toContainText('America/New_York');
  await expect(reopened).toContainText('Quiet hours');
  await expectNoHorizontalOverflow(page);

  // Now is the way out, and the focus stays on the tabs
  await page.getByTestId('home-now-tab').click();
  await expect(reopened).toHaveCount(0);
  await expect(page.getByTestId('home-now-tab')).toBeFocused();
});

test('X9: 7+ repositories stay bounded initially, surface partial scope + truncated PRs without false clean slate, and Check all repos loads the 7th', async ({ page }) => {
  const { ctx, base } = await apiCtx();
  const wsId = await seedWorkspace(ctx, base, 'Briefing Many Repos');
  await ctx.dispose();
  await prepare(page, wsId);

  const nowIso = new Date().toISOString();
  const repos = Array.from({ length: 7 }, (_, i) => ({
    id: `repo-${i + 1}`,
    workspace_id: wsId,
    name: `service-${i + 1}`,
    provider: 'github',
    git_account_id: 'acc1',
  }));
  const queriedPrRepos: string[] = [];

  await mockHealthyEmpty(page, wsId);
  await page.route(`**/api/v1/workspaces/${wsId}/repos`, (r) => r.fulfill({ json: repos }));
  await page.route('**/api/v1/git/accounts', (r) => r.fulfill({ json: [{ id: 'acc1', provider: 'github', label: 'gh' }] }));
  await page.route('**/api/v1/repos/*/prs*', (r) => {
    const m = /\/repos\/([^/]+)\/prs/.exec(r.request().url());
    const id = m?.[1] ?? '';
    queriedPrRepos.push(id);
    if (id === 'repo-7') {
      return r.fulfill({
        json: { items: [{ number: 707, title: 'Seventh repo urgent PR', state: 'open', draft: false, updated_at: nowIso }] },
      });
    }
    if (id === 'repo-1') {
      return r.fulfill({
        json: { items: [], has_more: true },
      });
    }
    return r.fulfill({ json: { items: [] } });
  });
  await page.route('**/api/v1/repos/*/local-reviews', (r) => r.fulfill({ json: [] }));

  await page.goto('/#/home');
  await page.getByTestId('home-briefing-toggle').click();
  const panel = page.getByTestId('morning-briefing');
  const revSrc = panel.locator('[data-briefing-source="reviews"]');
  await expect(revSrc).toHaveAttribute('data-status', 'partial');
  await expect(revSrc).toContainText('Checked 6 of 7 repositories for open PRs');
  await expect(revSrc).toContainText('hit the 10-PR limit');
  // Initial load is bounded to 6 repos (repo-7 not queried yet) and never shows a clean slate
  expect(queriedPrRepos.includes('repo-7')).toBe(false);
  expect(new Set(queriedPrRepos).size).toBe(6);
  await expect(panel.getByTestId('briefing-incomplete-note')).toBeVisible();
  await expect(revSrc.getByRole('button', { name: 'Open Git' })).toBeVisible();
  await taskEvidence(page, 'briefing-partial-repos', true);

  // User opts in to check all remaining repos -> repo-7 PR appears
  await revSrc.getByRole('button', { name: 'Check all repos' }).click();
  await expect(panel.locator('[data-briefing-item="pr:repo-7:707"]')).toBeVisible();
  expect(queriedPrRepos.includes('repo-7')).toBe(true);
});
