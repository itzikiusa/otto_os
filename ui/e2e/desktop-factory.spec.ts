import { test, expect, type Page, type Route } from '@playwright/test';
import { apiCtx, seedWorkspace } from './seed';
import { expectAccessible, expectNoHorizontalOverflow } from './helpers';

// Factory (slice 1) against mocked routes: the queue, one item needing a
// decision, the new-item modal; light + dark screenshots.
// Screenshots for review only when asked (OTTO_E2E_SHOTS=<dir>).
const SHOTS = process.env.OTTO_E2E_SHOTS;
const TS = new Date(Date.now() - 3_600_000).toISOString();
const STAGES = ['spec', 'plan', 'build', 'verify', 'review', 'ship'];
function row(id: string, key: string, title: string, state: string, stage: string, now: string) {
  const at = STAGES.indexOf(stage);
  return {
    id, key, workspace_id: 'w', title, kind: 'feature', source: { kind: 'manual', ref: null, url: null }, repo_id: 'r1', repo_name: 'otto_os',
    stage, state, now, waiting_on: state === 'waiting' ? 'CI · 2 of 4 checks' : null, open_gates: state === 'needs_you' ? 1 : 0,
    stages: STAGES.map((s, i) => ({ stage: s, status: i < at ? 'done' : i === at ? (state === 'needs_you' ? 'needs_you' : state === 'failing' ? 'failing' : state === 'done' ? 'done' : 'running') : 'pending' })),
    created_by: 'root', created_at: TS, updated_at: TS, finished_at: state === 'done' ? TS : null, elapsed_secs: 2280, active_secs: 1500,
    cost: { usd: 4.1, estimated: true, tokens_in: 120000, tokens_out: 30000, as_of: TS }, pr: null, rev: 3,
  };
}
const ROWS = [
  row('i1', 'F-142', 'Edit cluster: replace the stored kubeconfig', 'needs_you', 'review', 'One review finding needs your call'),
  row('i2', 'F-139', 'Cluster list updates live on other devices', 'running', 'build', '3 agents working · wiring the change event'),
  row('i3', 'F-137', 'Command palette: search 100k items under 50 ms', 'failing', 'verify', '1 of 6 checks failing · fix attempt 2 of 3'),
  row('i4', 'F-131', 'Fewer git spawns in branches and refs', 'waiting', 'ship', 'Waiting for CI'),
  row('i5', 'F-128', 'API client: keep open tabs across restarts', 'done', 'ship', 'Pull request opened'),
];
/** Items only some tests list. */
const MORE = [
  row('i6', 'F-120', 'Rename the export command', 'failed', 'plan', 'An agent finished without the report Otto asked for, also when asked again.'),
  row('i7', 'F-119', 'Drop the legacy importer', 'stopped', 'build', 'Stopped'),
  row('i9', 'F-117', 'Export: add a dry run', 'needs_you', 'verify', 'A check needs your decision'),
  row('i8', 'F-118', 'Tidy the meeting notes', 'queued', 'spec', 'Queued: not started yet'),
];
const SUMMARY: Record<string, string> = {
  spec: 'Agreed: one context per cluster after an edit.',
  plan: 'Two tasks: write-then-rename, and a regression test.',
  build: '42 lines added in the store, 9 removed.',
  verify: '6 of 6 checks passed on the integrated change.',
  review: 'One finding left for you.',
  ship: 'Pull request opened.',
};
function detail(r: (typeof ROWS)[number]) {
  return {
    ...r, request: 'When I edit a cluster, replace the stored kubeconfig instead of appending a second context.', depth: 'standard', autonomy: 'ask_before_ship',
    base_branch: 'main', branch: 'factory/F-142', flow_run_id: 'run1', thread_session_id: null, error: null, estimate: null,
    stage_info: r.stages.map((s) => ({ ...s, started_at: s.status === 'pending' ? null : TS, finished_at: s.status === 'done' ? TS : null, active_secs: 300, summary: s.status === 'done' ? SUMMARY[s.stage] : null })),
    gates: r.state === 'needs_you' ? [{ id: 'g1', stage: 'review', kind: 'finding', title: 'One review finding needs your call', body: 'The old kubeconfig is deleted before the new one is written. A crash in between loses both.',
      ref: null, actions: [{ id: 'fix', label: 'Fix it', style: 'primary', effect: 'Adds one write-then-rename and a test, re-runs 5 checks (≈4 min)' }, { id: 'accept', label: 'Accept as a known issue', style: 'default', effect: 'Listed under known issues in the pull request' }],
      status: 'open', created_at: TS, resolved_at: null, resolved_by: null, resolution: null }] : [],
    criteria: [{ id: 'c1', text: 'Editing a cluster leaves exactly one context', status: 'met', check_ids: ['k1'] }],
    questions: [{ id: 'q1', text: 'Keep a backup of the old file?', why: null, blocking: false, status: 'answered', answer: 'No.', answered_by: 'you', answered_by_name: null, asked_at: TS }],
    plan: { approach: 'Write the new file beside the old one, then rename.', risks: ['Windows paths'], tasks: [{ id: 't1', title: 'Replace on edit', files: ['crates/otto-k8s/src/store.rs'], owner: 'Builder', provider: 'claude', status: 'done' }] },
    changes: { base: 'main', files: [{ path: 'crates/otto-k8s/src/store.rs', additions: 42, deletions: 9, status: 'modified', task_id: 't1' }], additions: 42, deletions: 9 },
    checks: [{ id: 'k1', title: 'Store unit tests', criterion_id: 'c1', task_ids: [], kind: 'command', command: 'cargo test -p otto-k8s store::', status: 'passed', run_by: 'otto', exit_code: 0, duration_secs: 34, output_tail: 'test result: ok. 12 passed', preexisting: false, blocked_reason: null, at: TS }],
    attempts: [], findings: [{ id: 'f1', severity: 'major', title: 'Not atomic', claim: 'Delete happens before write.', file: 'crates/otto-k8s/src/store.rs', line: 88, excerpt: { start_line: 88, lines: ['fs::remove_file(&path)?;'] }, status: 'open', status_note: null, reviewer: 'Codex · gpt-5' }],
    agents: r.state === 'running' ? [{ id: 'a1', role: 'Lead', provider: 'Claude Code', model: 'opus', task_id: null, task_title: 'Wire the event', status: 'working', activity: 'editing crates/otto-k8s/src/live.rs', last_message: 'Adding the event emit after the write.', quiet_secs: 10, active_secs: 360, budget_secs: 1200, session_id: 's1', stage: 'build' }] : [],
    log: [{ at: TS, by: 'otto', by_name: null, text: 'Started from a thread.', stage: 'spec' }], result: null,
    ...EXTRA[r.id],
  };
}
const EXTRA: Record<string, Record<string, unknown>> = {
  i3: {
    attempts: [{ n: 1, at: TS, summary: 'Cached the tokenized names.', failing_check_ids: ['k2'], metric: 'p95 68 ms' }, { n: 2, at: TS, summary: 'Moved scoring off the main thread.', failing_check_ids: ['k2'], metric: 'p95 61 ms' }],
    checks: [{ id: 'k2', title: 'p95 under 50 ms for 100k items', criterion_id: null, task_ids: [], kind: 'command', command: 'npm run bench -- commandSearch --items 100000 --runs 30', status: 'failed', run_by: 'agent', exit_code: 1, duration_secs: 34, output_tail: 'p95 61.2 ms  target 50 ms\nFAIL', preexisting: false, blocked_reason: null, at: TS },
      { id: 'k3', title: 'Unit suite', criterion_id: null, task_ids: [], kind: 'command', command: 'npm run test:unit', status: 'passed', run_by: 'otto', exit_code: 0, duration_secs: 48, output_tail: null, preexisting: false, blocked_reason: null, at: TS }],
    gates: [{ id: 'g3', stage: 'verify', kind: 'check_decision', title: 'p95 is still 11 ms over the target', body: 'Two attempts got it from 68 ms to 61 ms.', ref: null,
      actions: [{ id: 'again', label: 'Try once more', style: 'primary', effect: 'One more build and verify round (≈6 min)' }, { id: 'waive', label: 'Accept 61 ms', style: 'default', effect: 'Listed as a known issue' }], status: 'open', created_at: TS, resolved_at: null, resolved_by: null, resolution: null }],
  },
  i4: { gates: [{ id: 'g4', stage: 'ship', kind: 'open_pr', title: 'Ready to open a pull request', body: 'Review is clean.', ref: null, actions: [{ id: 'open_pr', label: 'Open pull request…', style: 'primary', effect: 'Shows the preview first; nothing is sent until you confirm' }], status: 'open', created_at: TS, resolved_at: null, resolved_by: null, resolution: null }] },
  i5: { pr: { number: 319, url: 'https://example.com/pr/319', state: 'open', title: 'API client: keep open tabs' },
    result: { outcome: 'done', summary: 'Open API client tabs now come back after a restart.', criteria_met: 3, criteria_total: 3, checks_passed: 6, checks_total: 6, findings_fixed: 2, findings_accepted: 1, findings_open: 0, known_issues: ['Tabs over 2 MB are not restored.'], not_done: [], how_to_try: 'Open two tabs, quit Otto, open it again.', finished_at: TS } },
};

