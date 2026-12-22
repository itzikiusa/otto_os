import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { deferred, loadSource } from './sourceHarness.ts';
import { componentFunctions } from './componentFunctions.ts';

// Thread Flows (v0.7.7): semantic status maps, shortcut matching, the live
// event patcher + store (zero polling; resync refetches), preset helpers, and
// IDE's GA label.

const plural = loadSource(new URL('../src/lib/plural.ts', import.meta.url), {});
const model = loadSource(new URL('../src/modules/factory/flows/flowModel.ts', import.meta.url), { '../../../lib/plural': plural });
const startComposer = loadSource(new URL('../src/modules/threads/startComposer.ts', import.meta.url), {});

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
    checks: [],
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
  const shadowed = [
    preset('global-ship', '/ship', { builtin: false, workspace_id: null }),
    preset('ws-ship', '/ship', { builtin: false, workspace_id: 'ws1' }),
    preset('global-chord', 'alt+shift+s', { builtin: false, workspace_id: null }),
    preset('ws-chord', 'alt+shift+s', { builtin: false, workspace_id: 'ws1' }),
  ];
  assert.equal(model.matchShortcut('/ship now', shadowed)?.id, 'ws-ship', 'workspace slash shortcut beats earlier global preset');
  assert.equal(model.matchChord('alt+shift+s', shadowed)?.id, 'ws-chord', 'workspace chord beats earlier global preset');
  assert.equal(model.flowSlashCommands(shadowed).filter((c: { name: string }) => c.name === 'ship').length, 1, 'slash popup dedupes workspace over global');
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
  const q = model.applyFlowEvent(s, { run_id: 'run1', kind: 'question', payload: { id: 'q1', question: 'Which DB?', status: 'open', options: [] } });
  assert.equal(q.questions.length, 1);
  const f = model.applyFlowEvent(s, { run_id: 'run1', kind: 'finding', payload: { id: 'f1', title: 'Leak', severity: 'major', status: 'verified' } });
  assert.equal(f.findings[0].status, 'verified');
});

test('applyFlowEvent inserts and replaces checks in seq order', () => {
  const s = snapshot();
  const row = (id: string, seq: number, extra: Record<string, unknown> = {}) => ({
    id, run_id: 'run1', seq, title: `Check ${seq}`, detail: '', kind: 'command', priority: 'high', command: 'cargo test', how: '', expect: '',
    metric: null, source: 'plan', task_ids: [], status: 'pending', attempts: 0, rounds_allowed: 3, preexisting: false, evidence: [],
    triage: null, decision: null, created_at: '2026-12-01T00:00:00Z', updated_at: '2026-12-01T00:00:00Z', ...extra,
  });
  const one = model.applyFlowEvent(s, { run_id: 'run1', kind: 'check', payload: row('c2', 2) })!;
  const two = model.applyFlowEvent(one, { run_id: 'run1', kind: 'check', payload: row('c1', 1) })!;
  assert.deepEqual(plainOf(two.checks.map((c: { id: string }) => c.id)), ['c1', 'c2'], 'checks sort by seq');
  assert.equal(s.checks.length, 0, 'the previous snapshot is unchanged');
  const failed = model.applyFlowEvent(two, { run_id: 'run1', kind: 'check', payload: row('c2', 2, { status: 'failed', attempts: 1, updated_at: '2026-12-01T00:00:05Z' }) })!;
  assert.equal(failed.checks.length, 2, 'a known row is replaced, not appended');
  assert.equal(failed.checks[1].status, 'failed');
  assert.equal(failed.checks[1].attempts, 1);
  assert.equal(model.applyFlowEvent(failed, { run_id: 'run1', kind: 'check', payload: row('c2', 2) }), failed, 'an older row is ignored');
  assert.equal(model.applyFlowEvent(s, { run_id: 'run1', kind: 'check', payload: { id: 'c9', seq: 9, title: 'X', status: 'pending' } }), null, 'a partial new check refetches');
});

test('applyFlowEvent: a NEW row missing what the views read unguarded asks for a refetch (null)', () => {
  const s = snapshot();
  const partial = (kind: string, payload: Record<string, unknown>) => model.applyFlowEvent(s, { run_id: 'run1', kind, payload });
  assert.equal(partial('task', { id: 'tN', seq: 3, title: 'C', status: 'pending' }), null, 'a task without owned_files / required_skills / skill_checks');
  assert.equal(partial('question', { id: 'qN', question: 'Which DB?', status: 'open' }), null, 'a question without options');
  assert.equal(partial('finding', { id: 'fN', status: 'verified' }), null, 'a finding without severity / title');
  assert.equal(partial('agent', { id: 'aN', label: 'Reviewer' }), null, 'an agent without status / role');
  assert.equal(partial('task', { id: 'tN', seq: 3, title: 'C', status: 'pending', owned_files: null, required_skills: [], skill_checks: [] }), null, 'arrays must be arrays');
  // An UPDATE to a held row may be partial: it merges.
  assert.equal(partial('task', { id: 't2', status: 'done' })!.tasks[0].status, 'done');
});

test('applyFlowEvent: stale events never roll a run or an answered question backwards', () => {
  const s = snapshot();
  s.run.updated_at = '2026-12-01T00:00:10Z';
  assert.equal(model.applyFlowEvent(s, { run_id: 'run1', kind: 'run', payload: { status: 'running', updated_at: '2026-12-01T00:00:05Z' } }), s, 'an older run header is ignored');
  const done = model.applyFlowEvent(s, { run_id: 'run1', kind: 'run', payload: { status: 'completed', updated_at: '2026-12-01T00:00:20Z' } })!;
  assert.equal(done.run.status, 'completed');
  const late = model.applyFlowEvent(done, { run_id: 'run1', kind: 'run', payload: { status: 'running', title: 'Renamed' } })!;
  assert.equal(late.run.status, 'completed', 'a finished run stays finished');
  assert.equal(late.run.title, 'Renamed', 'its other fields still update');
  const failed = { ...s, run: { ...s.run, status: 'failed' } };
  assert.equal(model.applyFlowEvent(failed, { run_id: 'run1', kind: 'run', payload: { status: 'running', updated_at: '2026-12-01T00:00:30Z' } })!.run.status, 'running', 'Continue resumes a failed run');
  const asked = model.applyFlowEvent(s, { run_id: 'run1', kind: 'question', payload: { id: 'q1', question: 'Which DB?', status: 'open', options: [] } })!;
  const answered = model.applyFlowEvent(asked, { run_id: 'run1', kind: 'question', payload: { id: 'q1', status: 'answered_user', answer: 'Postgres' } })!;
  assert.equal(model.applyFlowEvent(answered, { run_id: 'run1', kind: 'question', payload: { id: 'q1', status: 'open' } }), answered, 'an answered question never reopens');
  const t = { ...s, tasks: [{ ...s.tasks[0], updated_at: '2026-12-01T00:00:10Z', status: 'done' }] };
  assert.equal(model.applyFlowEvent(t, { run_id: 'run1', kind: 'task', payload: { id: 't2', status: 'in_progress', updated_at: '2026-12-01T00:00:01Z' } }), t, 'an older task row is ignored');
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
  assert.equal(model.presetSummary(config({ read_only: true, review_fix_iterations: 0 })), '2 steps · read-only · 3 parallel agents · new sessions');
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
  assert.equal(model.presetIcon('swap'), 'swap', '/port keeps its own icon');
  assert.equal(model.checkSource('record'), 'Record Behaviour step');
  assert.equal(model.checkSource('skill:tdd'), 'skill:tdd');
});

function makeStore(overrides: Record<string, unknown> = {}, rows: Record<string, { meta?: Record<string, unknown> }> = {}) {
  const handlers = new Map<string, (ev: unknown) => void>();
  const resyncs: (() => void)[] = [];
  const calls: string[] = [];
  const synced: string[] = [];
  const { flowRunState } = loadSource(new URL('../src/modules/factory/flows/flowRunState.svelte.ts', import.meta.url), {});
  const sync = flowRunState.sync.bind(flowRunState);
  flowRunState.sync = (sid: string, ref: { runId: string; status: string }, live?: boolean) => {
    synced.push(`${sid}=${ref.runId}:${ref.status}`);
    sync(sid, ref, live);
  };
  const snaps = new Map<string, ReturnType<typeof snapshot>>();
  const api = {
    getFlowRun: async (id: string) => { calls.push(`get:${id}`); return snaps.get(id) ?? snapshot(id, id === 'run1' ? 'sess1' : `sess${id.slice(3)}`); },
    listFlowRuns: async (_ws: string, q: { session_id: string }) => { calls.push(`list:${q.session_id}`); return { runs: q.session_id === 'sess9' ? [snapshot('run9', 'sess9').run] : [] }; },
    startFlowRun: async (_ws: string, req: { preset_id: string }) => { calls.push(`start:${req.preset_id}`); return snapshot('run1', 'sess1'); },
    controlFlowRun: async (id: string, req: { action: string }) => { calls.push(`control:${req.action}`); const s = snapshot(id); s.run.status = 'paused'; return s; },
    answerFlowQuestion: async (_id: string, qid: string, req: { answer: string }) => ({ id: qid, question: 'Which DB?', options: [], status: 'answered_user', answer: req.answer }),
    listFlowPresets: async () => ({ presets: [preset('feature-implementation', '/feat')] }),
    ...overrides,
  };
  const mod = loadSource(new URL('../src/modules/factory/flows/threadFlowsStore.svelte.ts', import.meta.url), {
    '../../../lib/live': {
      onLive: (types: string[], fn: (ev: unknown) => void) => { for (const t of types) handlers.set(t, fn); return () => {}; },
      appLive: { onResync: (fn: () => void) => { resyncs.push(fn); return () => {}; } },
    },
    '../../../lib/loadError': { loadErrorText: (e: unknown) => String(e) },
    '../../../lib/api/thread-flows': api,
    '../../threads/runtime/runtimeThreads.svelte': { runtimeThreads: { get: (id: string) => rows[id] ?? null } },
    './flowModel': model,
    './flowRunState.svelte': { flowRunState },
  });
  const emit = (ev: Record<string, unknown>) => handlers.get('thread_flow_updated')!({ type: 'thread_flow_updated', workspace_id: 'ws1', ...ev });
  return { store: mod.threadFlows, flowRunState, emit, resync: () => resyncs.forEach((f) => f()), calls, snaps, synced };
}
const tick = () => new Promise((r) => setTimeout(r, 0));

