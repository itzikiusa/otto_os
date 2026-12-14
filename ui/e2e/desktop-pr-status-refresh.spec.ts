import { expect, test, type Page } from '@playwright/test';
import type { PrDetail } from '../src/lib/api/types';
import { expectNoHorizontalOverflow } from './helpers';
import { daemonInfo } from './seed';
import { taskEvidence, taskTheme } from './task-evidence';

test.use({ serviceWorkers: 'block', viewport: { width: 1280, height: 800 } });

function makePr(num: number, title: string, body: string, state: PrDetail['state'] = 'open'): PrDetail {
  return {
    number: num,
    title,
    state,
    draft: false,
    author: 'alice',
    source_branch: `feat/pr-${num}`,
    target_branch: 'main',
    head_sha: `sha-${num}-0001`,
    url: `https://example.invalid/org/repo/pull/${num}`,
    created_at: '2026-12-01T10:00:00Z',
    updated_at: '2026-12-01T10:05:00Z',
    reviewers: [],
    approved_by: [],
    mergeable: true,
    description_md: body,
    comments: [],
    reactions_supported: false,
  };
}

interface MockPrResponse {
  status: number;
  json: unknown;
  hold?: { seen: boolean; wait: Promise<void>; release: () => void };
}

function gate() {
  let release!: () => void;
  const wait = new Promise<void>((resolve) => { release = resolve; });
  return { seen: false, wait, release };
}

async function mountPrFixture(page: Page, initialResponses: Record<number, MockPrResponse>) {
  const workspaceId = '01ARZ3NDEKTSV4RRFFQ69G5F88';
  const repoId = 'repo-i8-pr-refresh';
  const repoRoot = '/synthetic/org/repo';
  const responses: Record<number, MockPrResponse> = { ...initialResponses };
  const prGets: Array<{ num: number; fresh: boolean }> = [];
  const writes: string[] = [];
  const errors: string[] = [];
  page.on('pageerror', (e) => errors.push(e.message));

  const { base, token } = daemonInfo();
  await taskTheme(page);
  await page.addInitScript(({ workspaceId, base, token }) => {
    Object.assign(localStorage, {
      otto_base: base,
      otto_token: token,
      otto_workspace: workspaceId,
      otto_bar_pref: 'hidden',
      otto_firstrun_dismissed: '1',
      otto_rail_expanded: '0',
      otto_git_auto_fetch: JSON.stringify({ enabled: false }),
    });
  }, { workspaceId, base, token });

  await page.routeWebSocket('**/ws/events*', () => {});
  await page.route('**/api/v1/**', async (route) => {
    const req = route.request();
    const url = new URL(req.url());
    const apiPath = url.pathname.slice('/api/v1'.length);
    const send = (json: unknown, status = 200) => route.fulfill({ json, status });

    if (apiPath === '/workspaces') {
      return send([{ id: workspaceId, name: 'Fixture WS', root_path: repoRoot, settings: {}, archived: false, my_role: 'admin' }]);
    }
    if (apiPath === '/git/repos' || apiPath === '/repos' || apiPath === `/workspaces/${workspaceId}/repos`) {
      return send([{
        id: repoId,
        workspace_id: workspaceId,
        name: 'org/repo',
        path: repoRoot,
        provider: 'github',
        forge: 'github',
        remote_url: 'https://github.com/org/repo.git',
        default_branch: 'main',
        current_branch: 'main',
        git_account_id: null,
        created_at: '2026-12-01T10:00:00Z',
      }]);
    }
    if (apiPath === `/repos/${repoId}/status`) {
      return send({ branch: 'main', upstream: null, ahead: 0, behind: 0, changes: [] });
    }
    if (apiPath === `/repos/${repoId}/refs`) {
      return send({ head: 'sha-12-0001', branch: 'main', local: [{ name: 'main', sha: 'sha-12-0001' }], remote: [], tags: [] });
    }
    if (apiPath === `/repos/${repoId}/branches`) {
      return send({ current: 'main', local: [{ name: 'main', current: true }], remote: [] });
    }
    if (apiPath === `/repos/${repoId}/prs`) {
      const items = Object.values(responses)
        .filter((r) => r.status === 200 && r.json && typeof r.json === 'object' && 'number' in (r.json as Record<string, unknown>))
        .map((r) => r.json);
      return send({ items, page: 1, per_page: 30, has_more: false });
    }
    const prMatch = new RegExp(`^/repos/${repoId}/prs/(\\d+)(?:/(checks|commits|diff))?$`).exec(apiPath);
    if (prMatch) {
      if (req.method() !== 'GET') {
        writes.push(`${req.method()} ${apiPath}`);
        return route.abort();
      }
      const num = Number(prMatch[1]);
      const sub = prMatch[2] ?? '';
      if (sub === 'checks') {
        return send({ ci: { state: 'success', total: 1, passed: 1, failed: 0, url: null }, checks: [{ name: 'ci', state: 'success', url: null }] });
      }
      if (sub === 'commits') {
        return send([]);
      }
      if (sub === 'diff') {
        return send({ files: [], total_added: 0, total_deleted: 0 });
      }
      prGets.push({ num, fresh: url.searchParams.get('fresh') === 'true' });
      const entry = responses[num] ?? { status: 404, json: { code: 'not_found', message: 'Pull request not found' } };
      if (entry.hold && !entry.hold.seen) {
        entry.hold.seen = true;
        await entry.hold.wait;
      }
      const current = responses[num] ?? entry;
      return send(current.json, current.status);
    }
    if (apiPath.startsWith('/repos/') || apiPath.startsWith('/git/') || apiPath.startsWith('/ide/') || req.method() !== 'GET') {
      return send([]);
    }
    return route.fallback();
  });

  return { repoId, responses, prGets, writes, errors };
}

