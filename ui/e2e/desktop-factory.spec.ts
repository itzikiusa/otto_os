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

/** The run behind an item, as `GET /thread-flows/{id}` returns the parts the page reads. */
function snapshot(over: { run?: object; tasks?: object[]; checks?: object[] }) {
  return {
    run: { id: 'run1', title: 'Run', status: 'running', cwd: '/Users/me/code/otto_os', branch: 'factory/F-142', base_branch: 'main', review_scores: [], outcome: null, finished_at: null, created_at: TS, updated_at: TS, ...over.run },
    steps: [], tasks: over.tasks ?? [], questions: [], findings: [], agents: [], checks: over.checks ?? [],
  };
}
const ranCheck = (id: string, title: string, o: object) => ({ id, title, status: 'failed', attempts: 0, rounds_allowed: 3, task_ids: [], detail: '', how: '', expect: null, command: null, evidence: [], ...o });
const failedAt = (round: number, summary: string, o: object = {}) => ({ round, kind: 'command', passed: false, summary, command: null, exit_code: null, output_tail: '', value: null, files: [], session_id: null, at: TS, ...o });

interface Mock { gateCalls: unknown[]; prCalls: unknown[]; failList: boolean; send(ev: Record<string, unknown>): void }
async function setup(page: Page, opts: { fail?: boolean; empty?: boolean; blocked?: boolean; more?: boolean; run?: object; list?: object; items?: Record<string, object> } = {}): Promise<Mock> {
  const { ctx, base } = await apiCtx();
  await seedWorkspace(ctx, base);
  await ctx.dispose();
  const sockets: { send(d: string): void }[] = [];
  await page.routeWebSocket('**/ws/events*', (ws) => { sockets.push(ws); });
  const m: Mock = { gateCalls: [], prCalls: [], failList: !!opts.fail, send: (ev) => sockets.forEach((x) => x.send(JSON.stringify(ev))) };
  const resolved = new Set<string>();
  const json = (r: Route, body: unknown, status = 200) => r.fulfill({ status, contentType: 'application/json', body: JSON.stringify(body) });
  await page.route(/\/api\/v1\/workspaces\/[^/]+\/factory\/items(\?.*)?$/, (r) => (m.failList ? json(r, { error: 'The daemon is restarting' }, 503) : json(r, { items: opts.empty ? [] : opts.more ? [...ROWS, ...MORE.map((r) => ({ ...r, ...(r.id === 'i8' ? { held: true } : {}) }))] : ROWS, ...opts.list })));
  if (opts.run) await page.route(/\/api\/v1\/thread-flows\/run1$/, (r) => json(r, opts.run));
  const item = (id: string) => {
    const d = detail([...ROWS, ...MORE].find((x) => x.id === id) ?? ROWS[0]) as Record<string, any>;
    Object.assign(d, opts.items?.[id]);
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

test('a push Git refuses is said in the sheet, in plain words, with what Git said behind it', async ({ page }) => {
  await setup(page);
  const raw = "upstream: git push failed: remote: Permission to itzik/otto_os.git denied to dana.\nfatal: unable to access 'https://github.com/itzik/otto_os.git/': The requested URL returned error: 403";
  await page.route(/\/api\/v1\/factory\/items\/[^/]+\/pull-request$/, (r) => r.fulfill({ status: 502, contentType: 'application/json', body: JSON.stringify({ code: 'upstream', message: raw }) }));
  await page.goto('/#/factory/i4');
  await page.getByTestId('gate-action-open_pr').click({ timeout: 20_000 });
  await page.getByTestId('pr-open').click();
  const failure = page.getByTestId('pr-failure');
  await expect(failure).toBeVisible();
  await expect(failure).toContainText('The Git host refused the sign-in');
  await expect(failure.getByText('fatal: unable to access')).toBeHidden();
  await expect(page.locator('.toast')).toHaveCount(0);
  await shot(page, 'pr-failure');
  await failure.getByText('What Git said').click();
  await expect(failure.getByText('fatal: unable to access')).toBeVisible();
});

test('a repository without a remote: no pull request is offered, with the reason and the way to bring the work home', async ({ page }) => {
  await setup(page, { run: snapshot({ run: { status: 'completed' } }), items: {
    // As the daemon asks when no pull request can be opened.
    i4: { branch: 'factory/F-131', pull_request: { can_open: false, reason: 'The repository has no remote named origin' }, gates: [{ id: 'g4', stage: 'ship', kind: 'open_pr', title: 'Ready for you to look at', body: '6 of 6 checks passed; 0 known issues. The repository has no remote named origin.', ref: null, actions: [{ id: 'finish', label: 'Finish', style: 'primary', effect: 'Marks the item done; the changes are on branch factory/F-131' }], status: 'open', created_at: TS, resolved_at: null, resolved_by: null, resolution: null }] },
    i5: { pr: null, branch: 'factory/F-128' } } });
  await page.goto('/#/factory/i4');
  await expect(page.getByTestId('gate-card')).toContainText('has no remote', { timeout: 20_000 });
  await expect(page.getByTestId('gate-action-open_pr')).toHaveCount(0);
  await expect(page.getByTestId('ship-cmd-merge')).toHaveText('git -C /Users/me/code/otto_os merge factory/F-131');
  await shot(page, 'ship-no-remote');
  // Finished without one: where it is, and nothing about opening one.
  await page.goto('/#/factory/i5');
  await page.getByTestId('stage-row-ship').click();
  await expect(page.getByTestId('ship-where')).toContainText('Finished without a pull request');
  await expect(page.getByTestId('ship-cmd-look')).toContainText('factory/F-128');
  await expect(page.getByTestId('view-ship')).not.toContainText(/can be opened|open the pull request/);
});

test('files that mix your edits with the run\'s block the pull request, with the reason', async ({ page }) => {
  const m = await setup(page, { blocked: true });
  await page.goto('/#/factory/i4');
  await page.getByTestId('stage-row-ship').click();
  await page.getByTestId('gate-action-open_pr').click();
  const why = page.getByTestId('pr-blocked');
  await expect(why).toContainText('Commit or revert them');
  await expect(why).toContainText('crates/otto-git/src/refs.rs');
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
  await expect(reason).toContainText('Dana stopped this: not needed any more', { timeout: 20_000 });
  await expect(reason).toHaveClass(/calm/);
  await expect(page.getByTestId('result-summary')).not.toContainText('No reason was recorded');
  await expect(page.getByTestId('stage-row-build')).toContainText('Stopped');
  await expect(page.getByTestId('stage-row-review')).toContainText('Not started');
  await expect(page.getByTestId('stage-rail')).not.toContainText('Skipped');
  // The time agents worked, beside the two hours since it was created.
  await expect(page.locator('.facts')).toContainText('Agents’ time');
  await expect(page.locator('.facts')).toContainText('3m');
  await shot(page, 'item-stopped-light');
  // The next step is on the page, and it is one the daemon allows.
  await page.getByTestId('stage-row-result').click();
  await expect(page.getByTestId('result-report')).toContainText('factory/F-142');
  await expect(page.getByText('Start a new run')).toHaveCount(0);
  const [sent] = await Promise.all([page.waitForRequest(/\/factory\/items\/i7\/control$/), page.getByTestId('result-start_over').click()]);
  expect(sent.postDataJSON()).toEqual({ action: 'start_over' });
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

for (const width of [1440, 1200] as const) {
  test(`at ${width} px every control of the diff is inside it, beside the agents`, async ({ page }) => {
    await page.emulateMedia({ colorScheme: 'dark' });
    await page.setViewportSize({ width, height: 900 });
    await setup(page);
    await page.goto('/#/factory/i2');
    await page.getByTestId('stage-row-build').click({ timeout: 20_000 });
    const patch = page.getByTestId('build-patch');
    await expect(patch.locator('text=fs::rename')).toBeVisible();
    await expect(page.getByTestId('agents-pane')).toBeVisible();
    const box = (await page.getByTestId('view-build').boundingBox())!;
    const buttons = patch.getByRole('button');
    expect(await buttons.count()).toBeGreaterThan(1);
    for (const b of await buttons.all()) {
      const at = await b.boundingBox();
      if (at) expect(at.x + at.width, await b.innerText()).toBeLessThanOrEqual(box.x + box.width + 1);
    }
    await shot(page, `build-agents-${width}-dark`);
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

test('a stage that goes again says which attempt, why, and the cost so far; Verify has results before it began', async ({ page }) => {
  await setup(page, {
    run: snapshot({
      tasks: [{ id: 't1', title: 'Replace on edit', description: 'Write beside, then rename.', owned_files: [], fix_attempts: 0 }],
      checks: [
        ranCheck('k2', 'p95 under 50 ms for 100k items', { attempts: 2, rounds_allowed: 4, evidence: [failedAt(1, 'slow'), failedAt(2, 'p95 is 61 ms.')] }),
        ranCheck('k5', 'The unit tests pass', { task_ids: ['t1'], evidence: [failedAt(0, 'one'), failedAt(0, 'two')] }),
      ],
    }),
    items: { i2: {
      plan: { approach: null, risks: [], tasks: [{ id: 't1', title: 'Replace on edit', files: ['a.rs'], owner: 'Builder', provider: 'claude', status: 'running', max_attempts: 3 }] },
      checks: [{ id: 'k5', title: 'The unit tests pass', criterion_id: null, task_ids: ['t1'], kind: 'command', command: 'cargo test', status: 'failed', run_by: 'agent', exit_code: 1, duration_secs: 3, output_tail: null, preexisting: false, blocked_reason: null, at: TS }],
    } },
  });
  await page.goto('/#/factory/i3');
  await expect(page.getByTestId('stage-attempt')).toContainText('Attempt 3 of 4, because check “p95 under 50 ms for 100k items” failed', { timeout: 20_000 });
  await expect(page.getByTestId('stage-attempt')).toContainText('≈$4.10 so far');
  await expect(page.getByTestId('stage-row-verify')).toContainText('Attempt 3 of 4');
  await expect(page.getByTestId('verify-why')).toContainText('p95 is 61 ms. It failed 2 times.');
  await shot(page, 'attempt-verify');
  // A run that builds: its task has failed its own check twice, before Verify began.
  await page.goto('/#/factory/i2');
  await expect(page.getByTestId('view-build').getByTestId('task-attempt')).toHaveText('Attempt 3 of 3, because check “The unit tests pass” failed', { timeout: 20_000 });
  await expect(page.getByTestId('stage-row-verify')).toContainText('Started');
  await expect(page.getByTestId('stage-row-verify')).toContainText('1 of 1 check failing so far');
  await expectNoHorizontalOverflow(page);
  await shot(page, 'attempt-build');
  await page.getByTestId('stage-row-verify').click();
  await expect(page.getByTestId('verify-early')).toContainText('These ran while the change is still being built.');
});

test('approving a plan: what each task does, its files and what has to pass, on the page', async ({ page }) => {
  await setup(page, {
    more: true,
    run: snapshot({
      tasks: [{ id: 't1', title: 'Add the flag', description: 'Read `--dry-run` first and print what it **would** write.', owned_files: ['src/export.js'], fix_attempts: 0 }],
      checks: [
        ranCheck('k1', 'A dry run writes nothing', { status: 'needs_decision', expect: 'The folder is not created', attempts: 3, evidence: [failedAt(3, 'The folder was created again.', { exit_code: 1, command: 'node test/export.test.js' })] }),
        ranCheck('k2', 'The flag is checked first', { status: 'needs_decision', task_ids: ['t1'], expect: 'Read before any write', evidence: [failedAt(2, 'It is read after mkdir.')] }),
      ],
    }),
    items: { i9: { checks: [
      { id: 'k1', title: 'A dry run writes nothing', criterion_id: null, task_ids: [], kind: 'command', command: 'node test/export.test.js', status: 'blocked', run_by: 'otto', exit_code: 1, duration_secs: 1, output_tail: null, preexisting: false, blocked_reason: 'Needs a decision', at: TS },
      { id: 'k2', title: 'The flag is checked first', criterion_id: null, task_ids: ['t1'], kind: 'manual', command: null, status: 'blocked', run_by: 'agent', exit_code: null, duration_secs: null, output_tail: null, preexisting: false, blocked_reason: 'Needs a decision', at: TS },
    ], gates: ['k1', 'k2'].map((k) => ({ id: `g-${k}`, stage: 'verify', kind: 'check_decision', title: `A check needs your decision: ${k}`, body: 'node --test exits 0', ref: { type: 'check', id: k }, actions: [{ id: 'fix', label: 'Keep fixing', style: 'primary' }], status: 'open', created_at: TS, resolved_at: null, resolved_by: null, resolution: null })) } },
  });
  await page.goto('/#/factory/i9');
  // Two decisions wait: the first is numbered and says why it failed, not what was expected.
  const card = page.getByTestId('gate-card');
  await expect(card).toContainText('decision 1 of 2', { timeout: 20_000 });
  await expect(card).toContainText('The folder was created again.');
  await expect(card).not.toContainText('node --test exits 0');
  await shot(page, 'decision-1-of-2');
  await page.getByTestId('stage-row-plan').click();
  const task = page.getByTestId('task-t1');
  await expect(task.getByTestId('task-about')).toContainText('Read --dry-run first and print what it would write.');
  await expect(task).toContainText('src/export.js');
  await expect(task.getByTestId('task-checks')).toContainText('The flag is checked first · Read before any write');
  await expect(page.getByTestId('plan-checks')).toContainText('The folder is not created');
  await expect(page.getByTestId('plan-checks')).not.toContainText('The flag is checked first');
  await shot(page, 'plan-approve');
});

test('a clean review shows its reviewers, rounds and scores, and No findings as a result', async ({ page }) => {
  await setup(page, {
    run: snapshot({ run: { status: 'completed', review_scores: [{ round: 1, lens: 'correctness', score: 8, note: 'One gap.' }, { round: 2, lens: 'correctness', score: 9.5, note: '' }, { round: 2, lens: 'data_loss', score: 9, note: 'Rename is atomic.' }] } }),
    items: { i5: { findings: [], stage_info: STAGES.map((stage) => ({ stage, status: 'done', started_at: TS, finished_at: TS, active_secs: 60, summary: stage === 'review' ? 'Stopped after review round 2: no confirmed blocker or major finding is open.' : null })) } },
  });
  await page.goto('/#/factory/i5');
  await page.getByTestId('stage-row-review').click({ timeout: 20_000 });
  await expect(page.getByTestId('review-none')).toContainText('No findings');
  await expect(page.getByTestId('review-none')).toContainText('2 reviewers read the change in 2 rounds');
  const rounds = page.getByTestId('review-rounds');
  await expect(rounds).toContainText('No confirmed blocker or major finding is open.');
  await expect(rounds.getByRole('listitem').first()).toContainText('9.5 of 10');
  await expect(rounds).toContainText('data loss');
  await shot(page, 'review-clean');
});

test('an item a restart paused has Resume on its row and is one that needs you; the limit says who holds the slots', async ({ page }) => {
  const items = [{ ...row('p1', 'F-7', 'Cut off by a restart', 'paused', 'build', 'Daemon restarted while this was running'), paused_by: 'restart' }, row('i2', 'F-139', 'Runs', 'running', 'build', 'Working'), { ...row('q1', 'F-9', 'Waits', 'queued', 'spec', ''), held: false, position: 1, queue_reason: 'Waiting for a free slot: 2 of 2 running' }];
  await setup(page, { list: { items, running: 2, max_running: 2, working: 1, waiting_for_you: 1 } });
  await page.goto('/#/factory');
  const needs = page.getByTestId('queue-group-needs');
  await expect(needs.getByTestId('queue-row-F-7')).toContainText('Otto restarted while it ran. Resume it to go on.', { timeout: 20_000 });
  await expect(needs.getByTestId('queue-resume-F-7')).toHaveText('Resume');
  await expect(page.getByTestId('queue-row-F-9')).toContainText('1 working, 1 waiting for you (holds a slot)');
  await expect(page.getByTestId('nav-factory').or(page.getByRole('button', { name: /^Factory(?!.*switch workspace)/ })).first()).toContainText('1');
  await shot(page, 'paused-by-restart');
});

/** A run over two repositories, as the daemon reports it. */
const TWO = [
  { repo: 'api', branch: 'factory/F-142', base_branch: 'main', base_sha: 'a1', checkout: '/work/api', worktree_path: null, reason: null },
  { repo: 'web', branch: 'factory/F-142', base_branch: 'develop', base_sha: 'b1', checkout: '/work/web', worktree_path: null, reason: 'Reads the new field' },
];
test('a repository is offered only to a run that can take one', async ({ page }) => {
  const run = snapshot({ run: { branches: [TWO[0]] } });
  await setup(page, { run, items: { i2: { config: { planner_picks_repos: false } }, i1: { config: { planner_picks_repos: true } },
    // Records how one repository behaves first, so it stays with that one.
    i3: { config: { planner_picks_repos: true, steps: [{ key: 'record_cases', enabled: true }] } } } });
  for (const [id, offered] of [['i2', 0], ['i1', 1], ['i3', 0]] as const) {
    await page.goto(`/#/factory/${id}`);
    await page.getByRole('button', { name: 'More actions' }).click({ timeout: 20_000 });
    await expect(page.getByRole('menuitem', { name: 'Copy link' })).toBeVisible();
    await expect(page.getByRole('menuitem', { name: 'Add a repository…' })).toHaveCount(offered);
    await page.keyboard.press('Escape');
  }
});

for (const scheme of ['light', 'dark'] as const) {
  test(`what runs long: the item asks, says what runs, and takes the decision (${scheme})`, async ({ page }) => {
    await page.emulateMedia({ colorScheme: scheme });
    const wait = { id: 'w1', owner: 'o', key: 'k', kind: 'command', what: 'npm run test:all', agent_id: null, task_id: null, started_at: TS, ended_at: null, expected_secs: 300, expected_from: 'the plan', asked_at: TS, facts: 'It printed nothing for 12 minutes.', last_line: 'running 212 tests', asks_person: true, look_again_secs: null, needed: false,
      answers: [{ word: 'wait', reason: 'The suite is large', how: '', look_again_minutes: 10, by: 'ai', at: TS, elapsed_secs: 420, last_line: '' }] };
    const other = { ...wait, id: 'w2', what: 'cargo test', asks_person: false, asked_at: null, facts: '', last_line: 'Compiling', answers: [] };
    const gate = { id: 'g7', stage: 'verify', kind: 'wait', title: 'Something runs long: keep waiting?', body: 'npm run test:all\n\nIt printed nothing for 12 minutes.', ref: { type: 'wait', id: 'w1' },
      actions: [{ id: 'wait', label: 'Keep waiting', style: 'primary', effect: 'It runs on; Otto asks again later if it still runs' }, { id: 'again', label: 'Stop and try again', style: 'default', effect: 'Stops it and runs the same command again' }], status: 'open', created_at: TS, resolved_at: null, resolved_by: null, resolution: null };
    const three = { cwd: '/work/api', branches: [...TWO, { ...TWO[0], repo: 'lib', checkout: '/work/lib' }], plan_changes: [] };
    const m = await setup(page, { run: snapshot({ run: { ...three, waits: [wait, other] } }), items: { i9: {
      gates: [gate], waits: [wait, other], expected_secs: 10_800,
      spent: [{ step_id: null, role: 'planner', agents: 1, fresh_input: 1000, cache_write: 200_000, cache_write_1h: 0, cache_read: 4_000_000, output: 10_000, model_calls: 12 }],
    } }, more: true });
    const sent: unknown[] = [];
    await page.route(/\/thread-flows\/run1\/waits\/w2\/answer$/, (r) => {
      sent.push(r.request().postDataJSON());
      return r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(snapshot({ run: { ...three, waits: [wait] } })) });
    });
    await page.goto('/#/factory/i9');
    await expect(page.getByTestId('gate-card')).toContainText('Something runs long', { timeout: 20_000 });
    await expect(page.getByTestId('item-tokens')).toHaveText('211k new, 4M cached');
    const pane = page.getByTestId('agents-pane');
    await expect(pane.getByTestId('flow-wait-w1')).toContainText('The lead at 7m: keep waiting. The suite is large');
    // Decided on the gate, not twice on one page.
    await expect(pane.getByTestId('flow-wait-w1').getByRole('button')).toHaveCount(0);
    await shot(page, `item-waits-${scheme}`);
    // A person may decide before anybody asks.
    await pane.getByRole('button', { name: 'Decide about cargo test' }).click();
    await page.getByRole('menuitem', { name: 'Stop and try again' }).click();
    await expect.poll(() => sent).toEqual([{ word: 'again' }]);
    await page.getByTestId('gate-action-wait').click();
    await expect.poll(() => m.gateCalls).toEqual([{ action: 'wait' }]);
    await page.getByTestId('stage-row-plan').click();
    await expect(page.getByTestId('plan-repos')).toContainText('Reads the new field');
    // Only the picked one says so; `lib` was in the folder already.
    await expect(page.getByTestId('plan-repos').getByRole('listitem').filter({ hasText: 'The one you picked' })).toHaveText(/^api/);
    await expectNoHorizontalOverflow(page);
  });

  test(`a run over two repositories: one pull request each, and one more repository (${scheme})`, async ({ page }) => {
    await page.emulateMedia({ colorScheme: scheme });
    const prs = [
      { repo: 'api', name: 'api', can_open: false, reason: null, pr: { number: 7, url: 'https://example.com/pr/7', state: 'open', title: 'Add the field' } },
      { repo: 'web', name: 'web', can_open: true, reason: null, pr: null },
    ];
    await setup(page, { run: snapshot({ run: { status: 'completed', branches: TWO, pull_requests: [] } }), items: { i4: { branch: 'factory/F-142', pr: prs[0].pr, pr_repos: prs }, i2: { config: { read_only: false } } } });
    const asked: string[] = [];
    await page.route(/\/pull-request\/preview\?repo=/, (r) => {
      asked.push(new URL(r.request().url()).searchParams.get('repo')!);
      return r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ repository: 'team/web', base: 'develop', head: 'factory/F-142', head_guard: 'w1', title: 'Show the field', body: 'Both', files: [{ path: 'src/view.ts', additions: 4, deletions: 1, status: 'modified', task_id: null }], visibility: 'Everyone with access to team/web', blocked_files: [], can_open: true, reason: null }) });
    });
    await page.goto('/#/factory/i4');
    await page.getByTestId('stage-row-ship').click({ timeout: 20_000 });
    await expect(page.getByTestId('ship-repo-api')).toContainText('#7 Add the field');
    await shot(page, `ship-repositories-${scheme}`);
    // The gate's button goes on with the one still missing.
    await page.getByTestId('gate-action-open_pr').click();
    await expect(page.getByTestId('pr-sheet')).toContainText('develop ← factory/F-142');
    expect(asked).toEqual(['web']);
    const [create] = await Promise.all([page.waitForRequest(/\/pull-request$/), page.getByTestId('pr-open').click()]);
    expect(create.postDataJSON()).toMatchObject({ repo: 'web', head_guard: 'w1' });

    // Another repository for an open run.
    await page.route(/\/factory\/repos(\?.*)?$/, (r) => r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify({ repos: [{ id: 'r9', name: 'docs', path: '/work/docs', source: 'workspace', branch: 'main', last_used_at: null }], roots: [], scanning: false, total: 1 }) }));
    const added: unknown[] = [];
    await page.route(/\/factory\/items\/i2\/repositories$/, (r) => { added.push(r.request().postDataJSON()); return r.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(detail(ROWS[1])) }); });
    await page.goto('/#/factory/i2');
    await page.getByRole('button', { name: 'More actions' }).click({ timeout: 20_000 });
    await page.getByRole('menuitem', { name: 'Add a repository…' }).click();
    const sheet = page.getByTestId('add-repository');
    await sheet.getByRole('button').first().click();
    await page.getByText('docs', { exact: true }).click();
    await sheet.getByRole('textbox').fill('Describe the field');
    await shot(page, `add-repository-${scheme}`);
    await page.getByTestId('add-repository-submit').click();
    await expect.poll(() => added).toEqual([{ repo_id: 'r9', note: 'Describe the field' }]);
    await expect(sheet).toHaveCount(0);
  });
}