const RESULT = { criteria_met: 0, criteria_total: 0, checks_passed: 0, checks_total: 0, findings_fixed: 0, findings_accepted: 0, findings_open: 0, known_issues: [], not_done: [], how_to_try: null, finished_at: TS };
Object.assign(EXTRA, {
  // As the daemon reports a run that asked, planned and is stuck on a check.
  i9: {
    changes: { base: 'main', files: [], additions: 0, deletions: 0 },
    questions: [
      { id: 'q1', text: 'Count the rows in a dry run?', why: 'It needs one query.', blocking: true, status: 'open', answer: null, answered_by: null, answered_by_name: null, asked_at: TS },
      { id: 'q2', text: 'Review the checklist, then continue', why: 'Pause after planning is on.', blocking: true, status: 'answered', answer: 'Continue', answered_by: 'you', answered_by_name: 'Dana', asked_at: TS },
    ],
    plan: { approach: '**Goal:** show what it would write.\n\n1. Export\n2. Command line', risks: [], tasks: [{ id: 't1', title: 'Add the flag', files: ['src/export.js'], owner: 'lead', provider: null, status: 'pending' }, { id: 't2', title: 'Fix review findings', files: ['.'], owner: 'Review · task-1-0', provider: 'claude', status: 'done' }] },
    checks: [
      { id: 'k1', title: 'A dry run writes nothing', criterion_id: null, task_ids: [], kind: 'command', command: 'node test/export.test.js', status: 'blocked', run_by: 'otto', exit_code: 1, duration_secs: 1, output_tail: 'Error: ENOENT, mkdir /nowhere', preexisting: false, blocked_reason: 'Needs a decision', at: TS },
      { id: 'k2', title: 'The flag is checked first', criterion_id: null, task_ids: [], kind: 'manual', command: null, status: 'passed', run_by: 'agent', exit_code: null, duration_secs: null, output_tail: null, preexisting: false, blocked_reason: null, at: TS },
    ],
    attempts: [{ n: 1, at: TS, summary: 'Round 1: 1 of 2 checks passed', failing_check_ids: ['k1'], metric: null }],
    findings: [{ id: 'f1', severity: 'major', title: 'The folder is still created', claim: 'mkdir runs first.', file: 'src/export.js', line: 6, excerpt: { start_line: 5, lines: ['', '  fs.mkdirSync(dir);'] }, status: 'fixed', status_note: 'The flag is checked first now.', reviewer: 'correctness · claude · opus' }],
    gates: [
      { id: 'g9', stage: 'verify', kind: 'check_decision', title: 'A check needs your decision: A dry run writes nothing', body: '', ref: { type: 'check', id: 'k1' }, actions: [{ id: 'fix', label: 'Keep fixing', style: 'primary' }], status: 'open', created_at: TS, resolved_at: null, resolved_by: null, resolution: null },
      { id: 'g8', stage: 'plan', kind: 'approve_plan', title: 'Approve the plan', body: '', ref: { type: 'question', id: 'q2' }, actions: [], status: 'resolved', created_at: TS, resolved_at: TS, resolved_by: 'Dana', resolution: 'Approve plan' },
    ],
  },
  i6: { error: 'An agent finished without the report Otto asked for, also when asked again.', result: { ...RESULT, outcome: 'failed', summary: "Markdown\n\n---\n\n## Run failed\n\n**Why it stopped:** An agent finished without the report Otto asked for.\n\n**Next:** Fix the cause above and start a new run; the integrated work stays on `factory/F-120`." } },
  i7: {
    stages: STAGES.map((stage, i) => ({ stage, status: i < 2 ? 'done' : 'skipped' })),
    stage_info: STAGES.map((stage, i) => ({ stage, status: i < 2 ? 'done' : 'skipped', started_at: i < 3 ? TS : null, finished_at: TS, active_secs: i < 3 ? 60 : 0, summary: null })),
    log: [{ at: TS, by: 'you', by_name: 'Dana', text: 'Stopped: not needed any more', stage: null }],
    elapsed_secs: 7200, active_secs: 180, result: { ...RESULT, outcome: 'stopped', summary: 'Stopped by a person.' },
  },
  i8: { folder: '/tmp/meeting-notes', repo_id: null, repo_name: 'meeting-notes', branch: null, base_branch: null, flow_run_id: null, held: true, stage_info: STAGES.map((stage) => ({ stage, status: 'pending', started_at: null, finished_at: null, active_secs: 0, summary: null })) },
});

