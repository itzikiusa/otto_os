import { expect, type Locator, type Page, type Route } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import type { TurnItem } from '../src/lib/api/types';

// One run of the flow engine for the specs that follow it in Factory
// (desktop-factory-run) and see its threads in Threads (desktop-threads-factory).
// The flow API and the threads are mocked at the route boundary and /ws/events
// is a mock socket, so nothing launches.

export const TS = '2026-12-04T08:00:00Z';
const BUILTINS: [string, string, string, string][] = [
  ['feature-implementation', 'Feature Implementation', '/feat', 'sparkle'],
  ['performance-optimization', 'Performance Optimization', '/perf', 'zap'],
  ['pr-review-readonly', 'PR Review (read-only)', '/review', 'pr'],
  ['test-coverage', 'Test Coverage', '/tests', 'check'],
  ['bug-hunt-fix', 'Bug Hunt & Fix', '/bugfix', 'bug'],
  ['refactor-migration', 'Refactor / Migration', '/refactor', 'split'],
  ['port-language', 'Port to Another Language', '/port', 'swap'],
  ['security-audit', 'Security Review', '/security', 'shield'],
  ['review-fix-loop', 'Review + Fix Loop', '/fixloop', 'repeat'],
  ['architecture-docs', 'Architecture Docs', '/docs', 'book'],
  ['release-readiness', 'Release Readiness', '/release', 'rocket'],
  ['moonshot', 'Moonshot', '/moonshot', 'target'],
];
const role = { provider: null, model: null, effort: null };
// The built-in pipeline: Understand → Blueprint → Build → Verify → Review → Summary.
const STEPS: [string, string, string][] = [
  ['plan', 'Plan & Architecture', 'plan'],
  ['task_list', 'Blueprint', 'task_list'],
  ['implement', 'Build', 'implement'],
  ['verify', 'Verify', 'verify_gate'],
  ['review', 'Review', 'fix_loop'],
  ['final_summary', 'Summary', 'final_summary'],
];
export function config() {
  return {
    steps: STEPS.map(([key, title, kind]) => ({ key, title, kind, enabled: true, skippable: kind !== 'final_summary', delegate_to_ai: false, multi_model: kind === 'plan', budget_secs: 0, description: title })),
    roles: Object.fromEntries(['planner', 'plan_reviewer', 'implementer', 'task_reviewer', 'lens_reviewer', 'skeptic', 'verifier', 'fixer', 'summarizer'].map((r) => [r, role])),
    extra_planners: [], review_lenses: ['correctness', 'security'], max_parallel_agents: 3, max_worktrees: 3, session_mode: 'new',
    review_fix_iterations: 2, delegate_questions_to_ai: false, require_build_gate_before_review: true, delta_only_rereviews: true,
    shared_context_digest: true, enforce_skill_evals: true, use_heavy_lock: true, default_step_budget_secs: 600, max_total_tokens: null,
    min_free_disk_gb: 20, max_ram_percent: 92, read_only: false, capture_before_after: false, skills: [], instructions: '',
    verify_fix_rounds: 3, pause_after_planning: false, explore_on_miss: false, keep_only_measured_wins: false, min_gain_pct: 5, explore_rounds: 4,
    checks: [],
  };
}

export const RAW_REPLY = JSON.stringify({ tasks: [{ title: 'Verify the rollout', description: 'Check readiness' }] });
export const REFS = 'Steps #1 and #2. See PR #265, issue #42, and owner/repo#99.';

function itemBase(id: string, ordinal: number) {
  return { id, turn_id: null, ordinal, status: 'completed' as const, title: null, started_at: TS, updated_at: TS, completed_at: TS };
}

export interface Mock {
  presets: Record<string, unknown>[];
  answers: Record<string, any>[];
  snapshotGets: number;
  /** Fields laid over the mocked run (a finished run, its report). */
  runPatch: Record<string, unknown>;
  /** The run's checklist (empty: an older run, or one still planning). */
  checks: Record<string, unknown>[];
  /** The run's tasks, when not the one default task. */
  tasks?: Record<string, unknown>[];
  /** The run as the daemon returns it now. */
  snapshot(): Record<string, unknown>;
  send(ev: Record<string, unknown>): void;
  workspaceId: string;
}