for (const scheme of ['light', 'dark'] as const) {
  test(`Build shows a finished mockup as a page that works, its diff second (${scheme})`, async ({ page }) => {
    await page.emulateMedia({ colorScheme: scheme });
    await page.setViewportSize({ width: 1440, height: 900 });
    const added = (path: string) => ({ path, additions: 3, deletions: 0, status: 'added', task_id: null });
    await setup(page, { items: { i5: { work_folder: '/tmp/run/integration', changes: { base: 'main', files: [added('mockups/home.html'), added('mockups/look.css'), added('mockups/next.html'), added('src/a.rs')], additions: 12, deletions: 0 } } } });
    const FILES: Record<string, string> = {
      'mockups/home.html': '<link rel="stylesheet" href="look.css"><h1>Home</h1><button onclick="this.textContent=\'Saved \' + window.origin">Save</button><a href="next.html">Next</a>',
      'mockups/look.css': 'h1 { color: rgb(1, 2, 3) }',
      'mockups/next.html': '<h1>Second page</h1>',
    };
    await page.route(/\/api\/v1\/factory\/items\/i5\/file\?/, (r) => r.fulfill({ status: 200, contentType: 'text/plain; charset=utf-8', body: FILES[new URL(r.request().url()).searchParams.get('path')!] }));
    await page.goto('/#/factory/i5');
    await page.getByTestId('stage-row-build').click({ timeout: 20_000 });
    const list = page.getByTestId('build-assets');
    await expect(list).toBeInViewport();
    await list.getByRole('button', { name: 'mockups/home.html' }).click();
    const pane = page.getByTestId('build-patch');
    await expect(pane.getByTestId('mockup-frame')).toHaveAttribute('sandbox', 'allow-scripts');
    const mockup = pane.frameLocator('[data-testid="mockup-frame"]');
    await expect(mockup.getByRole('heading', { name: 'Home' })).toHaveCSS('color', 'rgb(1, 2, 3)', { timeout: 20_000 });
    // Its script runs, and has no origin.
    await mockup.getByRole('button').click();
    await expect(mockup.getByRole('button')).toHaveText('Saved null');
    const wide = () => mockup.locator('html').evaluate((el) => el.clientWidth);
    expect(await wide()).toBeGreaterThanOrEqual(1200);
    await shot(page, `build-mockup-${scheme}`);
    // The width changes under the same page.
    await pane.getByRole('button', { name: 'Phone', exact: true }).click();
    await expect.poll(wide).toBeLessThanOrEqual(390);
    await expect(mockup.getByRole('button')).toHaveText('Saved null');

    await pane.getByRole('button', { name: 'View large' }).click();
    const large = page.getByRole('dialog', { name: 'Preview of home.html' });
    await expect(large.frameLocator('[data-testid="mockup-frame"]').getByRole('heading', { name: 'Home' })).toBeVisible();
    const box = (await large.boundingBox())!;
    expect([box.width, box.height]).toEqual([1440, 900]);
    await shot(page, `build-mockup-large-${scheme}`);
    await large.getByRole('button', { name: 'Close' }).click();
    await expect(large).toHaveCount(0);

    await mockup.getByRole('link', { name: 'Next' }).click();
    await expect(mockup.getByRole('heading', { name: 'Second page' })).toBeVisible();
    await pane.getByRole('button', { name: 'Diff', exact: true }).click();
    await expect(pane.getByTestId('mockup-frame')).toHaveCount(0);
    await expect(pane.locator('text=fs::rename')).toBeVisible();
    await expectNoHorizontalOverflow(page);
    // The IDE opens on the run's own folder, not on nothing.
    await page.getByRole('button', { name: 'Open in IDE' }).click();
    await expect(page).toHaveURL(/#\/ide\?root=%2Ftmp%2Frun%2Fintegration/);
  });
}
