import { test, expect, type Page, type Route } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { expectAccessible, expectFullyInViewport, expectNoHorizontalOverflow } from './helpers';

// Factory v2 screens against mocked factory routes (the flows themselves are
// the daemon's own): the New work item page with 240 repositories, what the
// plan panel says, the flow library, the settings, the queue's positions and
// the states a real daemon rarely shows. desktop-factory-real.spec.ts drives
// the same screens with nothing mocked.
const SHOTS = process.env.OTTO_E2E_SHOTS;
const shot = async (page: Page, name: string): Promise<void> => {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}.png`, animations: 'disabled' });
};
const TS = new Date(Date.now() - 3_600_000).toISOString();

const REPOS = [
  { id: 'r-app', name: 'app', path: '/Users/dev/work/app', source: 'workspace', workspace_name: 'E2E WS', last_used_at: TS },
  { id: 'r-api', name: 'api', path: '/Users/dev/clients/north/api', source: 'other_workspace', workspace_name: 'North', last_used_at: TS },
  { id: 'r-api2', name: 'api', path: '/Users/dev/clients/south/api', source: 'other_workspace', workspace_name: 'South', last_used_at: null },
  ...Array.from({ length: 237 }, (_, i) => ({ id: null, name: `service-${String(i).padStart(3, '0')}`, path: `/Users/dev/code/a-rather-long-team-folder-name/services/service-${String(i).padStart(3, '0')}`, source: 'disk', workspace_name: null, last_used_at: null })),
];
const SETTINGS = {
  max_running_items: 3, auto_start: true, flow_by_kind: { feature: null, bug: null, performance: null, chore: null }, depth: 'standard', autonomy: 'ask_before_ship', base_branch: null,
  roles: { planner: null, scanner: null, collector: null, plan_reviewer: null, implementer: null, task_reviewer: null, lens_reviewer: null, skeptic: null, fixer: null, summarizer: null, verifier: null },
  max_parallel_agents: null, run_budget_secs: null, run_budget_tokens: null, scan_roots: ['/Users/dev/code'],
};
const LIMITS = { max_linked_open: 12, open_agents: 4, heavy_slots: 1, free_disk_gb: 212.4, ram_percent: 61.2, min_free_disk_gb: 10, running_items: 3, max_running_items: 3, queued_items: 2 };
const TEAM = [
  ['planner', 'Lead and planner', 'claude', 'Claude Code', 'claude-opus-5', 'Opus 5', 'high'],
  ['implementer', 'Builder', 'codex', 'Codex', 'gpt-5-codex', 'GPT-5 Codex', 'medium'],
  ['lens_reviewer', 'Reviewer', 'claude', 'Claude Code', 'claude-sonnet-5', 'Sonnet 5', null],
  ['verifier', 'Verifier', 'claude', 'Claude Code', 'claude-sonnet-5', 'Sonnet 5', null],
] as const;

const FLOW_ROLES = Object.keys(SETTINGS.roles).map((role) => ({
  role, label: role, varies: role === 'implementer',
  flows: [['Feature Implementation', 'claude', 'Claude Code', 'Opus 5'], role === 'implementer' ? ['House flow', 'codex', 'Codex', 'GPT-5 Codex'] : ['House flow', 'claude', 'Claude Code', 'Opus 5']]
    .map(([flow_name, provider, provider_name, model_label]) => ({ flow_id: flow_name, flow_name, kinds: ['feature'], provider, provider_name, model: null, model_label, effort: null })),
}));

interface Mock { created: any[]; previews: any[]; repoQueries: string[]; settingsPuts: any[]; controls: any[]; failPreview: boolean; failRepos: boolean; queued: boolean }
async function setup(page: Page): Promise<Mock> {
  const { ctx, base } = await apiCtx();
  const wid = await seedWorkspace(ctx, base);
  const presets = (await (await ctx.get(`${base}/api/v1/thread-flows/presets?workspace_id=${wid}`)).json()).presets as any[];
  await ctx.dispose();
  const m: Mock = { created: [], previews: [], repoQueries: [], settingsPuts: [], controls: [], failPreview: false, failRepos: false, queued: false };
  let settings: any = structuredClone(SETTINGS);
  const json = (r: Route, body: unknown, status = 200) => r.fulfill({ status, contentType: 'application/json', body: JSON.stringify(body) });
  const merge = (a: any, b: any): any => (b && typeof b === 'object' && !Array.isArray(b) && a && typeof a === 'object' && !Array.isArray(a) ? Object.fromEntries([...new Set([...Object.keys(a), ...Object.keys(b)])].map((k) => [k, k in b ? merge(a[k], b[k]) : a[k]])) : b);
  await page.route(/\/factory\/repos(\?.*)?$/, (r) => {
    const q = new URL(r.request().url()).searchParams.get('q') ?? '';
    m.repoQueries.push(q);
    if (m.failRepos) return json(r, { error: 'The daemon is restarting' }, 503);
    return json(r, { repos: REPOS.filter((x) => `${x.name} ${x.path}`.toLowerCase().includes(q.toLowerCase())), scanning: false, truncated: false, roots: ['/Users/dev/code'] });
  });
  await page.route(/\/api\/v1\/repos\/[^/]+\/branches(\?.*)?$/, (r) => json(r, ['main', 'develop', 'release/1.2'].map((name) => ({ name, is_current: name === 'main', upstream: null }))));
  await page.route(/\/factory\/preview$/, (r) => {
    const req = r.request().postDataJSON();
    m.previews.push(req);
    if (m.failPreview) return json(r, { error: 'The daemon is restarting' }, 503);
    const byKind: Record<string, string> = { feature: 'feature-implementation', bug: 'deep-debugging', performance: 'performance-optimization', chore: 'feature-implementation' };
    const flow = presets.find((p) => p.id === (req.flow_id ?? byKind[req.kind ?? 'feature'])) ?? presets[0];
    const config = merge(flow.config, req.config ?? {});
    const own = (role: string) => !!req.config?.roles?.[role]?.provider;
    return json(r, {
      flow: { id: flow.id, name: flow.name, icon: flow.icon, builtin: flow.builtin }, config,
      steps: config.steps.filter((s: any) => s.enabled).map((s: any) => ({ key: s.key, title: s.title, kind: s.kind, roles: [] })),
      team: TEAM.map(([role, label, provider, provider_name, model, model_label, effort]) => ({ role, label, provider, provider_name: own(role) ? req.config.roles[role].provider : provider_name, model, model_label, effort, source: own(role) ? 'item' : role === 'implementer' ? 'workspace' : 'default' })),
      limits: { parallel_agents: config.max_parallel_agents, effective_parallel_agents: Math.min(4, config.max_parallel_agents), worktrees: config.max_worktrees, review_fix_iterations: config.review_fix_iterations, verify_fix_rounds: config.verify_fix_rounds, run_budget_secs: 14400, run_budget_tokens: 8_000_000, max_total_tokens: null, reasons: config.max_parallel_agents > 4 ? ['A thread keeps at most 4 agents open'] : [] },
      starts: m.queued ? 'queued' : 'now', queue_reason: m.queued ? 'Waiting for a free slot: 3 of 3 running' : null,
      warnings: req.path?.startsWith('/tmp') ? ['This folder is not in Git: agents change your files directly, one at a time.'] : [],
    });
  });
  await page.route(/\/factory\/settings$/, (r) => {
    if (r.request().method() === 'PUT') m.settingsPuts.push((settings = r.request().postDataJSON()));
    return json(r, { settings, limits: LIMITS, flow_roles: FLOW_ROLES });
  });
  await page.route(/\/factory\/runs(\?.*)?$/, (r) => json(r, { runs: [{ run_id: 'old1', title: 'Rename the export command', flow_name: 'Feature Implementation', status: 'completed', created_at: TS, finished_at: TS, root_session_id: null }, { run_id: 'old2', title: 'Look for slow queries', flow_name: 'Performance Optimization', status: 'failed', created_at: TS, finished_at: TS, root_session_id: null }] }));
  const STAGES = ['spec', 'plan', 'build', 'verify', 'review', 'ship'];
  const item = (id: string, key: string, title: string, position: number | null, reason: string) => ({
    id, key, workspace_id: wid, title, kind: 'feature', source: { kind: 'manual', ref: null, url: null }, repo_id: 'r-app', repo_name: 'app', stage: 'spec', state: 'queued', now: '', waiting_on: null, open_gates: 0,
    stages: STAGES.map((stage) => ({ stage, status: 'pending' })), created_by: 'root', created_at: TS, updated_at: TS, finished_at: null, elapsed_secs: 0, active_secs: 0,
    cost: { usd: null, estimated: true, tokens_in: 0, tokens_out: 0, as_of: null }, pr: null, rev: 1, flow_name: 'Feature Implementation', position, queue_reason: reason,
  });
  const items = [item('q1', 'F-1', 'Add a dry run to export', 1, 'Waiting for a free slot: 3 of 3 running'), item('q2', 'F-2', 'Show the plan before it runs, with a title that goes on and on and does not fit in one row of the queue', 2, 'Waiting for 1 ahead of it'), item('q3', 'F-3', 'Not started yet', null, 'Waits until you start it')];
  const base1 = presets.find((p) => p.id === 'feature-implementation').config;
  const extras: Record<string, any> = {};
  const detail = (id: string) => ({
    ...(items.find((i) => i.id === id) ?? { ...items[0], id }), request: 'Add a dry run', depth: 'standard', autonomy: 'ask_before_ship', base_branch: 'main', branch: null, flow_run_id: null, thread_session_id: null, error: null, estimate: null,
    stage_info: STAGES.map((stage) => ({ stage, status: 'pending', started_at: null, finished_at: null, active_secs: 0, summary: null })), gates: [], criteria: [], questions: [], plan: { approach: null, risks: [], tasks: [] },
    changes: { base: null, files: [], additions: 0, deletions: 0 }, checks: [], attempts: [], findings: [], agents: [], log: [], result: null,
    flow: { id: 'feature-implementation', name: 'Feature Implementation', icon: 'sparkle', builtin: true }, config: merge(base1, extras[id]?.config ?? { max_worktrees: 2 }), config_changes: Object.keys(extras[id]?.config ?? { max_worktrees: 2 }),
    skills: [], links: ['https://example.com/ticket/1'], instructions: '', folder: null, rev: 1 + (extras[id]?.n ?? 0),
    ...(id === 'q9' ? { folder: '/tmp/notes', repo_id: null, repo_name: 'notes', base_branch: null } : {}),
  });
  await page.route(/\/workspaces\/[^/]+\/factory\/items(\?.*)?$/, (r) => {
    if (r.request().method() !== 'POST') return json(r, { items });
    m.created.push(r.request().postDataJSON());
    return json(r, detail('q1'), 201);
  });
  await page.route(/\/api\/v1\/factory\/items\/[^/?]+$/, (r) => {
    const id = r.request().url().split('/').pop()!;
    if (r.request().method() === 'PATCH') extras[id] = { ...extras[id], ...r.request().postDataJSON(), n: (extras[id]?.n ?? 0) + 1 };
    return json(r, detail(id));
  });
  await page.route(/\/api\/v1\/factory\/items\/[^/]+\/control$/, (r) => { m.controls.push([r.request().url().split('/items/')[1].split('/')[0], r.request().postDataJSON()]); return json(r, detail('q1')); });
  // The folders exist: the form looks before it asks for the plan.
  await page.route(/\/api\/v1\/fs\/stat(\?.*)?$/, (r) => json(r, { path: new URL(r.request().url()).searchParams.get('path'), exists: true, is_dir: true, is_git_repo: true }));
  page.on('pageerror', (e) => { throw e; });
  return m;
}
const openNew = async (page: Page): Promise<void> => {
  await page.goto('/#/factory/new');
  await expect(page.getByTestId('factory-team')).toBeVisible({ timeout: 20_000 });
};

test('240 repositories: groups, server search, keyboard, same names told apart, and it is remembered', async ({ page }) => {
  const m = await setup(page);
  await openNew(page);
  await expect(page.getByTestId('factory-repo')).toContainText('app');
  await page.getByTestId('factory-repo').click();
  const list = page.getByTestId('factory-repo-list');
  await expect(list).toContainText('This workspace');
  await expect(list).toContainText('Other workspaces');
  await expect(list.getByRole('option')).toHaveCount(240);
  await expectFullyInViewport(page, list);
  await shot(page, 'repos-240');
  await page.keyboard.type('api');
  await expect(list.getByRole('option')).toHaveCount(2);
  // The last list answers at once; the daemon is asked too.
  await expect.poll(() => m.repoQueries).toContain('api');
  await expect(list.getByRole('option').nth(1)).toContainText('south/api');
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('Enter');
  await expect(page.getByTestId('factory-repo')).toContainText('south/api');
  await page.getByLabel('What should change?').fill('Fix the export\nIt loses rows');
  await page.getByTestId('factory-create-hold').click();
  await expect(page).toHaveURL(/factory\/q1/);
  // Another workspace's repository goes by its folder: the daemon registers it here.
  expect(m.created[0]).toMatchObject({ request: 'Fix the export\nIt loses rows', path: '/Users/dev/clients/south/api', start: false });
  expect(m.created[0].repo_id).toBeUndefined();
  await page.goto('/#/factory/new');
  await expect(page.getByTestId('factory-repo')).toContainText('south/api');
  await expect(page.getByLabel('What should change?')).toHaveValue('');
});

test('repositories that never loaded are not called the last good load; Retry reads them', async ({ page }) => {
  const m = await setup(page);
  m.failRepos = true;
  await openNew(page);
  await page.getByTestId('factory-repo').click();
  const list = page.getByTestId('factory-repo-list');
  await expect(list.getByRole('alert')).toContainText('Couldn’t load the list', { timeout: 15_000 });
  await expect(list).not.toContainText('last good load');
  await expect(list.getByRole('option')).toHaveCount(0);
  m.failRepos = false;
  await list.getByRole('button', { name: 'Retry' }).click();
  await expect(list.getByRole('option')).toHaveCount(240);
});

test('the plan is always on screen; a customised value is marked, reset, and sent', async ({ page }) => {
  const m = await setup(page);
  await openNew(page);
  const plan = page.getByTestId('how-it-will-run');
  await expect(plan).toContainText('Opus 5');
  await expect(plan.locator('[data-role="implementer"]')).toContainText('Workspace settings');
  await expect(plan.getByTestId('factory-when')).toContainText('Starts as soon as you create it');
  await expect(plan.getByTestId('factory-limits')).toContainText('4 h');
  await page.getByTestId('factory-customize').click();
  const modal = page.getByTestId('factory-customize-modal');
  await expect(modal).toBeVisible();
  await shot(page, 'customize-models');
  await modal.getByTestId('flow-tab-limits').click();
  const agents = modal.getByTestId('field-max_parallel_agents');
  await agents.fill('7');
  await agents.blur();
  await expect(modal.getByTestId('reset-max_parallel_agents')).toBeVisible();
  await shot(page, 'customize-limits');
  await page.getByTestId('customize-done').click();
  await expect(page.getByTestId('factory-changes')).toContainText('7');
  await expect(plan.locator('[data-limit="max_parallel_agents"]')).toContainText('4 of 7');
  await expect(plan.locator('[data-limit="max_parallel_agents"]')).toContainText('at most 4 agents open');
  await page.getByLabel('What should change?').fill('x');
  await shot(page, 'new-customised');
  await page.keyboard.press('Meta+Enter');
  await expect(page).toHaveURL(/factory\/q1/);
  expect(m.created[0]).toMatchObject({ repo_id: 'r-app', config: { max_parallel_agents: 7 }, start: true });

  await openNew(page);
  await expect(page.getByTestId('factory-changes')).toHaveCount(0);
});

test('a full queue says so before Create, and a preview that fails can be retried', async ({ page }) => {
  const m = await setup(page);
  m.queued = true;
  await openNew(page);
  await expect(page.getByTestId('factory-when')).toContainText('3 of 3 running');
  await expect(page.getByTestId('factory-create')).toHaveText('Create and queue');
  m.failPreview = true;
  await page.getByTestId('factory-kind').getByRole('button', { name: 'Bug' }).click();
  await expect(page.getByTestId('how-it-will-run')).toContainText('Couldn’t refresh this.');
  m.failPreview = false;
  await page.getByTestId('how-it-will-run').getByRole('button', { name: 'Retry' }).click();
  await expect(page.getByTestId('how-it-will-run')).not.toContainText('Couldn’t refresh this.');
  await expect(page.getByTestId('factory-flow')).toContainText('Bug Hunt');
});

test('security and performance flows show their own set-up', async ({ page }) => {
  await setup(page);
  await openNew(page);
  await page.getByTestId('factory-kind').getByRole('button', { name: 'Performance' }).click();
  await expect(page.getByTestId('factory-performance')).toBeVisible();
  // One vocabulary: the flow's Behavior tab names them the same.
  await expect(page.getByTestId('factory-performance')).toContainText(/Search passes[^]*Candidates to look for[^]*Speedup goal[^]*Verify and fix rounds/);
  await shot(page, 'new-performance');
  await page.getByTestId('factory-flow').click();
  await page.getByTestId('pick-security-audit').click();
  await expect(page.getByTestId('factory-security')).toBeVisible();
  await expect(page.getByTestId('factory-performance')).toHaveCount(0);
});

test('without edit access: the plan is there to read, one reason why not, nothing to retry', async ({ page }) => {
  const m = await setup(page);
  await page.route('**/api/v1/auth/me', async (r) => { const res = await r.fetch(); const me = await res.json(); const user = { ...me.user, is_root: false }; await r.fulfill({ response: res, json: { ...me, user, real_user: user } }); });
  await page.route('**/api/v1/auth/capabilities', (r) => r.fulfill({ json: { capabilities: { agents: 'view' } } }));
  await page.goto('/#/factory/new');
  const plan = page.getByTestId('how-it-will-run');
  await expect(plan.getByTestId('factory-team')).toContainText('Builder', { timeout: 20_000 });
  await expect(plan.getByTestId('factory-limits')).toContainText('Parallel agents');
  await expect(page.getByText('that needs edit access to Agents')).toHaveCount(1);
  await expect(page.getByLabel('What should change?')).toBeDisabled();
  await expect(page.getByRole('button', { name: 'Retry' })).toHaveCount(0);
  await expect(page.getByTestId('factory-create')).toHaveCount(0);
  await expect(page.getByTestId('factory-customize')).toHaveCount(0);
  expect(m.previews).toEqual([]);
  await shot(page, '08-viewer');
});

test('skills are offered while typing; a name that is not installed is said; an account is a choice of agent', async ({ page }) => {
  await setup(page);
  await page.route('**/api/v1/library/skills', (r) => r.fulfill({ json: Array.from({ length: 60 }, (_, i) => ({ name: `skill-${i}`, description: '', body: '' })) }));
  await page.route('**/api/v1/library/provider-skills', (r) => r.fulfill({ json: [{ provider: 'claude', name: 'golang-testing', category: '', description: '' }, { provider: 'codex', name: 'golang-testing', category: '', description: '' }, { provider: 'claude', name: 'e2e-golang', category: '', description: '' }] }));
  await page.route('**/api/v1/meta', async (r) => { const res = await r.fetch(); const meta = await res.json(); await r.fulfill({ response: res, json: { ...meta, providers: ['claude', 'claude-work', 'codex', 'shell'], provider_families: { ...meta.provider_families, 'claude-work': 'claude' }, provider_account_parents: { 'claude-work': 'claude' }, tools: ['claude', 'claude-work', 'codex'].map((name) => ({ name, found: true, version: '9.9.9' })) } }); });
  await openNew(page);
  await page.locator('summary', { hasText: 'More: links' }).click();
  const skills = page.getByTestId('factory-skills');
  const box = skills.getByRole('textbox', { name: 'Skills' });
  await expect(box).toHaveAttribute('placeholder', 'Type to find a skill');
  await expect(skills.getByRole('button')).toHaveCount(0);
  await box.fill('gol');
  await expect(skills.getByRole('button')).toHaveText(['golang-testing', 'e2e-golang']);
  await expect(skills.getByRole('button', { name: 'e2e-golang' })).toBeInViewport({ ratio: 0.98 });
  await shot(page, '21-skills');
  await skills.getByRole('button', { name: 'golang-testing' }).click();
  await expect(skills.getByRole('listitem')).toHaveText(['golang-testing']);
  await box.fill('skill-');
  await expect(skills.locator('.cl-offer').getByRole('button')).toHaveCount(8);
  await box.fill('no-such-skill');
  await box.press('Enter');
  await expect(page.getByTestId('skills-missing')).toContainText('no-such-skill');
  // Accounts of an agent are choices beside it, named as what they are.
  await page.getByTestId('factory-customize').click();
  const agent = page.getByTestId('flow-role-implementer-provider');
  await expect(agent.locator('option', { hasText: 'Claude Code, account claude-work' })).toHaveCount(1);
  await agent.selectOption('claude-work');
  await shot(page, '22-account');
  await page.getByTestId('customize-done').click();
  await expect(page.getByTestId('factory-changes')).toContainText('account claude-work');
});

test('files: a picked image becomes a chip, a wrong type says why', async ({ page }) => {
  const m = await setup(page);
  await openNew(page);
  const png = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==', 'base64');
  await page.getByTestId('factory-file-input').setInputFiles([{ name: 'shot.png', mimeType: 'image/png', buffer: png }, { name: 'notes.txt', mimeType: 'text/plain', buffer: Buffer.from('x') }]);
  await expect(page.getByTestId('factory-attachments')).toContainText('shot.png');
  await expect(page.getByText(/notes\.txt/)).toBeVisible();
  await page.getByLabel('What should change?').fill('x');
  await page.getByTestId('factory-create').click();
  await expect.poll(() => m.created.length).toBe(1);
  expect(m.created[0].attachments).toHaveLength(1);
  expect(m.created[0].attachments[0]).toMatchObject({ mime: 'image/png', name: 'shot.png' });
});

test('the queue shows where each item stands, with Start now; earlier runs fold below', async ({ page }) => {
  const m = await setup(page);
  await page.goto('/#/factory');
  const row = page.getByTestId('queue-row-F-1');
  await expect(row).toContainText('1st in the queue · Waiting for a free slot: 3 of 3 running', { timeout: 20_000 });
  await expect(page.getByTestId('queue-row-F-3')).toContainText('Waits until you start it');
  await expect(page.getByTestId('queue-group-held').getByTestId('queue-row-F-3')).toContainText('On hold');
  await shot(page, 'queue');
  await page.getByTestId('queue-start-F-2').click();
  await expect.poll(() => m.controls).toEqual([['q2', { action: 'resume' }]]);
  await page.getByTestId('factory-earlier-fold').click();
  await expect(page.getByTestId('run-row-old1')).toContainText('Rename the export command');
});

test('the filter reads earlier runs too, and opens them on a match', async ({ page }) => {
  await setup(page);
  await page.goto('/#/factory');
  await expect(page.getByTestId('queue-row-F-1')).toBeVisible({ timeout: 20_000 });
  await expect(page.getByTestId('run-row-old1')).toHaveCount(0);
  await page.getByPlaceholder('Filter work items').fill('command rename');
  await expect(page.getByTestId('run-row-old1')).toBeVisible();
  await expect(page.getByTestId('run-row-old2')).toHaveCount(0);
  await expect(page.getByTestId('queue-row-F-1')).toHaveCount(0);
});

test('a viewer of the workspace can follow, and gets no control the daemon would refuse', async ({ page }) => {
  await setup(page);
  await page.route('**/api/v1/auth/me', async (r) => { const res = await r.fetch(); const me = await res.json(); const user = { ...me.user, is_root: false }; await r.fulfill({ response: res, json: { ...me, user, real_user: user } }); });
  await page.route('**/api/v1/auth/capabilities', (r) => r.fulfill({ json: { capabilities: { agents: 'edit' } } }));
  await page.route('**/api/v1/workspaces', async (r) => { const res = await r.fetch(); await r.fulfill({ response: res, json: (await res.json()).map((w: object) => ({ ...w, my_role: 'viewer' })) }); });
  await page.goto('/#/factory');
  await expect(page.getByTestId('queue-row-F-1')).toBeVisible({ timeout: 20_000 });
  await expect(page.getByTestId('factory-read-only')).toContainText('Editor role');
  await expect(page.getByRole('button', { name: 'New work item' })).toHaveCount(0);
  await expect(page.locator('[data-testid^="queue-start-"], [data-testid^="queue-run_next-"], [data-testid^="queue-queue-"]')).toHaveCount(0);
  await shot(page, 'viewer-queue');
  await page.goto('/#/factory/q1');
  await page.getByTestId('stage-row-setup').click({ timeout: 20_000 });
  await expect(page.getByTestId('item-setup')).toContainText('needs the Editor role');
  await expect(page.getByTestId('item-start')).toHaveCount(0);
  await expect(page.getByTestId('setup-flow')).toHaveCount(0);
  await expect(page.getByTestId('factory-customize')).toHaveCount(0);
  await shot(page, 'viewer-setup');
});

test('Setup of a waiting item: too few worktrees can be raised there; a folder outside Git has no base branch', async ({ page }) => {
  await setup(page);
  const patched: any[] = [];
  page.on('request', (r) => { if (r.method() === 'PATCH') patched.push(r.postDataJSON()); });
  await page.goto('/#/factory/q1');
  await page.getByTestId('stage-row-setup').click({ timeout: 20_000 });
  await expect(page.getByTestId('item-setup')).toContainText('Base branch');
  const raise = page.getByTestId('factory-raise-worktrees');
  await expect(raise).toBeVisible();
  const to = Number(/\d+/.exec(await raise.innerText())![0]);
  await raise.click();
  await expect.poll(() => patched).toEqual([{ config: { max_worktrees: to } }]);

  await page.goto('/#/factory/q9');
  await page.getByTestId('stage-row-setup').click({ timeout: 20_000 });
  await expect(page.getByTestId('setup-no-git')).toContainText('It is not in Git');
  await expect(page.getByTestId('item-setup')).not.toContainText('Base branch');
});

test('a flow whose shortcut is an old key combo says the shortcut is off, and opens where it is changed', async ({ page }) => {
  await setup(page);
  await page.route(/\/thread-flows\/presets(\?.*)?$/, async (r) => { const res = await r.fetch(); const b = await res.json(); await r.fulfill({ response: res, json: { ...b, presets: b.presets.map((p: any) => (p.id === 'feature-implementation' ? { ...p, shortcut: 'alt+shift+f' } : p)) } }); });
  await page.goto('/#/factory/flows');
  const row = page.getByTestId('flow-row-feature-implementation');
  await expect(row).toContainText('Shortcut off', { timeout: 20_000 });
  await expect(row).not.toContainText('alt+shift+f');
  await row.click();
  await expect(page.getByTestId('flow-detail')).toContainText('Key combos no longer start a flow');
});

test('an item’s Setup shows what it changed, and a reset is saved while it waits', async ({ page }) => {
  await setup(page);
  await page.goto('/#/factory/q1');
  await page.getByTestId('stage-row-setup').click({ timeout: 20_000 });
  await expect(page.getByTestId('factory-changes')).toContainText('Worktrees');
  await shot(page, 'item-setup');
  await page.getByTestId('change-reset-max_worktrees').click();
  await expect(page.getByTestId('factory-changes')).toHaveCount(0);
});

test('flow library: opens on a flow, every group edits, unsaved changes are kept track of', async ({ page }) => {
  await setup(page);
  await page.goto('/#/factory/flows');
  await expect(page.getByTestId('flow-detail')).toBeVisible({ timeout: 20_000 });
  for (const g of ['steps', 'models', 'limits', 'behavior', 'checks', 'instructions']) {
    await page.getByTestId(`flow-tab-${g}`).click();
    await shot(page, `flow-${g}`);
  }
  await page.getByTestId('flow-tab-limits').click();
  const rounds = page.getByTestId('field-review_fix_iterations');
  await rounds.fill('4');
  await rounds.blur();
  await expect(page.getByTestId('flow-save')).toBeVisible();
  await page.getByTestId('flow-discard').click();
  await expect(page.getByTestId('flow-save')).toHaveCount(0);
});

test('settings: what is in force, a saved limit, folders', async ({ page }) => {
  const m = await setup(page);
  await page.goto('/#/factory/settings');
  await expect(page.getByTestId('factory-limits-now')).toContainText('3 of 3', { timeout: 20_000 });
  await expect(page.getByTestId('settings-roots')).toContainText('~/code');
  await shot(page, 'settings');
  // The model behind each default is named; where flows differ, which runs which.
  const roles = page.locator('.fs-role');
  await expect(roles.filter({ hasText: 'the flow’s own' })).toHaveCount(0);
  await expect(page.getByTestId('settings-own-implementer')).toContainText('House flow');
  await page.getByTestId('settings-own-implementer').scrollIntoViewIfNeeded();
  await shot(page, 'settings-models');
  const f = page.getByTestId('field-max_running_items');
  await f.fill('1');
  await f.blur();
  await page.getByTestId('settings-save').click();
  await expect.poll(() => m.settingsPuts.length).toBe(1);
  expect(m.settingsPuts[0].max_running_items).toBe(1);
  await expect(page.getByTestId('settings-save')).toHaveCount(0);
});

for (const [name, hash] of [['new', 'factory/new'], ['flows', 'factory/flows/feature-implementation'], ['settings', 'factory/settings'], ['item', 'factory/q1']] as const) {
  test(`phone width and axe: ${name}`, async ({ page }) => {
    await setup(page);
    for (const scheme of ['light', 'dark'] as const) {
      await page.emulateMedia({ colorScheme: scheme });
      await page.setViewportSize({ width: 1280, height: 800 });
      await page.goto('/#/home');
      await page.goto(`/#/${hash}`);
      if (name === 'item') await page.getByTestId('stage-row-setup').click({ timeout: 20_000 });
      await expect(page.getByTestId({ new: 'factory-team', flows: 'flow-detail', settings: 'factory-settings', item: 'factory-team' }[name])).toBeVisible({ timeout: 20_000 });
      const v = await expectAccessible(page, { key: 'factory' });
      expect(v.filter((x) => x.impact === 'serious' || x.impact === 'critical').map((x) => `${x.id}: ${x.nodes.map((n) => n.target).join(' ')}`)).toEqual([]);
    }
    await page.setViewportSize({ width: 390, height: 844 });
    await expectNoHorizontalOverflow(page);
    await shot(page, `phone-${name}`);
  });
}