export async function setupRun(page: Page, fixture?: 'inbox' | 'replies', title = 'Ship the release notes'): Promise<Mock> {
  const { ctx, base } = await apiCtx();
  const workspaceId = await seedWorkspace(ctx, base);
  await ctx.dispose();
  const sockets: { send(d: string): void }[] = [];
  const m: Mock = {
    presets: BUILTINS.map(([id, name, shortcut, icon]) => ({ id, workspace_id: null, name, description: `${name} flow`, category: 'feature', icon, shortcut, builtin: true, config: config(), created_at: TS, updated_at: TS })),
    answers: [], snapshotGets: 0, runPatch: {}, checks: [], workspaceId, snapshot: () => ({}),
    send: (ev) => sockets.forEach((s) => s.send(JSON.stringify({ type: 'thread_flow_updated', workspace_id: workspaceId, run_id: 'run1', root_session_id: 'flow-root', ...ev }))),
  };
  await page.routeWebSocket('**/ws/events*', (socket) => { sockets.push(socket); });
  const session = { id: 'flow-root', workspace_id: workspaceId, provider: fixture === 'replies' ? 'codex' : 'claude', title, cwd: '/tmp/flows', status: 'idle', access_mode: 'approval-required', created_by: 'root', created_at: TS, last_active_at: TS, last_sequence: 1, parent_id: null, meta: { surface: 'threads', flow_root: true, flow_preset: 'Ship it', run_id: 'run1', read_only: false }, model: null };
  const snapshot = () => ({
    run: { id: 'run1', workspace_id: workspaceId, root_session_id: 'flow-root', preset_id: 'custom-1', preset_name: 'Ship it', title: 'Ship the release notes', prompt: 'build the release notes', cwd: '/tmp/flows', status: fixture === 'inbox' ? 'paused' : 'running', current_step_id: 's3', current_iteration: 0, config: config(), external_links: [], skills: [], instructions: '', metrics: { tokens_in: 1200, tokens_out: 300, tokens_cached: 800, tokens_saved_estimate: 500, lock_wait_secs: 12, heavy_lock_holder: null, heavy_lock_queue_depth: 0, resources: { free_disk_gb: 140, cpu_load_pct: 40, ram_used_pct: 60, warning: null, sampled_at: TS } }, summary_markdown: null, comparison: null, error_message: null, created_by: 'root', created_at: TS, updated_at: TS, finished_at: null, goal: null, pull_requests: [], ...m.runPatch },
    // Understand and Blueprint done, Build running, the rest still to come.
    steps: STEPS.map(([key, title], i) => ({ id: `s${i + 1}`, run_id: 'run1', step_key: key, title, step_order: i + 1, status: i < 2 ? 'completed' : i === 2 ? 'running' : 'pending', delegated_to_ai: false, iteration: 0, budget_secs: 0, active_secs: i <= 2 ? 30 : 0, lock_wait_secs: 0, output_summary: null, started_at: i <= 2 ? TS : null, finished_at: i < 2 ? TS : null })),
    tasks: m.tasks ?? [{ id: 't1', run_id: 'run1', seq: 1, title: 'Draft the changelog', description: 'From merged PRs', owned_files: ['docs/CHANGELOG.md'], status: 'pending', assigned_provider: 'claude', assigned_model: 'opus', assigned_session_id: null, worktree_path: null, required_skills: [], skill_checks: [], review_notes: null, fix_attempts: 0, tokens_used: 0, created_at: TS, updated_at: TS }],
    questions: [], findings: [], agents: [], checks: m.checks,
  });
  m.snapshot = snapshot;
  const json = (r: Route, body: unknown, status = 200) => r.fulfill({ status, contentType: 'application/json', body: JSON.stringify(body) });
  await page.route(/\/api\/v1\/thread-flows\/presets(\?.*)?$/, (r) => json(r, { presets: m.presets }));
  await page.route(/\/api\/v1\/workspaces\/[^/]+\/thread-flows(\?.*)?$/, (r) => {
    const sessionId = new URL(r.request().url()).searchParams.get('session_id');
    const runs = [snapshot().run];
    if (fixture === 'inbox') runs.push({ ...runs[0], id: 'attached-run', root_session_id: 'attached-flow', status: 'waiting_input' });
    return json(r, { runs: runs.filter((run) => !sessionId || run.root_session_id === sessionId) });
  });
  await page.route(/\/api\/v1\/thread-flows\/run1$/, (r) => { m.snapshotGets++; return json(r, snapshot()); });
  await page.route(/\/api\/v1\/thread-flows\/run1\/questions\/([^/]+)\/answer$/, (r) => {
    const body = r.request().postDataJSON();
    m.answers.push(body);
    const id = /questions\/([^/]+)\/answer/.exec(r.request().url())![1];
    return json(r, { id, run_id: 'run1', task_id: null, step_key: 'implement', question: 'Include internal PRs?', context: '', options: ['Yes', 'No'], status: 'answered_user', answer: body.answer, answered_by: 'You', blocking: true, created_at: TS, answered_at: TS });
  });
  const plain = { ...session, id: 'plain-root', title: 'Ordinary thread', provider: 'codex', meta: {} };
  const worker = {
    ...session, id: 'flow-worker', title: 'Running Flow worker', status: 'working',
    meta: { source: 'thread_flow', flow_root: false, root_session_id: session.id, run_id: 'run1' },
  };
  const waiting = { ...worker, id: 'waiting-worker', title: 'Waiting Flow worker', status: 'awaiting_permission' };
  const archived = { ...worker, id: 'archived-worker', title: 'Closed Flow worker', status: 'closed' };
  const history = { ...plain, id: 'closed-plain', title: 'Closed ordinary thread', status: 'closed' };
  const pinned = { ...plain, id: 'pinned-plain', title: 'Pinned ordinary thread', meta: { thread_pinned: true } };
  const attached = { ...plain, id: 'attached-flow', title: 'Existing thread with an attached flow' };
  const rows = fixture === 'inbox' ? [session, plain, worker, waiting, archived, history, pinned, attached] :
    fixture === 'replies' ? [session, plain] : [session];
  await page.route(`**/api/v1/workspaces/${workspaceId}/runtime-sessions`, (r) => json(r, rows));
  await page.route('**/api/v1/runtime-sessions', (r) => json(r, rows));
  for (const row of rows) {
    const items: TurnItem[] = [];
    if (fixture === 'inbox' && row.id === session.id) {
      items.push({ ...itemBase('flow-started', 1), type: 'system_notice', message: 'Thread Flow started' });
    }
    if (fixture === 'replies') {
      items.push({ ...itemBase('json-reply', 1), type: 'assistant_message', message_id: 'json-reply', text: RAW_REPLY, streaming: false });
      items.push({ ...itemBase('references', 2), type: 'assistant_message', message_id: 'references', text: REFS, streaming: false });
    }
    await page.route(`**/api/v1/runtime-sessions/${row.id}`, (r) => json(r, row));
    await page.route(`**/api/v1/runtime-sessions/${row.id}/events**`, (r) => json(r, {
      kind: 'snapshot', snapshot_sequence: row.last_sequence, snapshot: {
        provider_session: { status: 'ready', cwd: row.cwd, model: null, updated_at: TS, last_error: null },
        provider_thread: null, turns: [], turn_items: items, runtime_requests: [], plans: [],
      },
    }));
    await page.route(`**/api/v1/runtime-sessions/${row.id}/draft`, (r) => json(r, { revision: 0, draft: null }));
  }
  if (fixture === 'replies') {
    const repo = {
      id: 'flow-repo', workspace_id: workspaceId, path: session.cwd, name: 'flow-fixture',
      remote_url: 'https://github.com/otto-fixture/flow-fixture.git', provider: 'github',
      git_account_id: null, created_at: TS,
    };
    await page.route(`**/api/v1/workspaces/${workspaceId}/repos/detect`, (r) => json(r, repo));
  }
  await page.addInitScript((id) => {
    localStorage.setItem('otto_workspace', id);
    localStorage.setItem('otto_firstrun_dismissed', '1');
    if (!sessionStorage.getItem('run-init')) {
      sessionStorage.setItem('run-init', '1');
      localStorage.setItem('otto_threads_v1', JSON.stringify({ paneIds: [], focusedSessionId: null, rightOpen: false }));
    }
  }, workspaceId);
  return m;
}


/** A check row as the daemon sends it. */
export function check(id: string, seq: number, fields: Record<string, unknown>): Record<string, unknown> {
  return {
    id, run_id: 'run1', seq, title: id, detail: '', kind: 'command', priority: 'medium', command: null, how: '', expect: '', metric: null,
    source: 'plan', task_ids: ['t1'], status: 'pending', attempts: 0, rounds_allowed: 3, preexisting: false, evidence: [], triage: null, decision: null,
    created_at: TS, updated_at: TS, ...fields,
  };
}
export const evidence = (fields: Record<string, unknown>) => ({ round: 1, kind: 'command', passed: false, summary: '', command: null, exit_code: null, output_tail: '', value: null, files: [], session_id: null, at: TS, ...fields });

/** The run's own page in Factory, on `tab` when given. */
export async function openRun(page: Page, tab?: string, runId = 'run1'): Promise<Locator> {
  await page.goto(`/#/factory/run/${runId}`);
  const monitor = page.getByTestId('thread-flow-monitor');
  await expect(monitor.getByTestId('flow-monitor-tabs')).toBeVisible({ timeout: 45_000 });
  if (tab) await monitor.getByTestId(`flow-tab-${tab}`).click();
  return monitor;
}