interface Mock { gateCalls: unknown[]; prCalls: unknown[]; failList: boolean; send(ev: Record<string, unknown>): void }
async function setup(page: Page, opts: { fail?: boolean; empty?: boolean; blocked?: boolean; more?: boolean } = {}): Promise<Mock> {
  const { ctx, base } = await apiCtx();
  await seedWorkspace(ctx, base);
  await ctx.dispose();
  const sockets: { send(d: string): void }[] = [];
  await page.routeWebSocket('**/ws/events*', (ws) => { sockets.push(ws); });
  const m: Mock = { gateCalls: [], prCalls: [], failList: !!opts.fail, send: (ev) => sockets.forEach((x) => x.send(JSON.stringify(ev))) };
  const resolved = new Set<string>();
  const json = (r: Route, body: unknown, status = 200) => r.fulfill({ status, contentType: 'application/json', body: JSON.stringify(body) });
  await page.route(/\/api\/v1\/workspaces\/[^/]+\/factory\/items(\?.*)?$/, (r) => (m.failList ? json(r, { error: 'The daemon is restarting' }, 503) : json(r, { items: opts.empty ? [] : opts.more ? [...ROWS, ...MORE.map((r) => ({ ...r, ...(r.id === 'i8' ? { held: true } : {}) }))] : ROWS })));
  const item = (id: string) => {
    const d = detail([...ROWS, ...MORE].find((x) => x.id === id) ?? ROWS[0]) as Record<string, any>;
    if (resolved.has(id)) { d.gates = []; d.state = 'running'; d.rev = 9; }
    return d;
  };
  await page.route(/\/api\/v1\/factory\/items\/[^/?]+$/, (r) => json(r, item(r.request().url().split('/').pop()!)));
  await page.route(/\/api\/v1\/factory\/items\/([^/]+)\/gates\/[^/]+$/, (r) => {
    const id = r.request().url().split('/items/')[1].split('/')[0];
    m.gateCalls.push(r.request().postDataJSON());
    resolved.add(id);
    return json(r, item(id));
  });
  await page.route(/\/api\/v1\/factory\/items\/[^/]+\/diff(\?.*)?$/, (r) => json(r, { base: 'main', files: [], patch: '@@ -86,3 +86,4 @@\n fn replace(path: &Path) {\n-    fs::remove_file(&path)?;\n+    let tmp = path.with_extension(\"tmp\");\n+    fs::rename(&tmp, path)?;\n }\n' }));
  // What the daemon returns: an own-branch run's pull request is its branch,
  // so `blocked_files` is empty; a run from before own branches can list files
  // that mix the person's edits with the run's, and then `can_open` is false
  // with the reason (otto-factory detail.rs).
  await page.route(/\/api\/v1\/factory\/items\/[^/]+\/pull-request\/preview$/, (r) => json(r, {
    repository: 'itzik/otto_os', base: 'main', head: 'factory/F-131', head_guard: 'abc123', title: 'Fewer git spawns in branches and refs', body: '## Done means\n- One spawn per refresh',
    files: [{ path: 'crates/otto-git/src/refs.rs', additions: 30, deletions: 12, status: 'modified', task_id: null }], visibility: 'Everyone with access to itzik/otto_os',
    ...(opts.blocked
      ? { blocked_files: ['crates/otto-git/src/refs.rs'], can_open: false, reason: 'Some files mix your own edits with the run\'s; commit or revert them first' }
      : { blocked_files: [], can_open: true, reason: null }),
  }));
  await page.route(/\/api\/v1\/factory\/items\/[^/]+\/pull-request$/, (r) => {
    m.prCalls.push(r.request().postDataJSON());
    const d = item('i4');
    d.pr = { number: 412, url: 'https://example.com/pr/412', state: 'draft', title: 'Fewer git spawns in branches and refs' };
    d.rev = 10;
    return json(r, d);
  });
  return m;
}

