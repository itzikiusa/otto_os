// The full Flow editor covers every field of the daemon's FlowPresetConfig,
// and "Customize" sends only what the person changed.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { applyPatch, changedPaths, configProblem, DEPTH_EXPECTED_SECS, DEPTH_FILL, defaultWords, diffConfig, durationWords, emptyWords, fieldWords, FIELD_GROUPS, FIELDS, patchFromChanges, patchPaths, ROLE_INFO, sectionsOf, withoutPath } from '../src/modules/factory/flowFields.ts';

const RUST = readFileSync(new URL('../../crates/otto-flows/src/types.rs', import.meta.url), 'utf8');
const structFields = (name: string): string[] => {
  const body = RUST.slice(RUST.indexOf(`pub struct ${name} {`));
  return [...body.slice(0, body.indexOf('\n}')).matchAll(/^ {4}pub (\w+):/gm)].map((m) => m[1]);
};

const NONE = { provider: null, model: null, effort: null };
const config = (extra: Record<string, unknown> = {}) => ({
  steps: [{ key: 'plan', title: 'Plan', kind: 'plan', enabled: true }],
  roles: { planner: NONE, implementer: { provider: 'claude', model: 'a', effort: null } },
  turn_budgets: { planner: null, builder: 1200 },
  review_lenses: ['correctness'], skills: [], checks: [], extra_planners: [],
  max_parallel_agents: 3, max_worktrees: 3, run_budget_secs: null, depth: 'standard', instructions: '',
  ...extra,
}) as never;

test('every FlowPresetConfig field of the daemon has an editor', () => {
  const fields = structFields('FlowPresetConfig');
  assert.ok(fields.length > 35, 'found the struct');
  const here = new Set(FIELDS.map((f) => f.key.split('.')[0]));
  assert.deepEqual(fields.filter((f) => !here.has(f)), []);
  assert.deepEqual([...here].filter((f) => !fields.includes(f)), []);
  assert.deepEqual(structFields('TurnBudgets').filter((f) => !FIELDS.some((x) => x.key === `turn_budgets.${f}`)), []);
  assert.deepEqual(structFields('FlowRoles').filter((f) => !ROLE_INFO.some((r) => r.role === f)), []);
});

test('every field says what it does, and sits in a group the editor shows', () => {
  for (const f of FIELDS) {
    assert.ok(f.label && f.hint.endsWith('.'), f.key);
    assert.ok(FIELD_GROUPS.some((g) => g.id === f.group), f.key);
    if (f.kind !== 'custom') assert.ok(f.section && defaultWords(f), `${f.key} has a section and a default`);
  }
  assert.deepEqual(sectionsOf('limits').map((s) => s.title), ['Parallel work', 'Rounds', 'Budgets', 'Expected time per agent turn', 'This Mac']);
});

test('the depth numbers match the daemon’s', () => {
  const presets = readFileSync(new URL('../../crates/otto-flows/src/presets.rs', import.meta.url), 'utf8');
  for (const [depth, word] of [['quick', 'Quick'], ['standard', 'Standard'], ['deep', 'Deep']] as const) {
    const from = presets.indexOf(`FlowDepth::${word} => DepthDefaults {`);
    const body = presets.slice(from, presets.indexOf('}', from + 40));
    const num = (k: string): number => {
      const raw = new RegExp(`\\b${k}: ([^,]+),`).exec(body)![1].replaceAll('_', '').replaceAll('MIN', '60');
      return raw.split('*').reduce((n, x) => n * Number(x), 1);
    };
    const d = DEPTH_FILL[depth];
    assert.equal(DEPTH_EXPECTED_SECS[depth], num('expected_secs'));
    assert.equal(d.max_checks_per_task, num('checks_per_task'));
  }
});

test('another agent for a role never keeps the first one’s account', () => {
  const own = { provider: 'codex', model: null, effort: null, account_id: 'acc-1' };
  const base = config({ roles: { planner: own, implementer: NONE } });
  const patch = diffConfig(base, config({ roles: { planner: { provider: 'claude', model: null, effort: null }, implementer: NONE } }));
  // The daemon merges a role field by field, so the account has to be taken out by name.
  assert.deepEqual(patch, { roles: { planner: { provider: 'claude', model: null, effort: null, account_id: null } } });
  assert.equal(applyPatch(base, patch).roles.planner?.account_id, null);
  assert.deepEqual(diffConfig(config({ roles: { planner: NONE } }), config({ roles: { planner: own } })), { roles: { planner: own } });
  assert.equal(fieldWords('roles.planner', base), 'codex · own account');
});

test('Customize sends only what changed, role by role, and one reset undoes one value', () => {
  const base = config();
  const edited = config({
    max_worktrees: 6,
    roles: { planner: { provider: 'codex', model: 'x', effort: 'high' }, implementer: { provider: 'claude', model: 'a' } },
    turn_budgets: { planner: null, builder: 0 },
  });
  const patch = diffConfig(base, edited);
  assert.deepEqual(patch, { max_worktrees: 6, roles: { planner: { provider: 'codex', model: 'x', effort: 'high' } }, turn_budgets: { builder: 0 } });
  assert.deepEqual(patchPaths(patch), ['roles.planner', 'max_worktrees', 'turn_budgets.builder']);
  assert.deepEqual(changedPaths(base, applyPatch(base, patch)), changedPaths(base, edited));
  const less = withoutPath(withoutPath(patch, 'roles.planner'), 'max_worktrees');
  assert.deepEqual(less, { turn_budgets: { builder: 0 } });
  assert.deepEqual(diffConfig(base, config()), {});
  // Clearing a value is a change too: null must reach the daemon.
  assert.deepEqual(diffConfig(config({ run_budget_secs: 600 }), config()), { run_budget_secs: null });
  // Lists are replaced whole.
  assert.deepEqual(diffConfig(base, config({ review_lenses: ['tests'] })), { review_lenses: ['tests'] });
});

test('values read as words, an empty budget is no limit', () => {
  assert.equal(durationWords(5400), '1 h 30 min');
  assert.equal(durationWords(90), '1.5 min');
  assert.equal(emptyWords('run_budget_secs', 'standard'), 'No limit');
  assert.equal(emptyWords('turn_budgets.plan_reviewer', 'quick'), 'Not known');
  assert.equal(fieldWords('max_checks_per_task', config({ depth: 'deep' })), '8 (Deep)');
  assert.equal(fieldWords('run_budget_secs', config({ run_budget_secs: 0 })), 'No limit');
  assert.equal(fieldWords('roles.implementer', config()), 'claude · a');
  assert.equal(fieldWords('question_auto_answer_secs', config()), 'Waits for you');
});

test('problems the daemon would refuse are said before', () => {
  assert.equal(configProblem(config()), null);
  assert.match(configProblem(config({ steps: [] }))!, /at least one step/);
  assert.match(configProblem(config({ review_lenses: ['Big Lens'] }))!, /Big Lens/);
});

test('an item’s own changes are read back from its effective settings', () => {
  const c = config({ max_worktrees: 6, turn_budgets: { planner: null, builder: 0 }, roles: { planner: { provider: 'codex', model: null, effort: null }, fixer: NONE } });
  assert.deepEqual(patchFromChanges(c, ['max_worktrees', 'roles', 'turn_budgets.builder']), { max_worktrees: 6, roles: { planner: { provider: 'codex', model: null, effort: null } }, turn_budgets: { builder: 0 } });
  assert.deepEqual(patchFromChanges(c, ['roles.planner.provider']), { roles: { planner: { provider: 'codex', model: null, effort: null } } });
  assert.deepEqual(patchFromChanges(c, []), {});
});
