// The New work item form: what it sends, the pickers' rows and keys, the
// attachment limits, and "How it will run" in words.
import { factoryRoute } from '../src/modules/factory/factoryRoute.ts';
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { attachRefusal, configForFlow, createReq, defaultFlowId, emptyForm, formDirty, previewReq } from '../src/modules/factory/setup/newItemModel.ts';
import { flowRows, folderName, grouped, moveIndex, repoRows } from '../src/modules/factory/setup/pickerModel.ts';
import { depthNote, planFromConfig, planFromPreview } from '../src/modules/factory/setup/runPlan.ts';

const settings = { depth: 'deep', autonomy: 'hands_off', base_branch: 'develop', flow_by_kind: { feature: 'mine', bug: null, performance: null, chore: null } } as never;

test('a repository of this workspace goes by id, any other by its folder', () => {
  const here = { ...emptyForm(), request: 'Do it', repo: { id: 'r1', name: 'api', path: '/w/api', here: true } };
  assert.deepEqual(createReq(here, null, true), { kind: 'feature', depth: 'standard', autonomy: 'ask_before_ship', repo_id: 'r1', request: 'Do it', start: true });
  const other = { ...here, repo: { id: 'r2', name: 'api', path: '/other/api', here: false } };
  const body = createReq(other, null, false);
  assert.equal(body.repo_id, undefined);
  assert.equal(body.path, '/other/api');
  assert.equal(body.start, false);
});

test('workspace settings fill what the form leaves open, and a choice wins', () => {
  assert.deepEqual(previewReq(emptyForm(), settings), { kind: 'feature', depth: 'deep', autonomy: 'hands_off' }, 'the workspace’s branch is the daemon’s to add');
  const f = { ...emptyForm(), depth: 'quick' as const, base: 'main', config: { max_worktrees: 2 } };
  const r = previewReq(f, settings);
  assert.equal(r.depth, 'quick');
  assert.equal(r.base_branch, 'main');
  assert.deepEqual(r.config, { max_worktrees: 2 });
  assert.equal('request' in r, false, 'a preview never carries the request');
});

test('the default flow follows the workspace, then the kind; a deleted one falls back', () => {
  assert.equal(defaultFlowId('feature', settings, [{ id: 'mine' }]), 'mine');
  assert.equal(defaultFlowId('feature', settings, [{ id: 'feature-implementation' }]), 'feature-implementation');
  assert.equal(defaultFlowId('bug', settings, []), 'bug-hunt-fix');
});

test('another flow drops only the edits that belong to the old one', () => {
  assert.deepEqual(configForFlow({ steps: [], max_worktrees: 4 } as never), { config: { max_worktrees: 4 }, dropped: true });
  assert.deepEqual(configForFlow({ max_worktrees: 4 }), { config: { max_worktrees: 4 }, dropped: false });
  assert.equal(formDirty(emptyForm()), false);
  assert.equal(formDirty({ ...emptyForm(), config: { max_worktrees: 4 } }), true);
});

test('attachments keep to the start route’s limits', () => {
  const png = { name: 'a.png', type: 'image/png', size: 10 };
  assert.equal(attachRefusal(png, []), null);
  assert.match(attachRefusal({ ...png, name: 'a.txt', type: 'text/plain' }, [])!, /a\.txt/);
  assert.match(attachRefusal(png, Array(6).fill({ mime: 'image/png', data_base64: '' }))!, /at most 6/);
  assert.match(attachRefusal({ ...png, size: 21 * 1024 * 1024 }, [])!, /20 MB/);
});

test('repositories group by where they are, same names told apart by folder', () => {
  const repo = (name: string, path: string, source: string, extra = {}) => ({ id: null, name, path, source, workspace_name: null, last_used_at: null, ...extra });
  const rows = repoRows([repo('api', '/Users/me/disk/api', 'disk'), repo('api', '/Users/me/ws/api', 'workspace'), repo('web', '/x/web', 'other_workspace', { workspace_name: 'Shop' })] as never);
  assert.deepEqual(rows.map((r) => [r.group, r.title, r.detail, r.meta]), [
    ['This workspace', 'api', '~/ws/api', null],
    ['Other workspaces', 'web', '/x/web', 'Shop'],
    ['On this Mac', 'api', '~/disk/api', null],
  ]);
  assert.deepEqual(grouped(rows).map((g) => [g.label, g.start]), [['This workspace', 0], ['Other workspaces', 1], ['On this Mac', 2]]);
  assert.equal(folderName('/a/b/'), 'b');
});

test('own flows come first and the filter reads names and descriptions', () => {
  const p = (id: string, name: string, builtin: boolean, description = '') => ({ id, name, builtin, description, icon: 'split' });
  const list = [p('a', 'Feature', true, 'Plan and build'), p('b', 'My build', false)] as never;
  assert.deepEqual(flowRows(list).map((r) => r.id), ['b', 'a']);
  assert.deepEqual(flowRows(list, 'plan').map((r) => r.id), ['a']);
});

test('arrow keys wrap, pages stop at the ends', () => {
  assert.equal(moveIndex('ArrowDown', 2, 3), 0);
  assert.equal(moveIndex('ArrowUp', 0, 3), 2);
  assert.equal(moveIndex('PageDown', 0, 3), 2);
  assert.equal(moveIndex('a', 0, 3), null);
  assert.equal(moveIndex('ArrowDown', 0, 0), null);
});