// Animations off: a switch caught mid-transition reads as the wrong state.
const shot = async (page: Page, name: string): Promise<void> => {
  if (SHOTS) await page.screenshot({ path: `${SHOTS}/${name}.png`, animations: 'disabled' });
};
const openRow = (page: Page, key: string) => page.getByTestId(`queue-row-${key}`).locator('button.tr-main').click();

for (const scheme of ['light', 'dark'] as const) {
  test(`factory queue, board, item and new item (${scheme})`, async ({ page }) => {
    await page.emulateMedia({ colorScheme: scheme });
    await setup(page);
    await page.goto('/#/factory');
    await expect(page.getByTestId('queue-group-needs')).toBeVisible({ timeout: 20_000 });
    await expect(page.getByTestId('queue-group-progress')).toBeVisible();
    await shot(page, `queue-${scheme}`);
    await page.getByRole('button', { name: 'Board', exact: true }).click();
    await expect(page.getByTestId('factory-board')).toBeVisible();
    await shot(page, `board-${scheme}`);
    await page.getByRole('button', { name: 'Queue', exact: true }).click();
    await openRow(page, 'F-142');
    await expect(page.getByTestId('gate-card')).toBeVisible();
    await shot(page, `item-review-${scheme}`);
    await page.getByTestId('stage-row-spec').click();
    await expect(page.getByTestId('gate-strip')).toBeVisible();
    await shot(page, `item-spec-${scheme}`);
    await page.getByTestId('stage-row-build').click();
    await expect(page.getByTestId('build-patch').locator('text=fs::rename')).toBeVisible();
    await shot(page, `item-build-${scheme}`);
    await page.goto('/#/factory');
    await page.getByTestId('factory-new').click();
    await expect(page.getByTestId('factory-new-form')).toBeVisible();
    await shot(page, `new-${scheme}`);
  });
}

