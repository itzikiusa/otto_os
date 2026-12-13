// One reproducible review spanning Threads → IDE → Git → Usage. Files,
// workspaces and Git's index are real and disposable. No provider, forge,
// cloud DB, credentials, commits or remote are needed.
import { expect, type Page } from '@playwright/test';
import { execFileSync } from 'node:child_process';
import { realpathSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { apiCtx, tempDir } from './seed';
import { ITEMS, mockThread, TURNS } from './threadsReadingFixture';
import { routeUsage, usageSummary } from './usage-page-fixture';

export async function offlineReview(page: Page) {
  const { ctx, base } = await apiCtx();
  const root = realpathSync(tempDir('otto-offline-review-'));
  const file = 'retry.txt';
  const text = 'Retry queued edits when the network returns';
  const title = 'Sync offline edits on reconnect';
  const path = join(root, file);
  const git = (...args: string[]) => execFileSync('git', ['-C', root, '-c', 'core.hooksPath=/dev/null', ...args]);
  git('init', '-q', '-b', 'retry');
  writeFileSync(path, text + '\n');
  git('add', '--', file);
  const create = async (route: string, data: Record<string, unknown>): Promise<string> => {
    const response = await ctx.post(base + '/api/v1' + route, { data });
    expect(response.ok(), await response.text()).toBeTruthy();
    return (await response.json()).id;
  };
  let workspace: string;
  let repo: string;
  try {
    workspace = await create('/workspaces', { name: 'Offline review', root_path: root });
    repo = await create('/workspaces/' + workspace + '/repos', { name: 'Review project', path: root });
  } finally { await ctx.dispose(); }
  const thread = 'review-' + workspace;
  const pr = {
    number: 7, title, state: 'open', author: 'reviewer', source_branch: 'retry', target_branch: 'main',
    url: 'https://example.invalid/review/pull/7', updated_at: new Date().toISOString(), draft: false, head_sha: '7'.repeat(40),
    description_md: 'Apply the change in ' + file, approved_by: [], reviewers: [], mergeable: true, comments: [],
  };
  await page.addInitScript(() => {
    localStorage.setItem('otto_git_auto_fetch', JSON.stringify({ enabled: false }));
    localStorage.setItem('otto_firstrun_dismissed', '1');
  });
  await mockThread(page, workspace, thread, [ITEMS[0], { ...ITEMS.at(-1), text: 'Review `' + file + '` for PR #7.' }], TURNS, root);
  // Only the UI sees forge metadata. Git itself never has a remote.
  for (const path of ['/git/repos', '/workspaces/' + workspace + '/repos']) {
    await page.route('**/api/v1' + path, async (route) => {
      const response = await route.fetch();
      const rows = await response.json();
      await route.fulfill({ json: rows.map((row: { id: string }) => row.id !== repo ? row
        : { ...row, forge: 'github', remote_url: 'https://example.invalid/review.git' }) });
    });
  }
  await page.route('**/api/v1/repos/' + repo + '/prs**', (route) => {
    const suffix = new URL(route.request().url()).pathname.split('/prs')[1];
    if (suffix === '/7/checks') return route.fulfill({ json: {
      checks: [], ci: { total: 0, passed: 0, failed: 0, state: 'none', url: null },
    } });
    if (suffix === '/7/diff') return route.fulfill({ json: { files: [{
      path: file, old_path: null, is_binary: false, status: 'added', added: 1, deleted: 0,
      hunks: [{ header: '@@ -0,0 +1 @@', lines: [{ origin: 'add', content: text, old_line: null, new_line: 1 }] }],
    }] } });
    if (suffix === '/7/readiness') return route.fulfill({ json: {
      ci_status: 'none', approvals: 0, mergeable: true, conflicts: false, review: null,
      unpushed: null, branch_freshness: 'unknown',
    } });
    return route.fulfill({ json: suffix === '/7' ? pr : suffix === ''
      ? { items: [pr], page: 1, per_page: 30, has_more: false } : [] });
  });
  const approval = {
    id: 'approval-' + thread, workspace_id: workspace, kind: 'tool_call', server_id: null, server_name: 'otto',
    tool: 'otto.create_pr', title: 'Review project', detail: 'Review the change in ' + file,
    args_redacted_json: JSON.stringify({ repo_id: repo, head: pr.source_branch, base: pr.target_branch, title }),
    risk_label: 'dangerous', status: 'pending', requested_by: 'reviewer', requested_by_kind: 'mcp_server',
    requested_by_session_id: thread, created_at: new Date().toISOString(),
    decided_by: null, decision_note: null, decided_at: null, consumed_at: null, expires_at: null,
  };
  await page.route('**/api/v1/mcp/approvals?*', (r) => r.fulfill({ json: [approval] }));
  await routeUsage(page);
  const day = usageSummary(1).daily[0].day;
  const totals = { events: 2, input_tokens: 24000, output_tokens: 6000, cache_read_tokens: 10000,
    cache_write_tokens: 0, total_tokens: 40000, cost_usd: 2.75 };
  const model = { ...totals, provider: 'claude', model: 'claude-opus-5-5' };
  const cost = { ...model, session_id: thread, workspace_id: workspace, workspace_name: 'Offline review',
    title, kind: 'agent', account_label: null, fallback_priced: false, last_active: day + ' 00:00:00.000' };
  await page.route('**/api/v1/usage/summary**', (r) => r.fulfill({ json: {
    days: 1, scope: 'all', total_events: totals.events, total_input_tokens: totals.input_tokens,
    total_output_tokens: totals.output_tokens, total_cache_read_tokens: totals.cache_read_tokens,
    total_cache_write_tokens: totals.cache_write_tokens, total_tokens: totals.total_tokens,
    total_cost_usd: totals.cost_usd, providers: [{ ...totals, provider: model.provider }],
    daily: [{ ...totals, day }], models: [model], daily_models: [{ ...model, day }],
    by_kind: [{ ...totals, feature: cost.kind, sessions: 1 }], sessions: [cost], session_count: 1,
  } }));
  return { workspace, repo, root, file, text, path, thread, pr, approval, cost };
}

export async function navigate(page: Page, route: string): Promise<void> {
  await page.evaluate((path) => { location.hash = '#/' + path; }, route);
}
