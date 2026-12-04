import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { loadSource } from './sourceHarness.ts';

// Thread Flows (v0.7.7): semantic status maps, shortcut matching, the live
// event patcher + store (zero polling; resync refetches), preset helpers, and
// IDE's GA label.

const plural = loadSource(new URL('../src/lib/plural.ts', import.meta.url), {});
const model = loadSource(new URL('../src/modules/threads/flows/flowModel.ts', import.meta.url), { '../../../lib/plural': plural });

const plainOf = <V>(v: V): V => JSON.parse(JSON.stringify(v)); // vm-realm objects → this realm
const ROLE = { provider: null, model: null, effort: null };
function config(extra: Record<string, unknown> = {}) {
  return {
    steps: [
      { key: 'plan', title: 'Plan', kind: 'plan', enabled: true, skippable: true, delegate_to_ai: false, multi_model: false, budget_secs: 600, description: '' },
      { key: 'implement', title: 'Implement', kind: 'implement', enabled: true, skippable: false, delegate_to_ai: false, multi_model: false, budget_secs: 600, description: '' },
      { key: 'full_review', title: 'Review', kind: 'full_review', enabled: false, skippable: true, delegate_to_ai: false, multi_model: false, budget_secs: 600, description: '' },
    ],
    roles: Object.fromEntries(['planner', 'plan_reviewer', 'implementer', 'task_reviewer', 'lens_reviewer', 'skeptic', 'fixer', 'summarizer'].map((r) => [r, ROLE])),
    extra_planners: [],
    review_lenses: ['correctness'],
    max_parallel_agents: 3,
    max_worktrees: 3,
    session_mode: 'new',
    review_fix_iterations: 2,
    delegate_questions_to_ai: false,
    require_build_gate_before_review: true,
    delta_only_rereviews: true,
    shared_context_digest: true,
    enforce_skill_evals: true,
    use_heavy_lock: true,
    default_step_budget_secs: 600,
    max_total_tokens: null,
    min_free_disk_gb: 20,
    max_ram_percent: 92,
    read_only: false,
    capture_before_after: false,
    skills: [],
    instructions: '',
    ...extra,
  };
}
function preset(id: string, shortcut: string | null, extra: Record<string, unknown> = {}) {
  return { id, workspace_id: null, name: id, description: '', category: 'feature', icon: 'sparkle', shortcut, builtin: true, config: config(), created_at: 't', updated_at: 't', ...extra };
}
function snapshot(runId = 'run1', sid: string | null = 'sess1') {
  return {
    run: { id: runId, workspace_id: 'ws1', root_session_id: sid, preset_id: 'feature-implementation', preset_name: 'Feature Implementation', title: 'Add X', prompt: 'Add X', cwd: '/r', status: 'running', current_step_id: null, current_iteration: 0, config: config(), external_links: [], skills: [], instructions: '', metrics: { tokens_in: 10 }, summary_markdown: null, comparison: null, error_message: null, created_by: 'u', created_at: '2026-12-01T00:00:00Z', updated_at: 't', finished_at: null },
    steps: [],
    tasks: [{ id: 't2', run_id: runId, seq: 2, title: 'B', description: '', owned_files: [], status: 'pending', assigned_provider: null, assigned_model: null, assigned_session_id: null, worktree_path: null, required_skills: [], skill_checks: [], review_notes: null, fix_attempts: 0, tokens_used: 0, created_at: 't', updated_at: 't' }],
    questions: [],
    findings: [],
    agents: [],
  };
}

test('task status semantics follow the spec colors', () => {
  const tone = (s: string) => model.taskMeta(s).tone;
  assert.deepEqual(
    ['pending', 'in_progress', 'needs_input', 'ready_for_review', 'in_review', 'needs_fixes', 'done', 'skipped'].map(tone),
    ['neutral', 'info', 'warning', 'accent', 'accent', 'danger', 'success', 'muted'],
  );
  assert.equal(model.taskMeta('in_review').pulse, true);
  assert.equal(model.taskMeta('brand_new').tone, 'neutral', 'an unknown status degrades to neutral');
});