test('resolving a gate sends its action and the card leaves', async ({ page }) => {
  const m = await setup(page);
  await page.goto('/#/factory/i1');
  await expect(page.getByTestId('gate-card')).toBeVisible({ timeout: 20_000 });
  await expect(page.getByText('Adds one write-then-rename and a test')).toBeVisible();
  await page.getByTestId('gate-action-fix').click();
  await expect(page.getByTestId('gate-card')).toHaveCount(0);
  expect(m.gateCalls).toEqual([{ action: 'fix' }]);
});

test('live agents show time, activity and the direction box', async ({ page }) => {
  await setup(page);
  await page.goto('/#/factory/i2');
  const agent = page.getByTestId('agent-now-a1');
  await expect(agent).toBeVisible({ timeout: 20_000 });
  await expect(agent).toContainText('6m of 20m');
  await expect(agent).toContainText('editing crates/otto-k8s/src/live.rs');
  await expect(page.getByPlaceholder('Tell the lead…')).toBeVisible();
  await shot(page, 'item-live-light');
});

test('a failing item opens on Verify with attempts, the stop rule and its gate', async ({ page }) => {
  await setup(page);
  await page.goto('/#/factory/i3');
  await expect(page.getByTestId('view-verify')).toBeVisible({ timeout: 20_000 });
  await expect(page.getByTestId('attempt-2')).toContainText('p95 61 ms');
  await expect(page.getByTestId('stop-rule')).toBeVisible();
  await expect(page.getByTestId('gate-action-again')).toBeVisible();
  await expect(page.getByText('Run by the agent, observed by Otto')).toBeVisible();
  await shot(page, 'item-verify-failing-light');
});