test('PR refresh clears stale PR on 403/404, keeps last good PR on temporary 503 outage, and recovers on Retry', async ({ page }) => {
  test.setTimeout(90_000);
  const pr12 = makePr(12, 'Harden token parser', 'Original PR #12 description body.');
  const { repoId, responses, prGets, writes, errors } = await mountPrFixture(page, {
    12: { status: 200, json: pr12 },
  });

  await page.goto(`/#/git/${repoId}/pr/12`);
  const prd = page.locator('.prd[data-pr="12"]');
  await expect(prd).toBeVisible({ timeout: 45_000 });
  await expect(prd.getByTestId('pr-status')).toContainText('Waiting for review');
  await expect(prd).toContainText('Harden token parser');
  await expect(prd).toContainText('Original PR #12 description body.');
  await expect(prd.getByTestId('pr-review')).toBeVisible();

  const triggerRefresh = async () => {
    await prd.getByRole('button', { name: 'More pull request actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Refresh', exact: true }).click();
  };

  // 1) Temporary 503 outage on Refresh keeps the last good PR visible behind compact load-stale + Retry.
  responses[12] = { status: 503, json: { code: 'upstream', message: 'Temporary provider outage' } };
  await triggerRefresh();
  const stale = prd.getByTestId('load-stale');
  await expect(stale).toBeVisible();
  await expect(stale).toContainText('Temporary provider outage');
  await expect(prd.getByTestId('load-error')).toHaveCount(0);
  await expect(prd.getByTestId('pr-status')).toContainText('Waiting for review');
  await expect(prd).toContainText('Harden token parser');
  await expect(prd).toContainText('Original PR #12 description body.');
  await taskEvidence(page, 'pr-refresh-503-stale');

  // 2) Access denied (403) on refresh clears stale PR content/status/actions and shows explicit page error + Retry.
  responses[12] = { status: 403, json: { code: 'forbidden', message: 'Repository access revoked' } };
  await stale.getByRole('button', { name: 'Retry', exact: true }).click();
  const err = prd.getByTestId('load-error');
  await expect(err).toBeVisible();
  await expect(err).toContainText('Couldn’t load this pull request');
  await expect(err).toContainText('You don’t have access to this: Repository access revoked');
  await expect(prd.getByTestId('load-stale')).toHaveCount(0);
  await expect(prd.getByTestId('pr-status')).toHaveCount(0);
  await expect(prd.getByTestId('pr-review')).toHaveCount(0);
  await expect(prd.getByTestId('pr-details-toggle')).toBeVisible();
  await expect(prd).not.toContainText('Harden token parser');
  await expect(prd).not.toContainText('Original PR #12 description body.');
  await taskEvidence(page, 'pr-refresh-403-cleared');

  // 3) Missing / deleted (404) on Retry stays cleared with missing-PR copy and zero stale content.
  responses[12] = { status: 404, json: { code: 'not_found', message: 'PR deleted' } };
  await err.getByRole('button', { name: 'Retry', exact: true }).click();
  await expect(err).toBeVisible();
  await expect(err).toContainText('It no longer exists, or this daemon doesn’t serve it.');
  await expect(prd.getByTestId('pr-status')).toHaveCount(0);
  await expect(prd).not.toContainText('Harden token parser');
  await taskEvidence(page, 'pr-refresh-404-cleared');

  // 4) Explicit recovery via Retry once PR is reachable again requests fresh data and restores live PR view.
  const getsBeforeRecover = prGets.length;
  responses[12] = { status: 200, json: makePr(12, 'Harden token parser (restored)', 'Recovered PR #12 body.') };
  await err.getByRole('button', { name: 'Retry', exact: true }).click();
  await expect(prd.getByTestId('load-error')).toHaveCount(0);
  await expect(prd.getByTestId('pr-status')).toContainText('Waiting for review');
  await expect(prd).toContainText('Harden token parser (restored)');
  await expect(prd).toContainText('Recovered PR #12 body.');
  expect(prGets.slice(getsBeforeRecover).some((g) => g.num === 12 && g.fresh)).toBe(true);

  // 5) 502 wrapping upstream 410 (Gone) on Refresh also clears stale PR, and Retry recovers cleanly.
  responses[12] = { status: 502, json: { code: 'upstream', message: 'upstream: github 410: Gone' } };
  await triggerRefresh();
  await expect(err).toBeVisible();
  await expect(err).toContainText('github 410: Gone');
  await expect(prd.getByTestId('load-stale')).toHaveCount(0);
  await expect(prd.getByTestId('pr-status')).toHaveCount(0);
  await expect(prd).not.toContainText('Harden token parser (restored)');

  responses[12] = { status: 200, json: makePr(12, 'Harden token parser (final)', 'Final recovered PR #12 body.') };
  await err.getByRole('button', { name: 'Retry', exact: true }).click();
  await expect(prd.getByTestId('load-error')).toHaveCount(0);
  await expect(prd.getByTestId('pr-status')).toContainText('Waiting for review');
  await expect(prd).toContainText('Harden token parser (final)');
  await expect(prd).toContainText('Final recovered PR #12 body.');
  await expectNoHorizontalOverflow(page);
  await taskEvidence(page, 'pr-refresh-recovered');

  expect(writes).toEqual([]);
  expect(errors, errors.join('\n')).toEqual([]);
});