test('How it will run: fewer agents say why, an empty budget is no limit', () => {
  const p = planFromPreview({
    config: { depth: 'standard', read_only: false }, steps: [{ key: 'plan', title: 'Plan', kind: 'plan', roles: [] }],
    team: [{ role: 'planner', label: 'Planner', provider: 'claude', provider_name: 'Claude', model: 'opus', model_label: 'Opus', effort: 'high', source: 'item' }],
    limits: { parallel_agents: 6, effective_parallel_agents: 2, worktrees: 4, review_fix_iterations: 0, verify_fix_rounds: 1, run_budget_secs: null, run_budget_tokens: 0, max_total_tokens: null, reasons: ['Threads allows 2 open agents.'] },
    warnings: ['Low disk'],
  } as never);
  const by = Object.fromEntries(p.limits.map((l) => [l.key, l]));
  assert.equal(by.max_parallel_agents.value, '2 of 6');
  assert.equal(by.max_parallel_agents.note, 'Threads allows 2 open agents.');
  assert.equal(by.max_worktrees.value, '4');
  assert.equal(by.review_fix_iterations.value, 'None');
  assert.equal(by.verify_fix_rounds.value, '1');
  assert.equal(by.run_budget_secs.value, 'No limit');
  assert.equal(by.run_budget_secs.note, 'Expected: up to 3 h');
  assert.equal(by.run_budget_tokens.value, 'No limit');
  assert.deepEqual(p.team[0], { role: 'planner', label: 'Planner', model: 'Claude · Opus', effort: 'high', source: 'item' });
});

test('a started run reads its own settings', () => {
  const c = { depth: 'quick', read_only: false, steps: [{ title: 'Plan', kind: 'plan', enabled: true }, { title: 'Build', kind: 'implement', enabled: true }, { title: 'Verify', kind: 'verify_gate', enabled: true }, { title: 'Review', kind: 'full_review', enabled: false }], roles: { planner: { provider: 'codex', model: null, effort: null }, skeptic: { provider: 'claude', model: null, effort: null } }, max_parallel_agents: 1, max_worktrees: 1, review_fix_iterations: 1, verify_fix_rounds: 1, run_budget_secs: null, run_budget_tokens: null, max_total_tokens: null } as never;
  const p = planFromConfig(c, ['roles.planner'], (a) => a?.provider ?? 'default');
  const team = Object.fromEntries(p.team.map((t) => [t.role, t]));
  assert.deepEqual(p.steps, ['Plan', 'Build', 'Verify']);
  assert.equal(team.planner.source, 'item');
  assert.equal(team.verifier.model, 'claude', 'the verifier falls back to the skeptic');
  assert.equal(team.implementer.source, '', 'who chose it is not recorded, so nothing is claimed');
  assert.equal(team.lens_reviewer, undefined, 'a role without a step does not work');
  const time = p.limits.find((l) => l.key === 'run_budget_secs')!;
  assert.deepEqual([time.value, time.note], ['No limit', 'Expected: up to 1 h']);
});

test('addresses name their view', () => {
  const at = (h: string) => factoryRoute(h.split('/'));
  assert.deepEqual(at('factory'), { view: 'work', id: '' });
  assert.deepEqual(at('factory?new=1'), { view: 'new', id: '' });
  assert.deepEqual(at('factory/new'), { view: 'new', id: '' });
  assert.deepEqual(at('factory/flows'), { view: 'flows', id: '' });
  assert.deepEqual(at('factory/flows/abc?x=1'), { view: 'flows', id: 'abc' });
  assert.deepEqual(at('factory/run/r1'), { view: 'run', id: 'r1' });
  assert.deepEqual(at('factory/run'), { view: 'work', id: '' });
  assert.deepEqual(at('factory/01ITEM'), { view: 'item', id: '01ITEM' });
});

test('when the daemon says only that some roles were picked, no role is blamed', () => {
  const c = { depth: 'quick', read_only: false, steps: [], roles: { planner: { provider: 'codex', model: null, effort: null } }, max_parallel_agents: 1, max_worktrees: 1, review_fix_iterations: 1, verify_fix_rounds: 1, run_budget_secs: null, run_budget_tokens: null, max_total_tokens: null } as never;
  assert.ok(planFromConfig(c, ['roles'], () => 'x').team.every((t) => t.source === ''));
});

test('what a depth comes to is read from the plan, never from what depths usually do', () => {
  const plan = (review: string, verify: string, agents = '1', steps = ['Plan', 'Build', 'Verify']) => ({ steps, team: [], warnings: [], limits: [
    { key: 'max_parallel_agents', label: '', value: agents }, { key: 'review_fix_iterations', label: '', value: review }, { key: 'verify_fix_rounds', label: '', value: verify },
  ] }) as never;
  assert.equal(depthNote(plan('2', '3', '4')), '3 steps · 4 agents at once · up to 2 review rounds · up to 3 verify rounds');
  assert.equal(depthNote(plan('0', '1', '1', ['Fix'])), '1 step · 1 agent at once · no review rounds · up to 1 verify round');
  assert.equal(depthNote(null), '');
});