test('the pull request sheet says where, what and who, then opens with the head guard', async ({ page }) => {
  const m = await setup(page);
  await page.goto('/#/factory/i4');
  await page.getByTestId('stage-row-ship').click();
  // One way in: the gate's own button, not a second one under it.
  await expect(page.getByTestId('ship-open-sheet')).toHaveCount(0);
  await page.getByTestId('gate-action-open_pr').click();
  const sheet = page.getByTestId('pr-sheet');
  await expect(sheet).toContainText('main ← factory/F-131');
  await expect(sheet).toContainText('Everyone with access to itzik/otto_os');
  await expect(page.getByTestId('pr-blocked')).toHaveCount(0);
  const draft = page.getByRole('switch', { name: 'Open as a draft' });
  await expect(draft).toHaveAttribute('aria-checked', 'false');
  await expect(page.getByTestId('pr-open')).toHaveText('Open pull request');
  await draft.click();
  // The switch and the button agree.
  await expect(draft).toHaveAttribute('aria-checked', 'true');
  await expect(page.getByTestId('pr-open')).toHaveText('Open draft pull request');
  await shot(page, 'pr-sheet-light');
  await page.getByTestId('pr-open').click();
  await expect(page.getByTestId('view-ship')).toContainText('#412');
  await expect(page.getByTestId('view-ship')).toContainText('Otto does not merge');
  expect(m.prCalls).toEqual([{ title: 'Fewer git spawns in branches and refs', body: '## Done means\n- One spawn per refresh', draft: true, head_guard: 'abc123' }]);
});

test('files that mix your edits with the run\'s block the pull request, with the reason', async ({ page }) => {
  const m = await setup(page, { blocked: true });
  await page.goto('/#/factory/i4');
  await page.getByTestId('stage-row-ship').click();
  await page.getByTestId('gate-action-open_pr').click();
  const blocked = page.getByTestId('pr-blocked');
  await expect(blocked).toContainText('mix your own edits with the run’s');
  await expect(blocked).toContainText('crates/otto-git/src/refs.rs');
  await expect(page.getByTestId('pr-reason')).toContainText('commit or revert them first');
  await expect(page.getByTestId('pr-open')).toBeDisabled();
  await shot(page, 'pr-sheet-blocked-light');
  expect(m.prCalls).toEqual([]);
});

test('a finished item opens on its Result', async ({ page }) => {
  await setup(page);
  await page.goto('/#/factory/i5');
  const r = page.getByTestId('result-summary');
  await expect(r).toBeVisible({ timeout: 20_000 });
  await expect(r).toContainText('6 of 6');
  await expect(r).toContainText('Tabs over 2 MB are not restored.');
  // A done run cannot be restarted: the Result offers no retry.
  await expect(page.getByTestId('result-continue')).toHaveCount(0);
  await shot(page, 'item-result-light');
});

test('empty queue offers one action', async ({ page }) => {
  await setup(page, { empty: true });
  await page.goto('/#/factory');
  await expect(page.getByText('No work items yet')).toBeVisible({ timeout: 20_000 });
  await expect(page.getByTestId('factory-new')).toHaveCount(0);
  await shot(page, 'empty-light');
});