test('store: a run event received during seeding wins over the in-flight list', async () => {
  const list = deferred<{ runs: ReturnType<typeof snapshot>['run'][] }>();
  const { store, flowRunState, emit } = makeStore({ listFlowRuns: () => list.promise });
  // Even a repeated run event outranks the in-flight seed, including legacy
  // events with no revision timestamp.
  const live = { run_id: 'run1', root_session_id: 'sess1', kind: 'run', payload: { status: 'waiting_input' } };
  store.onEvent(live);
  const seeding = store.seedActiveRuns('ws1');
  emit(live);
  list.resolve({ runs: [snapshot().run] });
  await seeding;
  assert.equal(flowRunState.forSession('sess1').status, 'waiting_input');
});

test('store: a late run status cannot move the sidebar mirror backward', async () => {
  const { store, flowRunState, emit } = makeStore();
  await store.seedActiveRuns('ws1');
  const run = { run_id: 'run1', root_session_id: 'sess1', kind: 'run' };
  emit({ ...run, payload: { status: 'waiting_input', updated_at: '2026-12-01T00:00:00.150Z' } });
  emit({ ...run, payload: { status: 'running', updated_at: '2026-12-01T00:00:00Z' } });
  assert.equal(flowRunState.forSession('sess1').status, 'waiting_input');
});

test('store: the newest run owns a thread status even when the older run updates later', async () => {
  const { store, flowRunState, emit } = makeStore();
  await store.seedActiveRuns('ws1');
  const older = { status: 'completed', created_at: '2026-12-01T00:00:00Z', updated_at: '2026-12-01T00:03:00Z' };
  const newer = { status: 'running', created_at: '2026-12-01T00:01:00Z', updated_at: '2026-12-01T00:02:00Z' };
  const event = { root_session_id: 'sess1', kind: 'run' };
  emit({ ...event, run_id: 'old', payload: older });
  emit({ ...event, run_id: 'new', payload: newer });
  emit({ ...event, run_id: 'old', payload: older });
  assert.equal(flowRunState.forSession('sess1').runId, 'new');
});

test('store: multiple unpatchable events during a load trigger one follow-up', async () => {
  const pending = deferred<ReturnType<typeof snapshot>>();
  const fresh = snapshot();
  fresh.tasks[0].status = 'done';
  let reads = 0;
  const { store, emit } = makeStore({ getFlowRun: () => ++reads === 1 ? pending.promise : Promise.resolve(fresh) });
  const first = store.loadRun('run1');
  emit({ run_id: 'run1', kind: 'task', payload: { id: 't2', _clipped: true } });
  emit({ run_id: 'run1', kind: 'task', payload: { id: 'new', status: 'pending' } });
  pending.resolve(snapshot());
  await first;
  await tick();
  assert.equal(reads, 2);
  assert.equal(store.snapshotFor('sess1').tasks[0].status, 'done');
});

