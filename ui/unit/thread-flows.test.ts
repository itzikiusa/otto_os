import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { loadSource } from './sourceHarness.ts';
import { componentFunctions } from './componentFunctions.ts';

// Thread Flows (v0.7.7): semantic status maps, shortcut matching, the live
// event patcher + store (zero polling; resync refetches), preset helpers, and
// IDE's GA label.

const plural = loadSource(new URL('../src/lib/plural.ts', import.meta.url), {});
const model = loadSource(new URL('../src/modules/threads/flows/flowModel.ts', import.meta.url), { '../../../lib/plural': plural });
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

function makeStore(overrides: Record<string, unknown> = {}) {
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
    ...overrides,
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
    busy: false, cmdDismissed: false, prompt: '/review the auth module', flowSlash, isFlowCommand: startComposer.isFlowCommand, files: { list: [] }, stageContext: [], councilOn: false, councilReady: false, composerEl: null,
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
  return componentFunctions(new URL('../src/modules/threads/NewThreadStage.svelte', import.meta.url), ['launch'], {
    targetWs: 'ws-A', scratchActive: false, stageDraftKey: 'k', cwd: '/repo', homePath: '/Users/me',
    newWt: { repo: { id: 'r' }, base: 'main', branch: null }, flowBar, cwdError: '', openInBeside: false,
    auth: { meta: null }, ws: { currentId: 'ws-A' }, api: { get: async () => ({}) },
    makeWorktree: async () => { calls.push('worktree'); return '/repo-wt'; },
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
  emit({ run_id: 'run1', root_session_id: 'sess1', kind: 'question', payload: { id: 'q1', status: 'open' } });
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
  emit({ run_id: 'run-B', root_session_id: 'B', kind: 'question', payload: { id: 'qb', status: 'open' } });
  emit({ run_id: 'run-A', root_session_id: 'A', kind: 'finding', payload: { id: 'fa', status: 'unverified' } });
  const a = model.monitorAlerts(store.snapshotFor('A'), store.seenFindings['run-A']);
  const b = model.monitorAlerts(store.snapshotFor('B'), store.seenFindings['run-B']);
  assert.deepEqual(plainOf(a), { questions: 0, newFindings: 1, ended: false }, "B's question never shows on A");
  assert.deepEqual(plainOf(b), { questions: 1, newFindings: 0, ended: false });
  store.markFindingsSeen('run-A', 1);
  assert.equal(model.monitorAlerts(store.snapshotFor('A'), store.seenFindings['run-A']).newFindings, 0, 'looking at Review clears it');
  emit({ run_id: 'run-A', root_session_id: 'A', kind: 'run', payload: { status: 'completed' } });
  assert.equal(model.monitorAlerts(store.snapshotFor('A'), 1).ended, true);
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