test('a failed load shows inline with Retry, and Retry recovers', async ({ page }) => {
  const m = await setup(page, { fail: true });
  await page.goto('/#/factory');
  await expect(page.getByTestId('load-error')).toBeVisible({ timeout: 20_000 });
  await shot(page, 'error-light');
  m.failList = false;
  await page.getByTestId('load-error').getByRole('button', { name: 'Retry' }).click();
  await expect(page.getByTestId('queue-group-needs')).toBeVisible();
});

test('phone width: queue and item have no horizontal scroll', async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await setup(page);
  await page.goto('/#/factory');
  await expect(page.getByTestId('queue-group-needs')).toBeVisible({ timeout: 20_000 });
  await expectNoHorizontalOverflow(page);
  await shot(page, 'phone-queue');
  await page.goto('/#/factory/i3');
  await expect(page.getByTestId('view-verify')).toBeVisible();
  await expectNoHorizontalOverflow(page);
  await shot(page, 'phone-item');
});

for (const scheme of ['light', 'dark'] as const) {
  test(`axe: queue and item have no serious violations (${scheme})`, async ({ page }) => {
    await page.emulateMedia({ colorScheme: scheme });
    await setup(page);
    await page.goto('/#/factory');
    await expect(page.getByTestId('queue-group-needs')).toBeVisible({ timeout: 20_000 });
    const q = await expectAccessible(page, { key: 'factory' });
    expect(q.filter((v) => v.impact === 'serious' || v.impact === 'critical').map((v) => v.id)).toEqual([]);
    await page.goto('/#/factory/i3');
    await expect(page.getByTestId('view-verify')).toBeVisible();
    const it = await expectAccessible(page, { key: 'factory' });
    expect(it.filter((v) => v.impact === 'serious' || v.impact === 'critical').map((v) => `${v.id}: ${v.nodes.map((n) => n.target).join(' ')}`)).toEqual([]);
  });
}

test('a failed item: its report is drawn, one verb continues it, on the row and in the Result', async ({ page }) => {
  await setup(page, { more: true });
  const controls: unknown[] = [];
  await page.route(/\/api\/v1\/factory\/items\/i6\/control$/, (r) => { controls.push(r.request().postDataJSON()); return r.fulfill({ status: 409, contentType: 'application/json', body: '{"error":"no"}' }); });
  await page.goto('/#/factory');
  await page.getByTestId('queue-continue-F-120').click({ timeout: 20_000 });
  await expect.poll(() => controls).toEqual([{ action: 'retry' }]);
  await openRow(page, 'F-120');
  const result = page.getByTestId('result-summary');
  await expect(result.getByRole('heading', { name: 'Run failed' })).toBeVisible();
  await expect(result.getByTestId('result-continue')).toHaveText('Continue');
  const report = result.getByTestId('result-report');
  await expect(report).toContainText('then press Continue');
  await expect(report).not.toContainText('**');
  await expect(report).not.toContainText('start a new run');
  expect((await report.innerText()).trim().startsWith('Markdown')).toBe(false);
  await shot(page, 'item-failed-light');
});

test('a stopped item says who stopped it, calmly, and which stage it stood in', async ({ page }) => {
  await setup(page, { more: true });
  await page.goto('/#/factory/i7');
  const reason = page.getByTestId('result-reason');
  await expect(reason).toHaveText('Dana stopped this: not needed any more', { timeout: 20_000 });
  await expect(reason).toHaveClass(/calm/);
  await expect(page.getByTestId('result-summary')).not.toContainText('No reason was recorded');
  await expect(page.getByTestId('stage-row-build')).toContainText('Stopped');
  await expect(page.getByTestId('stage-row-review')).toContainText('Not started');
  await expect(page.getByTestId('stage-rail')).not.toContainText('Skipped');
  // The time agents worked, not the two hours since it was created.
  await expect(page.locator('.facts')).toContainText('Working time');
  await expect(page.locator('.facts')).toContainText('3m');
  await shot(page, 'item-stopped-light');
});