test('a role can run on one of your own accounts; settings everyone shares offer none', async ({ page }) => {
  const m = await setup(page);
  await page.route(/\/auth\/provider-accounts$/, (r) => r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify([{ id: 'acc-1', provider: 'claude', label: 'Team', created_at: TS }]) }));
  await page.goto('/#/factory/new');
  await page.getByLabel('What should change?').fill('Add a dry run');
  await page.getByTestId('factory-customize').click({ timeout: 20_000 });
  const role = 'flow-role-planner';
  await page.getByTestId(`${role}-provider`).selectOption('claude');
  await expect(page.getByTestId(`${role}-account`)).toHaveValue('');
  await page.getByTestId(`${role}-account`).selectOption({ label: 'Account Team' });
  await shot(page, 'customize-account');
  await page.getByTestId('customize-done').click();
  await expect.poll(() => m.previews.findLast((p) => p.config)?.config?.roles?.planner).toEqual({ provider: 'claude', model: null, effort: null, account_id: 'acc-1' });
  await page.goto('/#/factory/settings');
  await page.getByTestId('settings-role-planner-provider').selectOption('claude');
  await expect(page.getByTestId('settings-role-planner-model')).toBeVisible();
  await expect(page.getByTestId('settings-role-planner-account')).toHaveCount(0);
});

test('a flow everyone uses offers no account of yours', async ({ page }) => {
  await setup(page);
  await page.route(/\/auth\/provider-accounts$/, (r) => r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify([{ id: 'acc-1', provider: 'claude', label: 'Team', created_at: TS }]) }));
  await page.goto('/#/factory/flows');
  await page.getByTestId('flow-tab-models').click({ timeout: 20_000 });
  const role = 'flow-role-planner';
  await page.getByTestId(`${role}-provider`).selectOption('claude');
  await expect(page.getByTestId(`${role}-model`)).toBeVisible();
  await expect(page.getByTestId(`${role}-account`)).toHaveCount(0);
});
