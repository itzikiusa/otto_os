// Workflow recording (modules/workflows/recording): the allowlist keeps only
// typed identifiers, paused stretches and repeats are dropped, a stored draft
// is re-validated, and the draft drops navigation, parameterizes the build,
// gates every outward action behind a Human Approval and previews without
// sending anything.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  actionOf, appendAction, buildOpenOf, draftKey, navigateOf, receiptActionOf, storedOf, within, MAX_ACTIONS,
  type RecordedAction,
} from '../src/modules/workflows/recording/recordingModel.ts';
import { buildNumberProblem, createBody, draftFrom, graphFrom, preview, problems } from '../src/modules/workflows/recording/recordingDraft.ts';

const at = 1_700_000_000_000;

test('allowlist: unknown kinds, raw input and extra fields never pass', () => {
  assert.equal(actionOf({ kind: 'keystroke', key: 'a', at }), null);
  assert.equal(actionOf({ kind: 'input', value: 'hunter2', at }), null);
  assert.equal(actionOf({ kind: 'build.open', controller: 'c1', job: 'app', number: 5 }), null, 'needs a time');
  const a = actionOf({ kind: 'build.open', controller: 'c1', job: 'folder/app', number: 5, at, log: 'secret token', params: { PASSWORD: 'x' } });
  assert.deepEqual(a, { kind: 'build.open', controller: 'c1', job: 'folder/app', number: 5, at });
  for (const job of ['https://ci/x', '../etc', 'a//b', '/abs', 'a?b=1', 'user@host', 'a/', '']) {
    assert.equal(actionOf({ kind: 'build.open', controller: 'c1', job, number: 5, at }), null, job);
  }
  assert.equal(actionOf({ kind: 'build.open', controller: 'c 1', job: 'app', number: 5, at }), null);
  assert.equal(actionOf({ kind: 'build.open', controller: 'c1', job: 'app', number: 0, at }), null);
  assert.equal(actionOf({ kind: 'jira.comment', issue: 'PAY-1', body: 'private', at })?.kind, 'jira.comment');
  assert.equal(JSON.stringify(actionOf({ kind: 'jira.comment', issue: 'PAY-1', body: 'private', at })).includes('private'), false);
  assert.equal(actionOf({ kind: 'jira.comment', issue: 'not a key', at }), null);
});

test('navigation keeps the module name only, never an id after it', () => {
  assert.deepEqual(navigateOf(['git', '01HREPO', 'pr', '7'], at), { kind: 'navigate', module: 'git', at });
  assert.deepEqual(navigateOf(['ci?tab=1'], at), { kind: 'navigate', module: 'ci', at });
  assert.deepEqual(navigateOf(['s', 'token'], at), { kind: 'navigate', module: 's', at });
  assert.equal(navigateOf(['Bad Module!'], at), null);
  assert.equal(navigateOf([], at), null);
});

test('build reader and receipts map to typed actions; refused/unsent sends are not actions', () => {
  assert.deepEqual(buildOpenOf({ controller: 'kitchen', job: 'menu', number: 5 }, at), { kind: 'build.open', controller: 'kitchen', job: 'menu', number: 5, at });
  assert.equal(buildOpenOf(null, at), null);
  assert.deepEqual(receiptActionOf({ target: { kind: 'build', controller: 'kitchen', job: 'menu' }, at, state: 'accepted' }),
    { kind: 'build.queue', controller: 'kitchen', job: 'menu', at });
  assert.deepEqual(receiptActionOf({ target: { kind: 'changes', repo: 'r1', number: 3 }, at, state: 'unknown' }),
    { kind: 'pr.review', verdict: 'changes', repo: 'r1', number: 3, at });
  assert.equal(receiptActionOf({ target: { kind: 'workflow', workflow: 'w1' }, at, state: 'refused' }), null);
  assert.equal(receiptActionOf({ target: { kind: 'workflow', workflow: 'w1' }, at, state: 'unsent' }), null);
  assert.equal(receiptActionOf({ target: { kind: 'mystery' }, at, state: 'accepted' }), null);
});

test('repeats collapse, the recording is bounded, paused stretches are outside', () => {
  const a = buildOpenOf({ controller: 'k', job: 'menu', number: 5 }, at)!;
  let list = appendAction([], a);
  assert.equal(appendAction(list, { ...a, at: at + 5 }), list, 'same build again is not a new action');
  list = appendAction(list, navigateOf(['git'], at + 6));
  assert.equal(list.length, 2);
  assert.equal(appendAction(list, null), list);
  const full = Array.from({ length: MAX_ACTIONS }, (_, i) => navigateOf([i % 2 ? 'git' : 'ci'], at + i)!);
  assert.equal(appendAction(full, a), full);
  const windows: [number, number | null][] = [[100, 200], [300, null]];
  assert.equal(within(windows, 150), true);
  assert.equal(within(windows, 250), false, 'paused');
  assert.equal(within(windows, 99), false, 'before opt-in');
  assert.equal(within(windows, 10_000), true);
});