test('a folder outside Git: no branch and no pull request are promised', async ({ page }) => {
  await setup(page, { more: true });
  await page.goto('/#/factory/i8');
  await expect(page.locator('.facts')).toContainText('Changes files directly', { timeout: 20_000 });
  await expect(page.locator('.facts')).not.toContainText('branch');
  await page.getByTestId('stage-row-ship').click();
  await expect(page.getByTestId('view-ship')).toContainText('not in Git');
  await expect(page.getByTestId('ship-open-sheet')).toHaveCount(0);
});

for (const [width, height] of [[1100, 800], [917, 750], [760, 700]] as const) {
  test(`at ${width} px the content starts at the top, beside or under the stages`, async ({ page }) => {
    await page.setViewportSize({ width, height });
    await setup(page);
    await page.goto('/#/factory/i2');
    const view = page.getByTestId('view-build');
    await expect(view).toBeVisible({ timeout: 20_000 });
    const top = (await view.boundingBox())!.y;
    expect(top).toBeLessThan(height / 3);
    await expectNoHorizontalOverflow(page);
    await shot(page, `item-${width}-light`);
  });
}

test('the arrow keys walk the queue, and Return opens a row', async ({ page }) => {
  await setup(page);
  await page.goto('/#/factory');
  const main = (key: string) => page.getByTestId(`queue-row-${key}`).locator('button.tr-main');
  await main('F-142').focus({ timeout: 20_000 });
  await page.keyboard.press('ArrowDown');
  await expect(main('F-137')).toBeFocused();
  await page.keyboard.press('End');
  await expect(main('F-128')).toBeFocused();
  await page.keyboard.press('Home');
  await expect(main('F-142')).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(page.getByTestId('gate-card')).toBeVisible();
});

test('a run with real content: each stage says what it holds, and why it asks', async ({ page }) => {
  await setup(page, { more: true });
  await page.setViewportSize({ width: 1200, height: 750 });
  await page.goto('/#/factory/i9');
  // The gate says why it asks, and the check it is about is open below it.
  await expect(page.getByTestId('gate-card')).toContainText('“node test/export.test.js” ended with exit code 1');
  const verify = page.getByTestId('view-verify');
  await expect(verify).toContainText('Error: ENOENT, mkdir /nowhere');
  await expect(verify).toContainText('Judged by an agent');
  await expect(verify).not.toContainText('Checked by a person');
  await expect(verify).toContainText('Attempt 1');
  await expect(verify).not.toContainText('Round 1');
  await shot(page, 'real-verify');

  // The rail stays in reach, and another view starts at its top.
  const body = page.locator('.item-body');
  await body.evaluate((el) => { el.scrollTop = 400; });
  await expect(page.getByTestId('stage-row-spec')).toBeInViewport();
  await page.getByTestId('stage-row-spec').click();
  await expect.poll(() => body.evaluate((el) => el.scrollTop)).toBe(0);
  const spec = page.getByTestId('view-spec');
  await expect(spec).toContainText('Count the rows in a dry run?');
  await expect(spec).not.toContainText('Review the checklist');

  await page.getByTestId('stage-row-plan').click();
  const plan = page.getByTestId('view-plan');
  await expect(plan.locator('strong', { hasText: 'Goal:' })).toBeVisible();
  await expect(plan.getByTestId('plan-checks')).toContainText('node test/export.test.js');
  await expect(plan).not.toContainText('lead');
  await expect(plan).toContainText('Any file of the repository');

  // Built, but the daemon lists no files: never "nothing changed".
  await page.getByTestId('stage-row-build').click();
  await expect(page.getByTestId('build-empty')).toContainText('Its work is on branch factory/F-142');

  await page.getByTestId('stage-row-review').click();
  const review = page.getByTestId('view-review');
  await expect(review.locator('.c-line.at')).toHaveText(/6\s*fs\.mkdirSync/);
  await expect(review).toContainText('Raised by the correctness review · Claude Code · opus');
  await expect(review).toContainText('The flag is checked first now.');
  await shot(page, 'real-review');
});