test('finding and agent status semantics follow the spec colors', () => {
  const tone = (s: string) => model.findingMeta(s).tone;
  assert.deepEqual(
    ['unverified', 'verified', 'refuted', 'deduped', 'assigned', 'fixed', 'reverified'].map(tone),
    ['warning', 'danger', 'muted', 'muted', 'info', 'accent', 'success'],
  );
  assert.equal(model.agentMeta('waiting_lock').tone, 'warning');
  assert.equal(model.agentMeta('stalled').tone, 'danger');
  assert.equal(model.runMeta('cancelled').label, 'Canceled');
});

test('shortcuts: normalize, match the leading token, strip it, and refuse clashes', () => {
  const presets = [preset('feature-implementation', '/feat'), preset('performance-optimization', '/perf'), preset('mine', '/Ship-It', { builtin: false })];
  assert.equal(model.normalizeShortcut(' Feat '), '/feat');
  assert.equal(model.normalizeShortcut('alt+shift+f'), 'alt+shift+f');
  assert.equal(model.matchShortcut('/feat add login', presets)?.id, 'feature-implementation');
  assert.equal(model.matchShortcut('  /PERF', presets)?.id, 'performance-optimization');
  assert.equal(model.matchShortcut('/ship-it now', presets)?.id, 'mine', 'custom shortcuts match case-insensitively');
  assert.equal(model.matchShortcut('/feature x', presets), null, 'a longer token is not a prefix match');
  assert.equal(model.matchShortcut('please /feat', presets), null, 'only a leading token counts');
  assert.equal(model.stripShortcut('/feat  add login\nwith SSO', '/feat'), 'add login\nwith SSO');
  assert.equal(model.stripShortcut('add login', '/feat'), 'add login');
  assert.match(model.shortcutProblem('/perf', presets, 'mine'), /performance-optimization/);
  assert.equal(model.shortcutProblem('/perf', presets, 'performance-optimization'), null, 'a preset keeps its own shortcut');
  assert.match(model.shortcutProblem('/has space!', presets, null), /Use \//);
  assert.equal(model.shortcutProblem('', presets, null), null);
});

test('applyFlowEvent upserts entities into a NEW snapshot, ordered, without touching the old one', () => {
  const s = snapshot();
  const added = model.applyFlowEvent(s, { run_id: 'run1', kind: 'task', payload: { ...s.tasks[0], id: 't1', seq: 1, title: 'A', status: 'in_progress' } });
  assert.notEqual(added, s);
  assert.deepEqual(plainOf(added.tasks.map((t: { id: string }) => t.id)), ['t1', 't2'], 'tasks sort by seq');
  assert.equal(s.tasks.length, 1, 'the previous snapshot is unchanged');
  const moved = model.applyFlowEvent(added, { run_id: 'run1', kind: 'task', payload: { id: 't2', status: 'in_review' } });
  assert.equal(moved.tasks[1].status, 'in_review');
  assert.equal(moved.tasks[1].title, 'B', 'a partial row merges over the held one');
  const q = model.applyFlowEvent(s, { run_id: 'run1', kind: 'question', payload: { id: 'q1', question: 'Which DB?', status: 'open' } });
  assert.equal(q.questions.length, 1);
  const f = model.applyFlowEvent(s, { run_id: 'run1', kind: 'finding', payload: { id: 'f1', status: 'verified' } });
  assert.equal(f.findings[0].status, 'verified');
});

test('applyFlowEvent merges run / metrics / summary, ignores other runs and asks for a refetch on a bad payload', () => {
  const s = snapshot();
  assert.equal(model.applyFlowEvent(s, { run_id: 'run1', kind: 'run', payload: { status: 'paused' } }).run.status, 'paused');
  const m = model.applyFlowEvent(s, { run_id: 'run1', kind: 'metrics', payload: { tokens_out: 5, lock_wait_secs: 30 } }).run.metrics;
  assert.deepEqual(plainOf(m), { tokens_in: 10, tokens_out: 5, lock_wait_secs: 30 });
  const sum = model.applyFlowEvent(s, { run_id: 'run1', kind: 'summary', payload: { summary_markdown: '# Done', comparison: [{ metric: 'p99', baseline: 120, after: 80, delta: '-33%', improved: true }] } });
  assert.equal(sum.run.summary_markdown, '# Done');
  assert.equal(sum.run.comparison.length, 1);
  assert.equal(model.applyFlowEvent(s, { run_id: 'other', kind: 'run', payload: { status: 'failed' } }), s);
  assert.equal(model.applyFlowEvent(s, { run_id: 'run1', kind: 'task', payload: { status: 'done' } }), null, 'no id: refetch');
});

test('flowCounts, presetSummary and quickOverride', () => {
  const s = snapshot();
  s.tasks = [
    { ...s.tasks[0], id: 'a', status: 'done' },
    { ...s.tasks[0], id: 'b', status: 'in_review' },
    { ...s.tasks[0], id: 'c', status: 'in_progress' },
  ];
  s.questions = [{ id: 'q', status: 'open' }, { id: 'q2', status: 'answered_ai' }] as never;
  const c = model.flowCounts(s);
  assert.deepEqual({ tasks: c.tasks, done: c.done, reviewing: c.reviewing, working: c.working, open: c.openQuestions }, { tasks: 3, done: 1, reviewing: 1, working: 1, open: 1 });
  assert.equal(model.presetSummary(config()), '2 steps · 3 parallel agents · 3 worktrees · 2 review+fix rounds · new sessions');
  assert.equal(model.presetSummary(config({ read_only: true, review_fix_iterations: 0 })), '2 steps · read-only · new sessions');
  const base = config();
  assert.equal(model.quickOverride(base, { max_parallel_agents: 3, max_worktrees: 3, review_fix_iterations: 2, delegate_questions_to_ai: false }), undefined);
  assert.deepEqual(plainOf(model.quickOverride(base, { max_parallel_agents: 5, max_worktrees: 3, review_fix_iterations: 2, delegate_questions_to_ai: true })), { max_parallel_agents: 5, delegate_questions_to_ai: true });
  assert.deepEqual(plainOf(model.splitList('a, b\nhttps://x  a')), ['a', 'b', 'https://x']);
  assert.equal(model.clampInt('99', 1, 12, 3), 12);
  assert.equal(model.clampInt('x', 1, 12, 3), 3);
  const copy = model.clonePreset(preset('feature-implementation', '/feat'));
  assert.equal(copy.id, '');
  assert.equal(copy.builtin, false);
  assert.equal(copy.shortcut, null, 'a copy never steals the shortcut');
  assert.equal(model.presetIcon('repeat'), 'refresh');
  assert.equal(model.presetIcon('nope'), 'split');
});

function makeStore() {
  const handlers = new Map<string, (ev: unknown) => void>();
  const resyncs: (() => void)[] = [];
  const calls: string[] = [];
  const snaps = new Map<string, ReturnType<typeof snapshot>>();
  const api = {
    getFlowRun: async (id: string) => { calls.push(`get:${id}`); return snaps.get(id) ?? snapshot(id, id === 'run1' ? 'sess1' : `sess${id.slice(3)}`); },
    listFlowRuns: async (_ws: string, q: { session_id: string }) => { calls.push(`list:${q.session_id}`); return { runs: q.session_id === 'sess9' ? [snapshot('run9', 'sess9').run] : [] }; },
    startFlowRun: async (_ws: string, req: { preset_id: string }) => { calls.push(`start:${req.preset_id}`); return snapshot('run1', 'sess1'); },
    controlFlowRun: async (id: string, req: { action: string }) => { calls.push(`control:${req.action}`); const s = snapshot(id); s.run.status = 'paused'; return s; },
    answerFlowQuestion: async (_id: string, qid: string, req: { answer: string }) => ({ id: qid, status: 'answered_user', answer: req.answer }),
    listFlowPresets: async () => ({ presets: [preset('feature-implementation', '/feat')] }),
  };
  const mod = loadSource(new URL('../src/modules/threads/flows/threadFlowsStore.svelte.ts', import.meta.url), {
    '../../../lib/live': {
      onLive: (types: string[], fn: (ev: unknown) => void) => { for (const t of types) handlers.set(t, fn); return () => {}; },
      appLive: { onResync: (fn: () => void) => { resyncs.push(fn); return () => {}; } },
    },
    '../../../lib/loadError': { loadErrorText: (e: unknown) => String(e) },
    '../../../lib/api/thread-flows': api,
    './flowModel': model,
  });
  const emit = (ev: Record<string, unknown>) => handlers.get('thread_flow_updated')!({ type: 'thread_flow_updated', workspace_id: 'ws1', ...ev });
  return { store: mod.threadFlows, emit, resync: () => resyncs.forEach((f) => f()), calls, snaps };
}
const tick = () => new Promise((r) => setTimeout(r, 0));

test('store: a started flow is held and every WS event patches it live with zero refetches', async () => {
  const { store, emit, calls } = makeStore();
  await store.start('ws1', { preset_id: 'feature-implementation', prompt: 'Add X', cwd: '/r' });
  assert.equal(store.snapshotFor('sess1').run.id, 'run1');
  const before = store.snapshots;
  emit({ run_id: 'run1', root_session_id: 'sess1', kind: 'task', payload: { id: 't2', status: 'in_progress' } });
  emit({ run_id: 'run1', root_session_id: 'sess1', kind: 'question', payload: { id: 'q1', question: 'Which DB?', status: 'open', options: [] } });
  emit({ run_id: 'run1', root_session_id: 'sess1', kind: 'finding', payload: { id: 'f1', title: 'Leak', status: 'unverified' } });
  emit({ run_id: 'run1', root_session_id: 'sess1', kind: 'metrics', payload: { tokens_saved_estimate: 900 } });
  const s = store.snapshotFor('sess1');
  assert.equal(s.tasks[0].status, 'in_progress');
  assert.equal(s.questions[0].question, 'Which DB?');
  assert.equal(s.findings[0].status, 'unverified');
  assert.equal(s.run.metrics.tokens_saved_estimate, 900);
  assert.notEqual(store.snapshots, before, 'the raw state is replaced, never mutated in place');
  assert.deepEqual(calls, ['start:feature-implementation'], 'no polling, no refetch');
});

test('store: an unappliable event and a socket resync refetch the snapshot', async () => {
  const { store, emit, resync, calls } = makeStore();
  await store.start('ws1', { preset_id: 'feature-implementation', prompt: 'Add X', cwd: '/r' });
  emit({ run_id: 'run1', kind: 'task', payload: { status: 'done' } });
  await tick();
  assert.ok(calls.includes('get:run1'), 'a payload with no id refetches');
  calls.length = 0;
  resync();
  await tick();
  assert.deepEqual(calls, ['get:run1'], 'resync refetches every held run');
});

test('store: a thread finds its latest run once, and events for an unseen run of a watched thread load it', async () => {
  const { store, emit, calls } = makeStore();
  await store.ensureForSession('ws1', 'sess9');
  await store.ensureForSession('ws1', 'sess9');
  assert.equal(calls.filter((c) => c === 'list:sess9').length, 1, 'looked up once');
  assert.equal(store.snapshotFor('sess9').run.id, 'run9');
  await store.ensureForSession('ws1', 'sess5');
  emit({ run_id: 'run5', root_session_id: 'sess5', kind: 'run', payload: { status: 'running' } });
  emit({ run_id: 'runX', root_session_id: 'elsewhere', kind: 'run', payload: { status: 'running' } });
  await tick();
  assert.ok(calls.includes('get:run5'));
  assert.ok(!calls.includes('get:runX'), 'a run of a thread nobody shows is not fetched');
});

test('store: control and answer apply the server response', async () => {
  const { store } = makeStore();
  await store.start('ws1', { preset_id: 'feature-implementation', prompt: 'Add X', cwd: '/r' });
  await store.control('run1', 'pause');
  assert.equal(store.snapshotFor('sess1').run.status, 'paused');
  await store.answer('run1', 'q1', 'Postgres');
  assert.equal(store.snapshotFor('sess1').questions[0].answer, 'Postgres');
  await store.loadPresets('ws1');
  assert.equal(store.presets[0].shortcut, '/feat');
});

test('IDE is GA: no "(Beta)" in its user-facing labels', () => {
  const read = (p: string) => readFileSync(new URL(p, import.meta.url), 'utf8');
  for (const p of ['../src/lib/sidebar.ts', '../src/modules/ide/IdePage.svelte', '../src/lib/walkthroughs/film.json']) {
    assert.ok(!/IDE \(Beta\)/.test(read(p)), `${p} still says IDE (Beta)`);
  }
  assert.match(read('../src/lib/sidebar.ts'), /\{ id: 'ide', icon: 'ide', label: 'IDE',/);
});