test('switching PRs never renders a wrong PR on slow 404 or mismatched payload and recovers cleanly', async ({ page }) => {
  test.setTimeout(90_000);
  const pr12 = makePr(12, 'PR Twelve Alpha', 'Alpha body for PR #12.');
  const pr14 = makePr(14, 'PR Fourteen Beta', 'Beta body for PR #14.');
  const slow13 = gate();

  const { repoId, responses, writes, errors } = await mountPrFixture(page, {
    12: { status: 200, json: pr12 },
    13: { status: 404, json: { code: 'not_found', message: 'Missing PR #13' }, hold: slow13 },
    14: { status: 200, json: pr14 },
  });

  try {
    await page.goto(`/#/git/${repoId}/pr/12`);
    const prd12 = page.locator('.prd[data-pr="12"]');
    await expect(prd12).toContainText('PR Twelve Alpha', { timeout: 45_000 });
    await expect(prd12).toContainText('Alpha body for PR #12.');

    // Switch to PR #13 while its GET is held: PR #13 must never display PR #12's content.
    await page.evaluate((rid) => { location.hash = `#/git/${rid}/pr/13`; }, repoId);
    const prd13 = page.locator('.prd[data-pr="13"]');
    await expect(prd13).toBeVisible({ timeout: 20_000 });
    await expect.poll(() => slow13.seen).toBe(true);
    await expect(prd13).not.toContainText('PR Twelve Alpha');
    await expect(prd13).not.toContainText('Alpha body for PR #12.');
    await expect(prd13.getByTestId('pr-status')).toHaveCount(0);

    // Release 404 for PR #13: explicit error shown, zero PR #12 bleed.
    slow13.release();
    await expect(prd13.getByTestId('load-error')).toContainText('It no longer exists, or this daemon doesn’t serve it.');
    await expect(prd13.getByTestId('pr-status')).toHaveCount(0);
    await expect(prd13).not.toContainText('PR Twelve Alpha');

    // Switch to PR #14: renders only PR #14, zero PR #12 bleed.
    await page.evaluate((rid) => { location.hash = `#/git/${rid}/pr/14`; }, repoId);
    const prd14 = page.locator('.prd[data-pr="14"]');
    await expect(prd14).toBeVisible({ timeout: 20_000 });
    await expect(prd14).toContainText('PR Fourteen Beta');
    await expect(prd14).toContainText('Beta body for PR #14.');
    await expect(prd14).not.toContainText('PR Twelve Alpha');

    // If a refresh on PR #14 ever returns a mismatched PR number payload, refuse to render the wrong PR.
    responses[14] = { status: 200, json: pr12 };
    await prd14.getByRole('button', { name: 'More pull request actions', exact: true }).click();
    await page.getByRole('menuitem', { name: 'Refresh', exact: true }).click();
    await expect(prd14.getByTestId('load-error')).toBeVisible();
    await expect(prd14.getByTestId('pr-status')).toHaveCount(0);
    await expect(prd14).not.toContainText('PR Twelve Alpha');

    // Explicit Retry recovers PR #14 cleanly.
    responses[14] = { status: 200, json: pr14 };
    await prd14.getByTestId('load-error').getByRole('button', { name: 'Retry', exact: true }).click();
    await expect(prd14).toContainText('PR Fourteen Beta');
    await expect(prd14.getByTestId('pr-status')).toContainText('Waiting for review');
    await expectNoHorizontalOverflow(page);
    await taskEvidence(page, 'pr-switch-recovered');

    expect(writes).toEqual([]);
    expect(errors, errors.join('\n')).toEqual([]);
  } finally {
    slow13.release();
  }
});