test('stored drafts are re-validated and scoped per user and workspace', () => {
  assert.notEqual(draftKey('u1', 'w1'), draftKey('u1', 'w2'));
  assert.notEqual(draftKey('u1', 'w1'), draftKey('u2', 'w1'));
  assert.equal(storedOf(null), null);
  assert.equal(storedOf('{'), null);
  assert.equal(storedOf(JSON.stringify({ v: 2, recordedAt: at, actions: [] })), null);
  const s = storedOf(JSON.stringify({ v: 1, recordedAt: at, actions: [{ kind: 'keystroke', at }, { kind: 'build.open', controller: 'k', job: 'menu', number: 5, at, log: 'x' }] }));
  assert.deepEqual(s?.actions, [{ kind: 'build.open', controller: 'k', job: 'menu', number: 5, at }]);
  assert.equal(storedOf(JSON.stringify({ v: 1, recordedAt: at, actions: [{ kind: 'keystroke', at }] })), null, 'nothing left = no draft');
});

const failedBuild: RecordedAction[] = [
  { kind: 'navigate', module: 'ci', at },
  { kind: 'build.open', controller: 'kitchen', job: 'menu', number: 5, at: at + 1 },
  { kind: 'navigate', module: 'git', at: at + 2 },
  { kind: 'build.open', controller: 'kitchen', job: 'menu', number: 5, at: at + 3 },
  { kind: 'build.queue', controller: 'kitchen', job: 'menu', at: at + 4 },
];

test('failed build → draft: navigation removed, build is a parameter, outward action gated', () => {
  const d = draftFrom(failedBuild);
  assert.deepEqual(d.params, [{ key: 'build', label: 'Build number · menu', recorded: 5, controller: 'kitchen', job: 'menu' }]);
  assert.deepEqual(d.steps.map((s) => s.kind), ['investigate', 'manual']);
  assert.equal(d.removed.length, 3, 'two page visits and the repeated open');
  assert.equal(d.unsupported.length, 1);
  assert.match(d.unsupported[0], /Queue a Jenkins build of menu/);
  assert.ok(d.permissions.some((p) => p.includes('Read Jenkins builds on controller kitchen')));
  assert.ok(d.permissions.some((p) => p.includes('Queue Jenkins builds') && p.includes('approve')));
});

test('a second build id replaces the first in preview and graph; replay stops for approval', () => {
  const d = draftFrom(failedBuild);
  const edits = { values: { build: '4' } };
  const lines = preview(d, edits);
  assert.match(lines[0].text, /#4 of menu/);
  assert.equal(lines.some((l) => l.text.includes('#5')), false);
  assert.deepEqual(lines.map((l) => l.stop), [false, true, false]);
  const g = graphFrom(d, edits);
  assert.deepEqual(g.nodes.map((n) => n.kind), ['manual_trigger', 'agent_prompt', 'human_approval', 'log']);
  const trigger = g.nodes[0].params as { inputs: { key: string; required: boolean; hint: string }[] };
  assert.deepEqual(trigger.inputs.map((i) => [i.key, i.required]), [['build', true]]);
  assert.match(trigger.inputs[0].hint, /Recorded: #5 · reviewed: #4/);
  // Chain order: the approval sits before the manual note on every path.
  assert.deepEqual(g.edges.map((e) => [e.source, e.target]), [['trigger', 's1'], ['s1', 's2-approve'], ['s2-approve', 's2-manual']]);
  const prompt = (g.nodes[1].params as { prompt: string }).prompt;
  assert.match(prompt, /run input field "build"/);
  assert.match(prompt, /never rebuild/i);
});

test('excluding, conditions and problems', () => {
  const d = draftFrom(failedBuild);
  assert.deepEqual(problems(d), []);
  assert.equal(buildNumberProblem(''), 'Enter a build number');
  assert.equal(buildNumberProblem('4a'), 'Use a build number like 42');
  assert.equal(buildNumberProblem(' 12 '), null);
  assert.match(problems(d, { values: { build: 'x' } })[0], /Use a build number/);
  assert.deepEqual(problems(d, { excluded: new Set(['s1', 's2']) }), ['Keep at least one step']);
  assert.deepEqual(problems(d, { name: '  ' }), ['Name the workflow']);
  const g = graphFrom(d, { excluded: new Set(['s2']), conditions: { s1: 'input.build != ""' } });
  assert.deepEqual(g.nodes.map((n) => n.id), ['trigger', 's1']);
  assert.equal(g.edges[0].condition, 'input.build != ""');
  const body = createBody(d, { excluded: new Set(['s1']) });
  assert.equal(body.name, 'Investigate menu build');
  assert.deepEqual((body.graph.nodes[0].params as { inputs: unknown[] }).inputs, [], 'an unused build is not asked for');
});

test('distinct builds become distinct parameters; nothing outward without a gate', () => {
  const d = draftFrom([
    { kind: 'build.open', controller: 'k', job: 'menu', number: 5, at },
    { kind: 'build.open', controller: 'k', job: 'menu', number: 7, at: at + 1 },
    { kind: 'pr.review', verdict: 'approve', repo: 'r1', number: 2, at: at + 2 },
    { kind: 'jira.comment', issue: 'PAY-9', at: at + 3 },
    { kind: 'workflow.start', workflow: 'wf1', at: at + 4 },
  ]);
  assert.deepEqual(d.params.map((p) => p.key), ['build', 'build_2']);
  const g = graphFrom(d);
  const kinds = g.nodes.map((n) => n.kind);
  const gates = kinds.filter((k) => k === 'human_approval').length;
  assert.equal(gates, 3);
  for (const e of g.edges) {
    const target = g.nodes.find((n) => n.id === e.target)!;
    if (target.kind === 'log') assert.equal(g.nodes.find((n) => n.id === e.source)!.kind, 'human_approval');
  }
  assert.equal(JSON.stringify(g).includes('PAY-9'), true);
});