test('store: a started flow is held and every WS event patches it live with zero refetches', async () => {
  const { store, emit, calls } = makeStore();
  await store.start('ws1', { preset_id: 'feature-implementation', prompt: 'Add X', cwd: '/r' });
  assert.equal(store.snapshotFor('sess1').run.id, 'run1');
  const before = store.snapshots;
  emit({ run_id: 'run1', root_session_id: 'sess1', kind: 'task', payload: { id: 't2', status: 'in_progress' } });
  emit({ run_id: 'run1', root_session_id: 'sess1', kind: 'question', payload: { id: 'q1', question: 'Which DB?', status: 'open', options: [] } });
  emit({ run_id: 'run1', root_session_id: 'sess1', kind: 'finding', payload: { id: 'f1', title: 'Leak', severity: 'major', status: 'unverified' } });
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
  assert.deepEqual([...calls].sort(), ['get:run1', 'list:sess1'], 'resync refetches every held run and re-checks the watched thread for a newer run');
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
  for (const p of ['../src/plugins/builtins.ts', '../src/modules/ide/IdePage.svelte', '../src/lib/walkthroughs/film.json']) {
    assert.ok(!/IDE \(Beta\)/.test(read(p)), `${p} still says IDE (Beta)`);
  }
  assert.match(read('../src/plugins/builtins.ts'), /\{ id: 'ide', icon: 'ide', label: 'IDE',/);
});

// ── Round 1 review fixes ─────────────────────────────────────────────────

const key = (k: string, mods: Partial<Record<'alt' | 'shift' | 'ctrl' | 'meta', boolean>> = {}) => ({
  key: k.length === 1 ? k : 'x', code: /^[a-z]$/i.test(k) ? `Key${k.toUpperCase()}` : /^\d$/.test(k) ? `Digit${k}` : k,
  altKey: !!mods.alt, shiftKey: !!mods.shift, ctrlKey: !!mods.ctrl, metaKey: !!mods.meta,
});

test('keyboard chord shortcuts: canonical form, event reading, labels, validation and matching', () => {
  assert.equal(model.normalizeShortcut('Shift+Option+F'), 'alt+shift+f', 'modifiers canonicalize (option → alt, fixed order)');
  assert.equal(model.normalizeShortcut('cmd+shift+1'), 'shift+meta+1');
  // ⌥⇧F types "Ï" on a Mac: the chord reads the physical key.
  assert.equal(model.chordFromEvent({ ...key('f', { alt: true, shift: true }), key: 'Ï' }), 'alt+shift+f');
  assert.equal(model.chordFromEvent(key('c', { meta: true })), null, '⌘C stays the editor\'s');
  assert.equal(model.chordFromEvent(key('k', { meta: true })), null, '⌘K stays the app\'s');
  assert.equal(model.chordFromEvent(key('f')), null, 'plain typing is never a chord');
  assert.equal(model.chordFromEvent({ ...key('Backspace', { alt: true }), code: 'Backspace' }), null, '⌥⌫ deletes a word');
  assert.equal(model.chordFromEvent(key('p', { ctrl: true, shift: true })), 'ctrl+shift+p');
  assert.equal(model.shortcutLabel('alt+shift+f'), '⌥⇧F');
  assert.equal(model.shortcutLabel('/feat'), '/feat');
  const presets = [preset('feature-implementation', '/feat'), preset('mine', 'alt+shift+s', { builtin: false })];
  assert.equal(model.shortcutProblem('alt+shift+f', presets, null), null);
  assert.match(model.shortcutProblem('meta+c', presets, null), /key combo/, 'a bare ⌘ combo is refused');
  assert.match(model.shortcutProblem('alt+shift+tab', presets, null), /letter or digit/);
  assert.match(model.shortcutProblem('Shift+Alt+S', presets, 'feature-implementation'), /mine/, 'chord clashes are caught after canonicalizing');
  assert.equal(model.matchChord(model.chordFromEvent(key('s', { alt: true, shift: true })), presets)?.id, 'mine');
  assert.equal(model.matchChord(model.chordFromEvent(key('f', { alt: true, shift: true })), presets), null, 'a slash shortcut is not a chord');
  assert.equal(model.matchShortcut('alt+shift+s do it', presets), null, 'a chord is never typed as text');
});

test('/review disambiguation: flow presets lead the slash popup, built-in words are reserved', () => {
  const presets = [preset('pr-review-readonly', '/review'), preset('feature-implementation', '/feat'), preset('chord', 'alt+shift+c'), preset('none', null)];
  const cmds = plainOf(model.flowSlashCommands(presets));
  assert.deepEqual(cmds.map((c: { name: string }) => c.name), ['review', 'feat'], 'slash shortcuts only (no chords, no blanks)');
  assert.equal(cmds[0].group, 'Flow presets');
  assert.match(model.shortcutProblem('/plan', [], null), /built-in composer command/, '/plan would switch mode instead of launching');
  assert.match(model.shortcutProblem('/model', [], null), /built-in/);
  assert.equal(model.shortcutProblem('/review', [], null), null, '/review belongs to the PR review flow');
});

test('/review disambiguation in the composer: a flow token is sent as typed, and picking it from the popup waits for the task', async () => {
  const flowSlash = plainOf(model.flowSlashCommands([preset('pr-review-readonly', '/review')]));
  const runs: string[] = [];
  const parsed: string[] = [];
  const c = componentFunctions(new URL('../src/modules/threads/RuntimeStartComposer.svelte', import.meta.url), ['launch', 'acceptStageCmd'], {
    busy: false, cmdDismissed: false, prompt: '/review the auth module', flowSlash, flowActive: false, isFlowCommand: startComposer.isFlowCommand, files: { list: [], context: [] }, councilOn: false, councilReady: false, composerEl: null,
    parseInteractiveSlashInput: (raw: string) => { parsed.push(raw); return { kind: 'send-prompt', prompt: 'Inspect git status…' }; },
    isImmediateSlashCommand: (name: string) => name === 'review',
    assembleComposerMessage: (s: string) => s,
    run: async (o: { message: string }) => { runs.push(o.message); return true; },
    focus() {},
  });
  await c.launch(true);
  assert.deepEqual(parsed, [], 'the built-in /review parser never sees a flow token');
  assert.deepEqual(runs, ['/review the auth module'], 'sent as typed: the stage strips the token and starts the flow');
  // A plain built-in still parses.
  c.prompt = '/model opus';
  await c.launch(true);
  assert.deepEqual(parsed, ['/model opus']);
  // Accepting the flow's /review from the popup fills the box instead of firing the built-in review.
  runs.length = 0;
  c.prompt = '/review';
  c.acceptStageCmd(c.flowSlash[0]);
  assert.equal(c.prompt, '/review ');
  assert.deepEqual(runs, [], 'nothing launches until the task is typed');
});

function stage(flowBar: unknown, calls: string[]) {
  return componentFunctions(new URL('../src/modules/threads/NewThreadStage.svelte', import.meta.url), ['launch', 'started'], {
    targetWs: 'ws-A', scratchActive: false, stageDraftKey: 'k', cwd: '/repo', homePath: '/Users/me', composer: null,
    newWt: { repo: { id: 'r' }, base: 'main', branch: null }, flowBar, cwdError: '', openInBeside: false,
    auth: { meta: null }, ws: { currentId: 'ws-A' }, api: { get: async () => ({}) },
    makeWorktree: async () => { calls.push('worktree'); return { path: '/repo-wt', draftKey: 'k' }; },
    checkFolder: async (dir: string) => { calls.push(`folder:${dir}`); return { ok: true }; },
    placeholderTitle: (s: string) => s, harnessLabel: (p: string) => p, isRuntimeProvider: () => true,
    runtimeThreads: { start: async () => { calls.push('plain-thread'); return { id: 't' }; } },
    threads: { draftCwd: null, draftWorkspaceId: null, paneIds: [], rememberProject() {}, selectThread() {}, openBeside() {} },
    threadsChrome: { rememberProject() {} }, saveTransientComposerDraft() {}, toastError() {},
  });
}
const REQ = { provider: 'claude', runtime: true, council: false, background: false, model: null, effort: null, interactionMode: 'full', plan: false, attachments: [], accessMode: null, raw: false, withPrompt: true };

test('unified launch: a flow goes through the stage\'s worktree + folder checks, and an empty flow prompt makes no worktree', async () => {
  const calls: string[] = [];
  let ready = false;
  const bar = {
    active: () => true,
    check: (msg: string) => { calls.push(`check:${msg}`); return ready; },
    launch: async (msg: string, dir: string) => { calls.push(`flow:${msg}@${dir}`); return true; },
  };
  const s = stage(bar, calls);
  assert.equal(await s.launch({ ...REQ, message: '/feat', titleSeed: '/feat' }), false);
  assert.deepEqual(calls, ['check:/feat'], 'nothing is created for a shortcut with no task');
  calls.length = 0;
  ready = true;
  assert.equal(await s.launch({ ...REQ, message: '/feat add SSO', titleSeed: '/feat add SSO' }), true);
  assert.deepEqual(calls, ['check:/feat add SSO', 'worktree', 'folder:/repo-wt', 'flow:/feat add SSO@/repo-wt'], 'same order as a plain send; the flow gets the made worktree');
});

test('store: events that land while a run is being fetched are replayed onto the fetched snapshot', async () => {
  let release!: () => void;
  const gate = new Promise<void>((r) => (release = r));
  const { store, emit } = makeStore({ getFlowRun: async (id: string) => { await gate; return snapshot(id); } });
  await store.ensureForSession('ws1', 'sess1');
  const loading = store.loadRun('run1');
  emit({ run_id: 'run1', root_session_id: 'sess1', kind: 'task', payload: { id: 't2', status: 'done' } });
  emit({ run_id: 'run1', root_session_id: 'sess1', kind: 'question', payload: { id: 'q1', question: 'Which DB?', status: 'open', options: [] } });
  release();
  await loading;
  const s = store.snapshotFor('sess1');
  assert.equal(s.tasks[0].status, 'done', 'the older fetched row does not undo a live update');
  assert.equal(s.questions.length, 1);
});

test('store: a failing preset load is not retried in a loop (only Retry forces it)', async () => {
  let n = 0;
  const { store } = makeStore({ listFlowPresets: async () => { n++; throw new Error('500'); } });
  await store.loadPresets('ws1');
  await store.loadPresets('ws1');
  assert.equal(n, 1);
  assert.equal(store.presetsError, 'Error: 500');
  await store.loadPresets('ws1', true);
  assert.equal(n, 2);
  await store.loadPresets('ws2');
  assert.equal(n, 3, 'another workspace loads its own');
});

test('store + monitorAlerts: live tab alerts and thread isolation', async () => {
  const { store, emit } = makeStore({ getFlowRun: async (id: string) => snapshot(id, id.slice(4)), listFlowRuns: async (_w: string, q: { session_id: string }) => ({ runs: [snapshot(`run-${q.session_id}`, q.session_id).run] }) });
  await store.ensureForSession('ws1', 'A');
  await store.ensureForSession('ws1', 'B');
  assert.equal(store.snapshotFor('A').run.id, 'run-A');
  assert.equal(store.snapshotFor('B').run.id, 'run-B');
  store.markFindingsSeen('run-A', 0);
  emit({ run_id: 'run-B', root_session_id: 'B', kind: 'question', payload: { id: 'qb', question: 'Which DB?', status: 'open', options: [] } });
  emit({ run_id: 'run-A', root_session_id: 'A', kind: 'finding', payload: { id: 'fa', title: 'Leak', severity: 'minor', status: 'unverified' } });
  const a = model.monitorAlerts(store.snapshotFor('A'), store.seenFindings['run-A']);
  const b = model.monitorAlerts(store.snapshotFor('B'), store.seenFindings['run-B']);
  assert.deepEqual(plainOf(a), { checks: 0, questions: 0, newFindings: 1, ended: false }, "B's question never shows on A");
  assert.deepEqual(plainOf(b), { checks: 0, questions: 1, newFindings: 0, ended: false });
  store.markFindingsSeen('run-A', 1);
  assert.equal(model.monitorAlerts(store.snapshotFor('A'), store.seenFindings['run-A']).newFindings, 0, 'looking at Review clears it');
  emit({ run_id: 'run-A', root_session_id: 'A', kind: 'run', payload: { status: 'completed' } });
  assert.equal(model.monitorAlerts(store.snapshotFor('A'), 1).ended, true);
});

function check(id: string, seq: number, extra: Record<string, unknown> = {}) {
  return { id, run_id: 'run1', seq, title: id, detail: '', kind: 'command', priority: 'medium', command: 'cargo test', how: '', expect: '', metric: null, source: 'plan', task_ids: [], status: 'pending', attempts: 0, rounds_allowed: 3, preexisting: false, evidence: [], triage: null, decision: null, created_at: 't', updated_at: 't', ...extra };
}

test('checkGroups: grouped by what each check needs, high → low priority, then plan order', () => {
  const checks = [
    check('p-low', 1, { priority: 'low' }),
    check('p-high', 5, { priority: 'high' }),
    check('p-high-early', 2, { priority: 'high' }),
    check('stuck', 3, { status: 'needs_decision', priority: 'low' }),
    check('human', 4, { kind: 'human', priority: 'high' }),
    check('human-answered', 6, { kind: 'human', decision: { decision: 'fails', note: 'x', by: 'u', at: 't' } }),
    check('fail', 7, { status: 'failed' }),
    check('ok', 8, { status: 'passed' }),
    check('skip', 9, { status: 'skipped' }),
    check('nr', 10, { status: 'not_relevant', priority: 'high' }),
  ];
  const ids = (g: { id: string }[]) => plainOf(g.map((c) => c.id));
  const g = model.checkGroups(checks);
  assert.deepEqual(ids(g.needsYou), ['human', 'stuck'], 'an unanswered human check needs you from the start; priority orders the group');
  assert.deepEqual(ids(g.pending), ['p-high-early', 'p-high', 'human-answered', 'p-low']);
  assert.deepEqual(ids(g.failing), ['fail']);
  assert.deepEqual(ids(g.passed), ['ok']);
  assert.deepEqual(ids(g.closed), ['nr', 'skip']);
  assert.deepEqual(plainOf(model.checkCounts(checks)), { total: 10, needsYou: 2, failing: 1, pending: 4, passed: 1, closed: 2 });
  assert.deepEqual(plainOf(model.checkCounts([])), { total: 0, needsYou: 0, failing: 0, pending: 0, passed: 0, closed: 0 });
});

test('checksByTaskGroup, checkMix, checkFilter: groups by task group, the ladder mix, one filter', () => {
  const tasks = [{ id: 'a1', group: 'api' }, { id: 'a2', group: 'api' }, { id: 'l1', group: 'ledger' }];
  const checks = [
    check('x', 1, { task_ids: ['a1'], status: 'failed', method: 'static' }),
    check('y', 2, { task_ids: ['a1', 'a2'], status: 'passed' }),
    check('z', 3, { task_ids: ['l1'], status: 'passed', priority: 'high', method: 'judgment' }),
    check('w', 4, { task_ids: ['a1', 'l1'] }),
    check('v', 5, { task_ids: [] }),
  ];
  const g = plainOf(model.checksByTaskGroup(checks, tasks).map((g: { name: string; checks: { id: string }[]; passed: number; failing: number }) => [g.name, g.checks.map((c) => c.id), g.passed, g.failing]));
  assert.deepEqual(g, [['api', ['x', 'y'], 1, 1], ['ledger', ['z'], 1, 0], ['Whole change', ['w', 'v'], 0, 0]], 'one group when every linked task shares it; spanning or unlinked is the whole change, last');
  assert.deepEqual(plainOf(model.checksByTaskGroup(checks, [{ id: 'a1', group: 'api' }])), [], 'one group: no grouping');
  assert.equal(model.checkMix(checks), '5 checks · 1 static · 3 tests · 1 judgment');
  assert.deepEqual(plainOf(model.checkFilter(checks, 'high').map((c: { id: string }) => c.id)), ['z']);
  assert.deepEqual(plainOf(model.checkFilter(checks, 'failing').map((c: { id: string }) => c.id)), ['x']);
  assert.equal(model.checkFilter(checks, '').length, 5);
  assert.deepEqual(plainOf(model.taskCheckState(checks, 'a1')), { total: 3, passed: 1, failing: 1 });
  assert.equal(model.evidenceRound({ kind: 'command' }, 0), 'Task check');
  assert.equal(model.evidenceRound({ kind: 'human' }, 0), 'Round 0');
  assert.equal(model.evidenceRound({ kind: 'command' }, 2), 'Round 2');
});

test('task groups: a collapsed group stays collapsed across live snapshots, coloured by its state', () => {
  const tasks = [{ id: 'b1', group: 'background-jobs' }, { id: 'g1', group: 'game-path' }];
  const snapshot = () => [check('a', 1, { task_ids: ['b1'] }), check('b', 2, { task_ids: ['b1'] }), check('c', 3, { task_ids: ['g1'] })];
  const c = componentFunctions(new URL('../src/modules/factory/flows/FlowChecklistView.svelte', import.meta.url), ['isGroupOpen', 'setGroupOpen'], { groupOpen: {} });
  const group = (name: string) => model.checksByTaskGroup(snapshot(), tasks).find((g: { name: string }) => g.name === name);
  assert.equal(c.isGroupOpen(group('background-jobs')), true, 'none passed: starts open');
  c.setGroupOpen('background-jobs', false);
  assert.equal(c.isGroupOpen(group('background-jobs')), false, 'a refreshed snapshot (new group objects) keeps the collapse');
  assert.equal(c.isGroupOpen(group('game-path')), true, 'other groups untouched');
  const st = (list: { status: string }[]) => model.taskGroupStatus({ checks: list, passed: list.filter((x) => x.status === 'passed').length, failing: list.filter((x) => x.status === 'failed').length });
  assert.equal(st([{ status: 'pending' }, { status: 'pending' }]), 'pending', '0 of N passed is not green');
  assert.equal(st([{ status: 'passed' }, { status: 'pending' }]), 'pending');
  assert.equal(st([{ status: 'passed' }, { status: 'failed' }]), 'failed');
  assert.equal(st([{ status: 'passed' }, { status: 'passed' }]), 'passed');
});

test('runRepos, writtenRepos: the repositories of a run over several, and those it wrote to', () => {
  const run = { context_digest: { repos: [{ folder: 'svc-a', branch: 'main' }, { folder: 'svc-b', branch: 'main' }] } };
  assert.deepEqual(plainOf(model.runRepos(run)), ['svc-a', 'svc-b']);
  assert.deepEqual(plainOf(model.runRepos({ context_digest: { repo_tree: [] } })), [], 'a run inside one repository');
  assert.deepEqual(plainOf(model.runRepos({ context_digest: null })), []);
  const tasks = [{ status: 'done', group: 'svc-b' }, { status: 'skipped', group: 'svc-a' }];
  assert.deepEqual(plainOf(model.writtenRepos({ run, tasks })), ['svc-b'], 'only repositories with a finished task');
});

test('agentRole: the checklist verifier reads as the verifier, a finding skeptic stays the skeptic', () => {
  const a = (role: string, label: string) => ({ role, label });
  for (const job of ['verifier-task-01ABC-0-checks-0-0-ffdb', 'verifier-verify-3-0-1a2b', 'triage-1-f846', 'baseline-2', 'bet-3-measure', 'bet-3-combined']) {
    assert.equal(model.agentRole(a('skeptic', `Build · ${job}`)), 'Verifier', job);
    assert.equal(model.isVerifierAgent(a('skeptic', `Build · ${job}`)), true, job);
  }
  for (const job of ['verify-2-0-2826c9eb', 'pre-fix-1-0-9f81', 'verify-3-0-6666-repair']) {
    assert.equal(model.agentRole(a('skeptic', `Review · ${job}`)), 'Skeptic', job);
  }
  assert.equal(model.agentRole(a('lens_reviewer', 'Review · verifier-x')), 'Lens reviewer');
  assert.equal(model.agentRole(a('conductor', 'Flow')), 'Conductor');
  assert.equal(model.agentRole(a('new_role', 'X · y')), 'new role');
});

test('stagesShown: skipped stages are "not needed", the rest keep their order', () => {
  const step = (id: string, status: string, output_summary: string | null = null) => ({ id, step_key: id, title: id, step_order: 0, status, output_summary, iteration: 0 });
  const r = model.stagesShown([step('plan', 'completed'), step('build', 'skipped', 'Read-only'), step('verify', 'running'), step('review', 'skipped', 'Docs only'), step('summary', 'pending')]);
  assert.deepEqual(plainOf(r.shown.map((s: { id: string }) => s.id)), ['plan', 'verify', 'summary']);
  assert.deepEqual(plainOf(r.dropped.map((s: { output_summary: string }) => s.output_summary)), ['Read-only', 'Docs only']);
});

test('monitorAlerts + default tab: a stuck check and an unanswered human check need you; a live run with checks opens on the checklist', () => {
  const s = snapshot();
  assert.equal(model.defaultMonitorTab(s), 'tasks', 'no checks (older runs): Tasks');
  s.checks = [check('a', 1, { status: 'needs_decision' }), check('b', 2, { kind: 'human' }), check('c', 3, { status: 'failed' }), check('d', 4, { kind: 'human', status: 'skipped' })] as never;
  assert.equal(model.monitorAlerts(s, 0).checks, 2);
  assert.equal(model.defaultMonitorTab(s), 'checklist');
  s.run.status = 'completed';
  assert.equal(model.defaultMonitorTab(s), 'tasks');
});

test('evidencePath encodes every part', () => {
  assert.equal(model.evidencePath({ run_id: 'r 1', id: 'c/1' }, 2, 'shot a.png'), '/thread-flows/r%201/checks/c%2F1/evidence/2/shot%20a.png');
  // A task verification's `folder/name` stays one segment.
  assert.equal(model.evidencePath({ run_id: 'r', id: 'c' }, 0, '6fbe88f6/shot.png'), '/thread-flows/r/checks/c/evidence/0/6fbe88f6%2Fshot.png');
});

test('evidenceView: images are thumbnails, HTML pages render sandboxed, the rest open as files', () => {
  assert.equal(model.evidenceView('shot.PNG'), 'image');
  assert.equal(model.evidenceView('a.jpeg'), 'image');
  assert.equal(model.evidenceView('page.html'), 'html');
  assert.equal(model.evidenceView('page.HTM'), 'html');
  assert.equal(model.evidenceView('page.html.txt'), 'file');
  assert.equal(model.evidenceView('body.json'), 'file');
  assert.equal(model.evidenceView('html'), 'file');
});

test('comparisonTrend: improved / unchanged / regressed', () => {
  const t = (c: Record<string, unknown>) => model.comparisonTrend({ metric: 'm', baseline: 10, after: 8, delta: '-20%', improved: true, ...c });
  assert.equal(t({}), 'improved');
  assert.equal(t({ improved: false, delta: '+20%' }), 'regressed');
  assert.equal(t({ delta: '0%', improved: false }), 'unchanged', 'a zero delta is unchanged');
  assert.equal(t({ baseline: 'n/a', after: 'n/a', delta: '—' }), 'unchanged');
  assert.equal(model.TREND.regressed.tone, 'danger');
});

test('composer slash helpers: flow shortcuts lead and shadow same-name built-ins; a flow token is recognised case-insensitively', () => {
  const flow = [{ name: 'review', description: 'PR Review flow', group: 'Flow presets' }, { name: 'feat', description: 'Feature flow', group: 'Flow presets' }];
  const builtins = [{ name: 'model', description: 'Model' }, { name: 'review', description: 'Review uncommitted git changes' }, { name: 'plan', description: 'Plan' }];
  const names = (xs: { name: string; description: string }[]) => plainOf(xs).map((c) => `${c.name}:${c.description}`);
  assert.deepEqual(names(startComposer.stageSlashItems('', flow, builtins)), ['review:PR Review flow', 'feat:Feature flow', 'model:Model', 'plan:Plan']);
  assert.deepEqual(names(startComposer.stageSlashItems('re', flow, builtins)), ['review:PR Review flow']);
  assert.deepEqual(names(startComposer.stageSlashItems('pl', [], builtins)), ['plan:Plan'], 'no flows: the built-ins as before');
  assert.equal(startComposer.isFlowCommand('/Review the auth module', flow), true);
  assert.equal(startComposer.isFlowCommand('/review', flow), true);
  assert.equal(startComposer.isFlowCommand('/reviewer x', flow), false, 'a whole token, not a prefix');
  assert.equal(startComposer.isFlowCommand('/model opus', flow), false);
});

test('store: a built-in override is saved and reset in the open workspace; a custom preset keeps its own scope', async () => {
  const sent: unknown[] = [];
  const { store } = makeStore({
    updateFlowPreset: async (id: string, body: Record<string, unknown>) => { sent.push(['put', id, 'workspace_id' in body ? body.workspace_id : 'absent']); return { ...preset(id, '/feat'), ...body }; },
    deleteFlowPreset: async (id: string, ws: string | null) => { sent.push(['del', id, ws]); return { deleted: true, reset_builtin: id === 'feature-implementation' }; },
  });
  await store.loadPresets('ws1');
  await store.savePreset(preset('feature-implementation', '/feat'), 'ws1');
  await store.savePreset(preset('custom-1', '/mine', { builtin: false, workspace_id: 'ws1' }), 'ws1');
  await store.deletePreset({ id: 'feature-implementation', builtin: true }, 'ws1');
  await store.deletePreset({ id: 'custom-1', builtin: false }, 'ws1');
  assert.deepEqual(plainOf(sent), [
    ['put', 'feature-implementation', 'ws1'],
    ['put', 'custom-1', 'absent'],
    ['del', 'feature-implementation', 'ws1'],
    ['del', 'custom-1', null],
  ]);
});

// ── Round 1 audit fixes (Fixer C) ────────────────────────────────────────

const settle = async () => { for (let i = 0; i < 8; i++) await tick(); };

function bar(state: Record<string, unknown> = {}) {
  const p = preset('feature-implementation', '/feat');
  const opened: string[] = [];
  const c = componentFunctions(new URL('../src/modules/factory/flows/FlowPresetBar.svelte', import.meta.url), ['prepare', 'check', 'pick'], {
    selected: p, selectedId: p.id, busy: false, launchError: '', loadErrorText: String, viaShortcut: false, quick: model.quickFrom(p.config), quickBase: p.config,
    draftKey: 'threads-stage:ws1:/repo', workspaceId: 'ws1', mounted: true,
    stripShortcut: model.stripShortcut, splitList: model.splitList, quickOverride: model.quickOverride, quickFrom: model.quickFrom,
    SECURITY_PRESET_ID: 'security-audit', setupAt: null, keptSetup: () => null, launchSetup: () => null,
    toasts: { info() {}, success() {} }, toastError() {},
    threadFlows: { start: async () => snapshot('run1', 'sess1') },
    runtimeThreads: { loadOne: async () => ({}) },
    viewport: { isPhone: false, isShort: false },
    threads: { newDraftMode: true, stageCwd: '/repo', selectThread: (id: string) => opened.push(id), setInspectorTab() {} },
    ...state,
  });
  return { c, opened };
}

test('flow launch: the launch\'s OWN new worktree (which moves the stage onto it) still opens the flow thread', async () => {
  const { c, opened } = bar();
  const run = c.prepare('/feat add SSO', 'ws1');
  // NewThreadStage.makeWorktree → pickWorktree: the stage now sits on the worktree.
  c.draftKey = 'threads-stage:ws1:/repo-wt';
  assert.equal(await run('/repo-wt'), true);
  await tick();
  assert.deepEqual(opened, ['sess1'], 'not stuck on the composer');
});

test('flow launch: a folder / workspace change the person makes while the flow starts cancels the jump', async () => {
  let release!: () => void;
  const gate = new Promise<void>((r) => (release = r));
  const { c, opened } = bar({ threadFlows: { start: async () => { await gate; return snapshot('run1', 'sess1'); } } });
  const p = c.prepare('/feat add SSO', 'ws1')('/repo');
  c.draftKey = 'threads-stage:ws1:/elsewhere';
  release();
  assert.equal(await p, true);
  await tick();
  assert.deepEqual(opened, [], 'they moved on: no yank back');
  const other = bar({ threadFlows: { start: async () => { await gate; return snapshot('run1', 'sess1'); } } });
  const q = other.c.prepare('/feat add SSO', 'ws1')('/repo');
  other.c.workspaceId = 'ws2';
  await q;
  await tick();
  assert.deepEqual(other.opened, []);
});

test('flow launch: the composer\'s images and PDFs go with the start request', async () => {
  const sent: Record<string, unknown>[] = [];
  const { c } = bar({ threadFlows: { start: async (_ws: string, req: Record<string, unknown>) => { sent.push(req); return snapshot('run1', 'sess1'); } } });
  const png = { mime: 'image/png', data_base64: 'iVBORw0KGgo=', name: 'shot.png' };
  assert.equal(await c.prepare('/feat add SSO', 'ws1', [png])('/repo'), true);
  assert.equal(JSON.stringify(sent[0].attachments), JSON.stringify([png]));
  assert.equal(await c.prepare('/feat add SSO', 'ws1')('/repo'), true);
  assert.equal('attachments' in sent[1], false, 'text only: no attachments field');
});

test('flow launch: Launch with no task says so (no worktree, no start)', () => {
  const said: string[] = [];
  const { c } = bar({ toasts: { info: (t: string) => said.push(t), success() {} } });
  assert.equal(c.prepare('/feat', 'ws1'), null);
  assert.equal(c.check('  '), false);
  assert.deepEqual(said, ['Describe the work first', 'Describe the work first']);
});

test('store: resync re-checks a watched thread and moves to its NEW run (phone reconnect)', async () => {
  let latest = 'run1';
  const { store, resync } = makeStore({
    listFlowRuns: async () => ({ runs: [{ ...snapshot(latest, 'sess1').run }] }),
    getFlowRun: async (id: string) => {
      const s = snapshot(id, 'sess1');
      s.run.created_at = id === 'run2' ? '2026-12-02T00:00:00Z' : '2026-12-01T00:00:00Z';
      return s;
    },
  });
  await store.ensureForSession('ws1', 'sess1');
  assert.equal(store.snapshotFor('sess1').run.id, 'run1');
  latest = 'run2'; // started while the socket was down: no event ever arrived
  resync();
  await settle();
  assert.equal(store.snapshotFor('sess1').run.id, 'run2', 'not stuck on the old run');
});

test('store: a flow WORKER thread resolves its run from meta (no "No flow in this thread")', async () => {
  const { store, calls } = makeStore({}, {
    worker1: { meta: { run_id: 'run9', root_session_id: 'sess9', flow_root: false } },
    sess9: { meta: { run_id: 'run9', flow_root: true } },
  });
  await store.ensureForSession('ws1', 'worker1');
  assert.equal(store.snapshotFor('worker1')?.run.id, 'run9');
  assert.ok(!calls.includes('list:worker1'), 'loaded straight from meta.run_id');
  assert.equal(store.snapshotFor('sess9')?.run.id, 'run9', 'its root maps to the same run');
  await store.ensureForSession('ws1', 'sess9');
  assert.ok(calls.includes('list:sess9'), 'a ROOT still looks up its latest run (a newer one may exist)');
});

test('store: the watched thread is registered before the lookup resolves (a run event meanwhile loads it)', async () => {
  let release!: () => void;
  const gate = new Promise<void>((r) => (release = r));
  const { store, emit, calls } = makeStore({ listFlowRuns: async () => { await gate; return { runs: [] }; } });
  const lookup = store.ensureForSession('ws1', 'sess7');
  emit({ run_id: 'run7', root_session_id: 'sess7', kind: 'run', payload: { status: 'running' } });
  release();
  await lookup;
  await settle();
  assert.ok(calls.includes('get:run7'));
  assert.equal(store.snapshotFor('sess7')?.run.id, 'run7');
});

test('store: a partial insert over the socket refetches; a failed refetch is reported per run; Retry clears it', async () => {
  let fail = false;
  const { store, emit, calls } = makeStore({ getFlowRun: async (id: string) => { calls.push(`get:${id}`); if (fail) throw new Error('503'); return snapshot(id); } });
  await store.start('ws1', { preset_id: 'feature-implementation', prompt: 'Add X', cwd: '/r' });
  fail = true;
  emit({ run_id: 'run1', root_session_id: 'sess1', kind: 'question', payload: { id: 'qX', status: 'open' } });
  await settle();
  assert.ok(calls.includes('get:run1'), 'no options: refetch instead of a crashing row');
  assert.equal(store.errorFor('run1'), 'Error: 503');
  assert.equal(store.snapshotFor('sess1').run.id, 'run1', 'the last good snapshot stays');
  fail = false;
  await store.loadRun('run1');
  assert.equal(store.errorFor('run1'), null);
});

test('store: a failed preset load retries on resync; another workspace never shows the last one\'s presets', async () => {
  let n = 0;
  const { store, resync } = makeStore({ listFlowPresets: async (wid: string) => { n++; if (n === 2) throw new Error('500'); return { presets: [preset(`p-${wid}`, '/feat')] }; } });
  await store.loadPresets('ws1');
  assert.equal(store.presets[0].id, 'p-ws1');
  await store.loadPresets('ws2');
  assert.equal(store.presetsError, 'Error: 500');
  assert.equal(store.presets.length, 0, 'ws1\'s presets (and shortcuts) are not offered in ws2');
  resync();
  await settle();
  assert.equal(store.presetsError, null);
  assert.equal(store.presets[0].id, 'p-ws2');
});

test('store: the Flow Monitor tab and half-typed answers are kept per run', () => {
  const { store } = makeStore();
  assert.equal(store.tabFor('run-A'), 'tasks');
  store.setTab('run-A', 'review');
  assert.equal(store.tabFor('run-A'), 'review');
  assert.equal(store.tabFor('run-B'), 'tasks', 'another thread\'s flow opens on its own tab');
  store.setAnswerDraft('run-A', 'q1', 'Postg');
  assert.equal(store.answerDraft('run-A', 'q1'), 'Postg');
  assert.equal(store.answerDraft('run-B', 'q1'), '', 'keyed by run AND question');
  store.setAnswerDraft('run-A', 'q1', '');
  assert.deepEqual(plainOf(store.answerDrafts), {});
});

test('quick launch: saving the picked preset updates the fields the person left alone, keeps the ones they changed', () => {
  const prev = config();
  const next = config({ max_parallel_agents: 6, max_worktrees: 2, review_fix_iterations: 4, skills: ['golang-testing'] });
  const q = { ...model.quickFrom(prev), max_worktrees: 5, links: 'https://x' };
  assert.deepEqual(plainOf(model.resyncQuick(q, prev, next)), {
    skills: 'golang-testing', links: 'https://x', max_parallel_agents: 6, max_worktrees: 5, review_fix_iterations: 4, delegate_questions_to_ai: false,
  });
  assert.deepEqual(plainOf(model.quickFrom(next)), { skills: 'golang-testing', links: '', max_parallel_agents: 6, max_worktrees: 2, review_fix_iterations: 4, delegate_questions_to_ai: false });
});

test('preset editor: Token cap blank or 0 is No cap (null), never clamped to 1000', () => {
  assert.equal(model.tokenCap(''), null);
  assert.equal(model.tokenCap('0'), null);
  assert.equal(model.tokenCap('-5'), null);
  assert.equal(model.tokenCap('500'), 1000);
  assert.equal(model.tokenCap('250000'), 250000);
  const draft = { config: config({ max_total_tokens: 50000 }) };
  const ed = componentFunctions(new URL('../src/modules/factory/flows/FlowPresetEditor.svelte', import.meta.url), ['cap', 'num'], { draft, tokenCap: model.tokenCap, clampInt: model.clampInt });
  const box = (v: string, type = 'input') => ({ type, currentTarget: { value: v } });
  ed.cap(box('0'));
  assert.equal(draft.config.max_total_tokens, null, 'typing 0 means no cap at once (Save lights up)');
  const b = box('0', 'blur');
  ed.cap(b);
  assert.equal(b.currentTarget.value, '', 'the box shows "No cap"');
  ed.num(box('9'), 'max_ram_percent', 50, 99);
  assert.equal(draft.config.max_ram_percent, 92, 'an out-of-range keystroke (on the way to 95) leaves the draft');
  ed.num(box('95'), 'max_ram_percent', 50, 99);
  assert.equal(draft.config.max_ram_percent, 95, 'an in-range keystroke edits the draft at once');
  const r = box('5', 'blur');
  ed.num(r, 'max_ram_percent', 50, 99);
  assert.equal(draft.config.max_ram_percent, 50);
  assert.equal(r.currentTarget.value, '50', 'leaving the box shows the clamped value');
  ed.num(box('15'), 'default_step_budget_secs', 0, 10080, 60);
  assert.equal(draft.config.default_step_budget_secs, 900, 'minutes in the box, seconds in the preset');
});

test('composer with a flow picked: empty Launch says so, attachments launch it, Ask several never blocks it', async () => {
  const said: string[] = [];
  const runs: string[] = [];
  const c = componentFunctions(new URL('../src/modules/threads/RuntimeStartComposer.svelte', import.meta.url), ['launch'], {
    busy: false, cmdDismissed: false, prompt: '', flowSlash: [], flowActive: true, isFlowCommand: startComposer.isFlowCommand,
    files: { list: [], context: [] }, councilOn: true, councilReady: false, composerEl: { focus() {} }, ownError: '',
    parseInteractiveSlashInput: () => null, assembleComposerMessage: (s: string) => s,
    run: async (o: { message: string }) => { runs.push(o.message); return true; },
    toasts: { info: (t: string) => said.push(t) },
  });
  await c.launch(true);
  assert.deepEqual(said, ['Describe the work first']);
  c.prompt = 'add SSO';
  c.files = { list: [{ name: 'shot.png' }] };
  await c.launch(true);
  assert.deepEqual(said, ['Describe the work first'], 'no "A flow takes text only"');
  assert.deepEqual(runs, ['add SSO'], 'a flow launches with its attachment, and Ask several (not ready) does not block it');
  assert.equal(c.ownError, '');
});

test('new-thread stage: Back to thread restores the retained thread (and its route), not the bare list', () => {
  const focused: string[] = [];
  const threadsMock = { focusedSessionId: 'thr-1', paneIds: ['thr-1'], newDraftMode: true, focusPane: (id: string) => focused.push(id) };
  const st = componentFunctions(new URL('../src/modules/threads/NewThreadStage.svelte', import.meta.url), ['backToThread', 'escape'], { threads: threadsMock });
  assert.equal(st.escape(), true);
  assert.deepEqual(focused, ['thr-1'], 'focusPane syncs #/threads/thr-1');
  threadsMock.focusedSessionId = null as unknown as string;
  st.backToThread();
  assert.equal(threadsMock.newDraftMode, false, 'no retained thread: just leave the draft');
  threadsMock.paneIds = [];
  assert.equal(st.escape(), false);
});


// ── Round 2 audit fixes (Fixer C) ────────────────────────────────────────

test('older(): timestamps compare as instants — a sub-second event after an exact-second one is NOT dropped', () => {
  assert.equal(model.older('2026-12-01T00:00:00.150Z', '2026-12-01T00:00:00Z'), false, 'as text ".150Z" < "Z", but it is 150 ms newer');
  assert.equal(model.older('2026-12-01T00:00:00Z', '2026-12-01T00:00:00.150Z'), true);
  assert.equal(model.older('2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z'), false, 'equal is not older');
  assert.equal(model.older('t', '2026-12-01T00:00:00Z'), false, 'unparsable never counts as older');
  assert.equal(model.older(undefined, '2026-12-01T00:00:00Z'), false);
  const s = snapshot();
  s.run.updated_at = '2026-12-01T00:00:00Z';
  s.tasks[0].updated_at = '2026-12-01T00:00:00Z';
  const t = model.applyFlowEvent(s, { run_id: 'run1', kind: 'task', payload: { id: 't2', status: 'in_progress', updated_at: '2026-12-01T00:00:00.150Z' } })!;
  assert.equal(t.tasks[0].status, 'in_progress', 'the newer task row applies');
  const r = model.applyFlowEvent(s, { run_id: 'run1', kind: 'run', payload: { status: 'paused', updated_at: '2026-12-01T00:00:00.150Z' } })!;
  assert.equal(r.run.status, 'paused', 'the newer run header applies');
});

test('_clipped payloads are never patched in: applyFlowEvent asks for a refetch and the store refetches', async () => {
  const s = snapshot();
  assert.equal(model.applyFlowEvent(s, { run_id: 'run1', kind: 'task', payload: { id: 't2', status: 'done', _clipped: true } }), null);
  assert.equal(model.applyFlowEvent(s, { run_id: 'run1', kind: 'run', payload: { status: 'running', _clipped: true } }), null);
  assert.equal(model.applyFlowEvent(s, { run_id: 'other', kind: 'run', payload: { _clipped: true } }), s, 'another run is still ignored');
  const { store, emit, calls } = makeStore();
  await store.start('ws1', { preset_id: 'feature-implementation', prompt: 'Add X', cwd: '/r' });
  emit({ run_id: 'run1', root_session_id: 'sess1', kind: 'summary', payload: { summary_markdown: '# cut…', _clipped: true } });
  await settle();
  assert.ok(calls.includes('get:run1'), 'the full snapshot is fetched instead');
  assert.equal(store.snapshotFor('sess1').run.summary_markdown, null, 'the clipped text never landed');
});

test('quickOverride: a preset skill removed in the strip goes as config_override.skills (the request adds none)', () => {
  const base = config({ skills: ['golang-testing', 'svelte-component'] });
  const knobs = { max_parallel_agents: 3, max_worktrees: 3, review_fix_iterations: 2, delegate_questions_to_ai: false };
  assert.equal(model.quickOverride(base, { ...knobs, skills: 'golang-testing, svelte-component' }), undefined, 'unchanged skills: no override');
  assert.deepEqual(plainOf(model.quickOverride(base, { ...knobs, skills: 'golang-testing' })), { skills: ['golang-testing'] });
  assert.deepEqual(plainOf(model.quickOverride(base, { ...knobs, skills: '' })), { skills: [] }, 'all removed');
  assert.deepEqual(plainOf(model.quickOverride(base, { ...knobs, skills: 'golang-testing, svelte-component, otto-canvas' })), { skills: ['golang-testing', 'svelte-component', 'otto-canvas'] });
  const reqs: Record<string, unknown>[] = [];
  const p = preset('feature-implementation', '/feat', { config: base });
  const { c } = bar({
    selected: p, selectedId: p.id, quick: { ...model.quickFrom(base), skills: 'golang-testing' }, quickBase: base,
    threadFlows: { start: async (_w: string, req: Record<string, unknown>) => { reqs.push(plainOf(req)); return snapshot('run1', 'sess1'); } },
  });
  return c.prepare('/feat add SSO', 'ws1')('/repo').then((ok: boolean) => {
    assert.equal(ok, true);
    assert.deepEqual(reqs[0].config_override, { skills: ['golang-testing'] });
    assert.equal(reqs[0].skills, undefined, 'no request skills: the server would ADD them back to the preset\'s');
  });
});

test('new worktree + failed flow start: the prompt comes back to the box; a good start clears the seed and remembers the project', async () => {
  const calls: string[] = [];
  let box = '/feat add SSO';
  const composer = { draftText: () => box, setDraft: (t: string) => { box = t; } };
  let ok = false;
  const flowBar = { active: () => true, check: () => true, launch: async () => ok };
  const s = stage(flowBar, calls);
  s.composer = composer;
  // makeWorktree moves the stage onto the worktree: its draft is empty.
  const cleared: string[] = [];
  s.saveTransientComposerDraft = (key: string, text: string) => { if (!text) cleared.push(key); };
  s.makeWorktree = async () => { box = ''; s.stageDraftKey = 'worktree-draft'; return { path: '/repo-wt', draftKey: s.stageDraftKey }; };
  assert.equal(await s.launch({ ...REQ, message: '/feat add SSO', titleSeed: '/feat add SSO' }), false);
  assert.equal(box, '/feat add SSO', 'never vanishes');
  assert.deepEqual(cleared, ['k'], 'the draft moves to the worktree');
  const remembered: string[] = [];
  s.threads = { draftCwd: '/seed', draftWorkspaceId: 'ws-A', rememberProject: (d: string) => remembered.push(d) };
  s.threadsChrome = { rememberProject: (w: string, d: string) => remembered.push(`${w}:${d}`) };
  ok = true;
  assert.equal(await s.launch({ ...REQ, message: '/feat add SSO', titleSeed: '/feat add SSO' }), true);
  assert.equal(s.threads.draftCwd, null);
  assert.equal(s.threads.draftWorkspaceId, null);
  assert.deepEqual(remembered, ['/repo-wt', 'ws-A:/repo-wt'], 'like a plain thread start');
});

test('store: a run event of an unheld run still updates its thread\'s flow status; seedActiveRuns lists once per workspace', async () => {
  const lists: string[] = [];
  const { store, emit, synced, resync } = makeStore({
    listFlowRuns: async (ws: string, q: { limit?: number; session_id?: string }) => {
      lists.push(`${ws}:${q.session_id ?? ''}:${q.limit}`);
      const older = { ...snapshot('runOld', 'sessA').run, status: 'completed' };
      return { runs: [{ ...snapshot('runA', 'sessA').run, status: 'running' }, older, { ...snapshot('runB', null).run }] };
    },
  });
  await store.seedActiveRuns('ws1');
  await store.seedActiveRuns('ws1');
  assert.deepEqual(lists, ['ws1::20'], 'one lean list per workspace');
  assert.deepEqual(synced, ['sessA=runA:running'], 'a thread\'s newest run wins; runs with no thread are skipped');
  synced.length = 0;
  emit({ run_id: 'runZ', root_session_id: 'sessZ', kind: 'run', payload: { status: 'waiting_input' } });
  emit({ run_id: 'runZ', root_session_id: 'sessZ', kind: 'task', payload: { id: 'x', status: 'done' } });
  assert.deepEqual(synced, ['sessZ=runZ:waiting_input'], 'an unwatched thread\'s row learns the live status; other kinds carry none');
  resync();
  await settle();
  assert.deepEqual(lists, ['ws1::20', 'ws1::20'], 'a reconnect re-seeds');
});

test('a Moonshot ledger reads bets against the first metric check', () => {
  const metric = { name: 'p95', baseline: 100, target: 50, unit: 'ms', direction: 'lower', best: 60 };
  const bet = (measured: number | null, kept: boolean | null) => ({ hypothesis: 'h', expected: '2x', cost: 's', kill_if: '', measured, kept, note: '' });
  const snap = {
    checks: [{ seq: 2, metric: { ...metric, baseline: 1 } }, { seq: 1, metric }, { seq: 0, metric: null }],
    tasks: [{ id: 'h', bet: null }, { id: 'a', bet: bet(60, true) }, { id: 'c', bet: bet(98, false) }],
  };
  const ledger = plainOf(model.betLedger(snap));
  assert.equal(ledger.metric.baseline, 100);
  assert.deepEqual(ledger.bets.map((b: { task: { id: string } }) => b.task.id), ['a', 'c']);
  assert.equal(model.timesLabel(60, metric), '1.67×');
  assert.equal(model.timesLabel(400, { baseline: 100, direction: 'higher' }), '4×');
  assert.equal(model.timesLabel(5, { baseline: 100, direction: 'lower' }), '20×');
  assert.equal(model.timesLabel(null, metric), '');
  assert.equal(model.timesLabel(60, { baseline: null, direction: 'lower' }), '');
  assert.deepEqual([true, false, null].map((k) => model.betOutcome(k)), ['kept', 'discarded', 'open']);
});

test('review rounds: latest first, average of the given scores, a missing score stays none', () => {
  const run = { review_scores: [
    { round: 1, lens: 'correctness', score: 8, note: '' },
    { round: 1, lens: 'tests', score: null, note: '' },
    { round: 2, lens: 'correctness', score: 9.5, note: 'ok' },
    { round: 2, lens: 'tests', score: 9.0, note: '' },
    { round: 2, lens: 'performance', score: 9.4, note: '' },
  ] };
  const rounds = plainOf(model.reviewRounds(run));
  assert.deepEqual(rounds.map((r: { round: number; average: number | null }) => [r.round, r.average]), [[2, 9.3], [1, 8]]);
  assert.equal(model.reviewRoundLabel(rounds[0]), 'Review round 2 · 9.3 — correctness 9.5 · tests 9.0 · performance 9.4');
  assert.equal(model.reviewRoundLabel(rounds[1]), 'Review round 1 · 8.0 — correctness 8.0 · tests —');
  assert.deepEqual(plainOf(model.reviewRounds({})), []);
});

test('review stop: the fix step\'s closing line, nothing before it', () => {
  const run = { config: { steps: [{ kind: 'full_review' }, { kind: 'fix_loop' }] } };
  const line = 'Stopped after review round 1: no confirmed blocker or major findings.';
  const steps = [
    { step_order: 0, output_summary: 'Review round 1 recorded.' },
    { step_order: 1, output_summary: line },
  ];
  assert.equal(model.reviewStop({ run, steps }), line);
  assert.equal(model.reviewStop({ run, steps: [steps[0], { step_order: 1, output_summary: null }] }), null);
});

test('presetCheckProblem applies the daemon\'s rules to a preset check', () => {
  const ok = { title: 'Lint passes', kind: 'command', priority: 'high', command: 'cargo clippy' };
  assert.equal(model.presetCheckProblem(ok), null);
  assert.equal(model.presetCheckProblem({ ...ok, title: '  ' }), 'Say what must be true.');
  assert.match(model.presetCheckProblem({ ...ok, command: ' ' }), /needs the command/);
  assert.match(model.presetCheckProblem({ ...ok, kind: 'api', command: null }), /needs the command/);
  assert.equal(model.presetCheckProblem({ ...ok, kind: 'inspect', command: null }), null);
  const metric = { ...ok, kind: 'metric', metric: { name: 'p95_ms', target: 40, unit: 'ms', direction: 'lower', baseline: null, best: null } };
  assert.equal(model.presetCheckProblem(metric), null);
  assert.match(model.presetCheckProblem({ ...metric, metric: { ...metric.metric, target: NaN } }), /numeric target/);
  assert.match(model.presetCheckProblem({ ...metric, metric: null }), /numeric target/);
});

test('apiEvidence turns the daemon\'s API client run into step rows and an automation link', () => {
  const ev = { round: 1, kind: 'http', passed: false, summary: '', command: null, exit_code: null, output_tail: '', value: null, files: [], session_id: 's1', at: '',
    api: { automation_id: 'a/1', run_id: 'r1', passed: false, session_id: 's1', at: '', steps: [
      { name: 'health', method: 'GET', url: 'http://127.0.0.1:8080/health', status: 200, duration_ms: 12, ok: true, assertions: [{ desc: 'status eq 200', passed: true }], response_excerpt: '{"ok":true}', error: null },
      { name: 'broken', method: 'POST', url: 'http://127.0.0.1:8080/x', status: null, duration_ms: 3, ok: false, assertions: [], response_excerpt: null, error: 'connection refused' },
    ] } };
  const v = plainOf(model.apiEvidence(ev));
  assert.equal(v.href, '#/api/automation/a%2F1');
  assert.deepEqual(v.steps.map((s: { status: string; time: string; ok: boolean }) => [s.status, s.time, s.ok]), [['200', '12 ms', true], ['no response', '3 ms', false]]);
  assert.deepEqual(v.steps[0].checks, [{ desc: 'status eq 200', passed: true }]);
  assert.equal(v.steps[1].error, 'connection refused');
  assert.equal(model.apiEvidence({ ...ev, api: undefined }), null);
  const api = { title: 'Health', kind: 'api', priority: 'high' };
  assert.match(model.presetCheckProblem(api), /command/);
  const health = { name: 'health', url: '{{base_url}}/health' };
  assert.match(model.presetCheckProblem({ ...api, requests: [health] }), /assertion/);
  const status = { kind: 'status', op: 'eq', value: 200 };
  assert.equal(model.presetCheckProblem({ ...api, requests: [{ ...health, assertions: [status] }] }), null);
  assert.match(model.presetCheckProblem({ ...api, requests: [{ ...health, url: 'http://127.0.0.1:3000/health', assertions: [status] }] }), /base_url/);
});

test('Security Review: Launch with kept live targets opens Confirm and starts nothing; a kept static set-up rides the start', async () => {
  const p = preset('security-audit', '/security');
  const cfg = { checks: ['sast'], lanes: [], targets: [{ target_id: 't1', primary: null, secondary: null }], repos: [], fix: true };
  const kept = { step: 1, cfg, reposFromTargets: false, targetForm: null, profileForm: null };
  const reqs: Record<string, unknown>[] = [];
  const start = async (_w: string, req: Record<string, unknown>) => { reqs.push(plainOf(req)); return snapshot('run1', 'sess1'); };
  const live = bar({ selected: p, selectedId: p.id, quick: model.quickFrom(p.config), quickBase: p.config, keptSetup: () => kept, threadFlows: { start } }).c;
  assert.equal(live.check('/security review the shop'), false, 'live targets are confirmed in the wizard first');
  assert.equal(live.setupAt, 3, 'the wizard opens on Confirm');
  assert.equal(live.prepare('/security review the shop', 'ws1'), null);
  live.quick = { ...live.quick, security: cfg };
  assert.equal(live.check('/security review the shop'), true, 'Start review hands over the confirmed set-up');

  const statik = { ...cfg, targets: [] };
  const { c } = bar({
    selected: p, selectedId: p.id, quick: model.quickFrom(p.config), quickBase: p.config, threadFlows: { start },
    keptSetup: () => ({ ...kept, cfg: statik }), launchSetup: (k: { cfg: unknown } | null) => k?.cfg ?? null,
  });
  assert.equal(await c.prepare('/security review the shop', 'ws1')('/repo'), true);
  assert.deepEqual((reqs[0].config_override as Record<string, unknown>).security, statik);
});

test('ten planning jobs are independent of linked slots and parallelism; preserve pinned models', () => {
  const pinned = { provider: 'codex', model: 'pinned', effort: 'high' };
  const base = config({ extra_planners: [pinned] });
  const quick = model.quickFrom(base);
  assert.equal(model.quickOverride(base, { ...quick, planners: 2 }), undefined);
  const override = model.quickOverride(base, { ...quick, planners: 10, max_parallel_agents: 5 });
  assert.equal(override.max_parallel_agents, 5);
  assert.equal(override.extra_planners.length, 9);
  assert.deepEqual(plainOf(override.extra_planners[0]), pinned);
  assert.deepEqual(plainOf(override.extra_planners[8]), ROLE);
  assert.equal(base.extra_planners.length, 1);
});

test('folder errors cannot move the prompt to another folder in the same workspace', async () => {
  const s = stage(null, []);
  const check = deferred<{ok: boolean; message: string}>();
  let box = 'private prompt';
  s.newWt = null;
  s.checkFolder = () => check.promise;
  s.composer = { draftText: () => box, setDraft: (t: string) => { box = t; } };
  const cleared: string[] = [];
  s.saveTransientComposerDraft = (key: string) => cleared.push(key);
  const sending = s.launch({ ...REQ, message: box, titleSeed: box });
  s.stageDraftKey = 'another-folder';
  s.cwd = '/elsewhere';
  box = '';
  check.resolve({ ok: false, message: 'A unavailable' });
  assert.equal(await sending, false);
  assert.equal(box, '');
  assert.equal(s.cwdError, '');
  assert.deepEqual(cleared, []);
});

test('an old start can finish without replacing the new workspace pane, seed or last project', async () => {
  const s = stage(null, []);
  s.newWt = null;
  const call = deferred<{id: string}>();
  const actions: string[] = [];
  s.runtimeThreads.start = () => call.promise;
  s.threads.selectThread = (x: string) => actions.push(x);
  s.threads.rememberProject = (x: string) => actions.push(x);
  const pending = s.launch({ ...REQ, message: 'a', titleSeed: 'a' });
  await tick();
  s.stageDraftKey = 'b';
  s.targetWs = 'ws-B';
  s.threads.draftCwd = '/b';
  call.resolve({ id: 'made' });
  assert.equal(await pending, true);
  assert.deepEqual(actions, []);
  assert.equal(s.threads.draftCwd, '/b');
});

test('flow started after a deferred folder check stays in the background if the folder already changed', async () => {
  const { c, opened } = bar();
  const s = stage({ active: () => true, prepare: c.prepare }, []);
  s.targetWs = 'ws1';
  s.stageDraftKey = c.draftKey;
  s.newWt = null;
  const check = deferred<{ok: boolean}>();
  s.checkFolder = () => check.promise;
  const sending = s.launch({ ...REQ, message: '/feat add SSO', titleSeed: '/feat add SSO' });
  c.draftKey = s.stageDraftKey = 'threads-stage:ws1:/elsewhere';
  check.resolve({ ok: true });
  assert.equal(await sending, true);
  await tick();
  assert.deepEqual(opened, []);
});

test('delegated questions are activity until the conductor asks for a person', () => {
  const snap = snapshot();
  snap.run.config.delegate_questions_to_ai = true;
  snap.questions = [{ id: 'q', status: 'open', blocking: false }] as never;
  assert.equal(model.flowCounts(snap).openQuestions, 0);
  assert.equal(model.monitorAlerts(snap, 0).questions, 0);
  snap.questions = [{ id: 'q', status: 'open', blocking: true }] as never;
  assert.equal(model.flowCounts(snap).openQuestions, 1);
  assert.equal(model.monitorAlerts(snap, 0).questions, 1);
});

test('performance targets travel independently of model choice and allow clearing a saved speed goal', () => {
  const base = config({ discovery_passes: 2, finding_target: 20, speedup_target: 3 });
  const quick = model.quickFrom(base);
  assert.equal(model.quickOverride(base, quick), undefined);
  Object.assign(quick, { discovery_passes: 5, finding_target: 100, speedup_target: 10 });
  assert.deepEqual(plainOf(model.quickOverride(base, quick)), { discovery_passes: 5, finding_target: 100, speedup_target: 10 });
  assert.deepEqual(plainOf(model.quickOverride(base, { ...model.quickFrom(base), speedup_target: null })), { speedup_target: null });
});

test('timeline uses daemon wall time, counts spans once and treats touching turns as consecutive', () => {
  const { turnTimeline } = loadSource(new URL('../src/modules/factory/flows/factoryModel.ts', import.meta.url), {});
  const at = (ms: number) => new Date(ms).toISOString();
  const agent = (start: number, end: number | null) => ({ started_at: at(start), finished_at: end == null ? null : at(end), last_heartbeat_at: at(12) });
  const snap = {
    run: { created_at: at(0), updated_at: at(10), finished_at: null },
    agents: [agent(1, 4), agent(4, 6), agent(4, 4), agent(9, null), agent(10, null), { started_at: 'missing' }],
  };
  const live = turnTimeline(snap);
  assert.equal(live.elapsed, 12);
  assert.equal(live.peak, 2);
  assert.equal(live.gap, 4);
  assert.equal(live.rows.length, 5);
  const settled = turnTimeline({ ...snap, run: { ...snap.run, finished_at: at(9), updated_at: at(50) } });
  assert.equal(settled.elapsed, 9, 'a later edit cannot lengthen a finished run');
  assert.equal(settled.peak, 1);
  assert.equal(settled.gap, 4);
});

test('the run controls replace only their own background line, leaving other work reachable', () => {
  const { flowRunState } = makeStore();
  const tasks = ['mine', 'other', 'custom', null].map((childSessionId) => ({ childSessionId }));
  const sessions = { get: (id: string) => ({
    meta: { source: id === 'custom' ? 'user' : 'thread_flow', run_id: id === 'other' ? 'run2' : 'run1' },
  }) };
  assert.deepEqual(plainOf(flowRunState.footerTasks(tasks, { runId: 'run1' }, sessions)), tasks.slice(1));
  assert.equal(flowRunState.footerTasks(tasks, null, sessions), tasks);
});

test('portable reports omit the recorder command with local paths and avoid a chopped heading', () => {
  const { flowReportHtml } = loadSource(new URL('../src/modules/factory/flows/flowReport.ts', import.meta.url), {
    './flowModel': model,
    './factoryModel': loadSource(new URL('../src/modules/factory/flows/factoryModel.ts', import.meta.url), {}),
    './flowReportStyle': { reportStyle: '' },
    '../../../lib/plural': plural,
  });
  const snap = snapshot();
  snap.run.title = 'Find expensive…';
  snap.run.prompt = 'Find expensive lookups and remove repeated work.';
  snap.steps = [{ step_key: 'record_cases', title: 'Record', status: 'completed', active_secs: 3, lock_wait_secs: 0,
    output_summary: 'Recorded 3 cases. Standing checks every change must pass: /Users/example/bin/ottod cases replay --from /private/sample' }] as never;
  const report = flowReportHtml(snap);
  assert.match(report, /Recorded 3 cases/);
  assert.match(report, /<h1 [^>]*>Feature Implementation<\/h1>/);
  assert.doesNotMatch(report, /Users\/example|private\/sample|Find expensive…/);
});
