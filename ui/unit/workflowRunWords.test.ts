// The words of a run (ux.md §2): every run state, attention kind, step phase
// and deliverable state has a word and a tone (test-plan guard G2), the sub
// line's rows, the machine-wait clause at 25 %, the inbox's order, row titles
// and the error card's split — runs/runWords.ts.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  ago, attentionWord, childWord, deliverableWord, deliverablesInOrder, errorParts, fromHistory, inboxFolds, orbitTime, ordinal, originIds, originLabel, originLink, retentionNote, rowReason, runContext, runTitle, runWord,
  runMetrics, stepDuration, stepRowTiming, stepWord, subLine, summarizerWaitWord, waitingThreadLabel, type InboxRun,
} from '../src/modules/workflows/runs/runWords.ts';
import type { RunOverview, RunState } from '../src/lib/api/types';
import { at, node, T0 } from './workflowRunFixtures.ts';

const NOW = T0 + 12 * 60_000;
const ms = (min: number) => T0 + min * 60_000;
const ZERO = { queued_ms: 0, waiting_ms: 0, with_you_ms: 0, working_ms: 0 };
function ov(state: RunState, extra: Partial<RunOverview> = {}): RunOverview {
  return { rev: 1, state, headline: '', steps_done: 0, steps_total: 0, attention: [], deliverables: [], usage: {} as RunOverview['usage'], time: ZERO, elapsed_ms: 0, ...extra };
}
const approval = { kind: 'approval' as const, text: 'Approve posting 6 comments', since: at(9), node_id: 'n9', name: 'Post' };

test('every run state has its word and tone', () => {
  const want: [RunState, string, string][] = [
    ['needs_you', 'Approval', 'warning'], ['failed', 'Failed', 'danger'], ['waiting', 'Waiting', ''], ['canceled', 'Canceled', ''],
    ['succeeded', 'Done', 'success'], ['paused', 'Paused', ''], ['blocked', 'Blocked', 'warning'], ['exhausted', 'Out of budget', 'warning'],
  ];
  for (const [state, word, tone] of want) {
    const o = ov(state, state === 'needs_you' ? { attention: [approval] } : {});
    assert.deepEqual(runWord(o), { word, tone }, state);
  }
  assert.equal(runWord(ov('running'), { startedAt: at(0), now: NOW }).word, 'Working 12 min');
  assert.equal(runWord(ov('queued', { queue: { position: 2, ahead: 1, cap: 2 } })).word, 'Queued · 2nd');
  assert.deepEqual(runWord(ov('unknown'), { raw: 'rolling_back' }), { word: 'Rolling back', tone: '' });
});

test('the oldest wait names the needs-you word', () => {
  assert.deepEqual(['approval', 'question', 'verify', 'usage_limit', 'unknown'].map(attentionWord), ['Approval', 'Question', 'Verify', 'Limited', 'Needs you']);
  assert.equal(ordinal(1) + ordinal(2) + ordinal(3) + ordinal(11) + ordinal(22), '1st2nd3rd11th22nd');
});

test('run metrics tick until finish and fall back to stored steps on old runs', () => {
  const nodes = [node('done', 'success', 0, 300), node('active', 'running', 0, null), node('unused', 'skipped', null, null)];
  const run = { started_at: at(0), nodes };
  assert.equal(runMetrics(run, T0 + 14_200), '1/2 steps · 14 s');
  assert.equal(runMetrics({ ...run, overview: ov('running', { steps_done: 3, steps_total: 5 }) }, T0 + 15_200), '3/5 steps · 15 s');
  assert.equal(runMetrics({ ...run, finished_at: new Date(T0 + 14_200).toISOString() }, NOW), '1/2 steps · 14 s');
});

test('step rows keep status separate from measured time', () => {
  const active = node('active', 'running', 0, null, { phase: 'starting' });
  assert.equal(stepWord(active, { now: T0 + 4200, showDuration: false }).word, 'Starting');
  assert.equal(stepRowTiming(active, T0 + 4200), '4 s');
  const failed = node('failed', 'error', 0, 14_200, { error_class: 'timeout' });
  assert.equal(stepWord(failed, { now: NOW, showDuration: false }).word, 'Timed out');
  assert.equal(stepRowTiming(failed, NOW), '14 s');
  assert.equal(stepRowTiming(node('idle', 'pending', null, null), NOW), '');
});

test('step words follow phase, status and error class', () => {
  const w = (n: Parameters<typeof stepWord>[0], run: RunState = 'running', kind?: string) => stepWord(n, { now: NOW, run, kind });
  assert.equal(w(node('a', 'running', 10, null, { phase: 'working' })).word, 'Working 2 min');
  assert.equal(w(node('a', 'running', 10, null, { phase: 'queued' })).word, 'Queued');
  assert.equal(w(node('a', 'running', 11, null, { phase: 'waiting', wait: { code: 'slots', text: 'Waiting for a free agent slot', since: at(11) } })).word, 'Waiting 1 min');
  assert.equal(w(node('a', 'running', 10, null, { phase: 'starting' })).word, 'Starting');
  assert.equal(w(node('a', 'running', 10, null, { phase: 'finishing' })).word, 'Finishing');
  assert.deepEqual(w(node('a', 'running', 10, null, { phase: 'needs_you', attention: { kind: 'question', text: '?', since: at(11) } })), { word: 'Question', tone: 'warning', glyph: 'needs' });
  assert.equal(w(node('a', 'success', 0, 192_000)).word, '3 min 12 s');
  assert.equal(w(node('a', 'success', 0, 400)).word, '0.4 s');
  assert.equal(w(node('a', 'success', 0, 10, { output: { result: true } }), 'running', 'condition').word, 'Yes');
  assert.deepEqual(w(node('a', 'error', 0, 26 * 60_000)), { word: 'Failed · 26 min', tone: 'danger', glyph: 'failed' });
  assert.equal(w(node('a', 'error', 0, 60_000, { error_class: 'timeout' })).word, 'Timed out · 1 min');
  assert.equal(w(node('a', 'error', 0, null, { error_class: 'auth' })).word, 'Signed out');
  assert.equal(w(node('a', 'skipped', 0, 10, { error_class: 'canceled' }), 'canceled').word, 'Stopped');
  assert.equal(w(node('a', 'skipped', null, null, { brief: 'Only one repository' })).word, 'Skipped');
  assert.equal(w(node('a', 'skipped', null, null), 'canceled').word, 'Not run');
  assert.equal(w(node('a', 'pending', null, null), 'failed').word, 'Not run');
  assert.equal(w(node('a', 'pending', null, null), 'running').word, '');
  assert.equal(stepDuration(60_000), '1 min');
});

test('children and deliverables have their words', () => {
  const c = { id: 'x', label: 'Correctness · Codex', provider: 'codex' };
  assert.equal(childWord({ ...c, status: 'running', started_at: at(6) }, NOW).word, 'Working 6 min');
  assert.equal(childWord({ ...c, status: 'success', note: '14 findings' }, NOW).word, 'Done · 14 findings');
  assert.deepEqual(['queued', 'pending', 'error', 'skipped', 'needs_you'].map((status) => childWord({ ...c, status: status as never }, NOW).word), ['Queued', 'Queued', 'Failed', 'Skipped', 'Needs you']);
  const d = (state: string, detail?: string) => deliverableWord({ label: 'x', state: state as never, detail });
  assert.deepEqual(d('done', '5 of 5 posted'), { word: '5 of 5 posted', tone: 'success' });
  assert.deepEqual(d('partial', '3 of 4 posted'), { word: '3 of 4 posted', tone: 'warning' });
  assert.deepEqual(d('failed', 'no permission'), { word: 'Not posted: no permission', tone: 'danger' });
  assert.deepEqual(d('pending_approval'), { word: 'Waiting for approval', tone: 'warning' });
  assert.deepEqual(d('unknown'), { word: 'Not confirmed', tone: '' });
  const order = deliverablesInOrder([{ label: 'a', state: 'done' }, { label: 'b', state: 'failed' }, { label: 'c', state: 'pending_approval' }]);
  assert.deepEqual(order.map((x) => x.label), ['b', 'c', 'a']);
});

test('the sub line, one row per state', () => {
  const run = { startedAt: at(0), now: NOW };
  assert.equal(subLine(ov('running', { typical_ms: 25 * 60_000 }), run), 'Usually about 25 min');
  assert.equal(subLine(ov('running', { typical_ms: 25 * 60_000 }), { ...run, waitingSteps: 1 }), 'Usually about 25 min · 1 waiting');
  assert.equal(subLine(ov('needs_you', { attention: [approval] }), run), 'Waiting 3 min · the run continues when you decide');
  assert.equal(subLine(ov('needs_you', { attention: [{ ...approval, kind: 'question' }] }), run), 'Waiting 3 min · the run continues when you answer');
  assert.match(subLine(ov('needs_you', { attention: [{ ...approval, kind: 'usage_limit', resets_at: at(90) }] }), run), /^Otto continues it at /);
  assert.equal(subLine(ov('queued', { queue: { position: 2, ahead: 1, cap: 2 } }), run), 'Both run slots are busy');
  assert.equal(subLine(ov('failed', { typical_ms: 25 * 60_000 }), { startedAt: at(0), finishedAt: at(31), now: ms(91) }), 'After 31 min · 1 h ago · usually about 25 min');
  assert.match(subLine(ov('succeeded', { typical_ms: 25 * 60_000 }), { startedAt: at(0), finishedAt: at(18), now: NOW }), /^Finished at .+ · 7 min faster than usual$/);
  assert.doesNotMatch(subLine(ov('succeeded', { typical_ms: 19 * 60_000 }), { startedAt: at(0), finishedAt: at(18), now: NOW }), /usual/);
  assert.equal(subLine(ov('canceled'), { startedAt: at(0), finishedAt: at(14), now: ms(134) }), 'After 14 min · 2 h ago');
});

test('a finished run waiting 25 % of its time on the machine says so', () => {
  const fin = { startedAt: at(0), finishedAt: at(40), now: ms(41) };
  assert.doesNotMatch(subLine(ov('canceled', { time: { ...ZERO, waiting_ms: 9.9 * 60_000 } }), fin), /machine/);
  assert.match(subLine(ov('canceled', { time: { ...ZERO, waiting_ms: 10 * 60_000 } }), fin), /· 10 min of it waiting for the machine$/);
});

const row = (id: string, state: RunState, extra: Partial<InboxRun> = {}): InboxRun => ({
  id, workflowId: 'wf', workflowName: 'PR Reviewer', status: 'running', startedAt: at(0), finishedAt: null, durationMs: null,
  overview: null, state, message: null, repo: null, branch: null, pr: null, currentStep: null, error: null, ...extra,
});

test('inbox: needs you oldest first, queued last by position, unread failures first', () => {
  const runs = [
    row('n2', 'needs_you', { overview: ov('needs_you', { attention: [{ ...approval, since: at(5) }] }) }),
    row('n1', 'blocked', { overview: ov('blocked', { hold: { kind: 'blocked', reason: 'r', since: at(1), node_ids: [] } }) }),
    row('q2', 'queued', { overview: ov('queued', { queue: { position: 2, ahead: 1, cap: 2 } }) }),
    row('q1', 'queued', { overview: ov('queued', { queue: { position: 1, ahead: 0, cap: 2 } }) }),
    row('r1', 'running', { startedAt: at(3) }),
    row('p1', 'paused'),
    row('d1', 'succeeded', { finishedAt: at(9) }),
    row('f1', 'failed', { finishedAt: at(2) }),
    row('f2', 'failed', { finishedAt: at(8) }),
  ];
  const f = inboxFolds(runs, (r) => r.id === 'f1');
  assert.deepEqual(f.needs.map((r) => r.id), ['n1', 'n2']);
  assert.deepEqual(f.running.map((r) => r.id), ['r1', 'p1', 'q1', 'q2']);
  assert.deepEqual(f.recent.map((r) => r.id), ['f1', 'd1', 'f2']);
});

// Seen on a real history: every old row's second line was its base branch.
test('a history row without an overview is titled from its own subject, never its base branch', () => {
  const item = { id: 'r1', workflow_id: 'wf', workflow_name: 'PR Reviewer', status: 'success' as const, started_at: at(0), finished_at: at(9), trigger: 'chat', repo: 'wallet-go', branch: 'develop' };
  const ticket = fromHistory({ ...item, subject: { ticket: { key: 'GS-16578', url: '' }, repo: 'wallet-go' } });
  assert.equal(runTitle(ticket), 'GS-16578');
  assert.equal(runContext(ticket), 'PR Reviewer · wallet-go');
  assert.equal(runTitle(fromHistory({ ...item, subject: { pr: { repo: '', number: 15, url: '' }, ticket: { key: 'GS-1', url: '' } } })), 'PR #15', 'the pull request leads; one without a repo says PR');
  assert.equal(runTitle(fromHistory({ ...item, subject: { repo: 'wallet-go', branch: 'feature/GS-1' } })), 'feature/GS-1');
  assert.equal(runTitle(fromHistory({ ...item, subject: { repo: 'wallet-go' } })), 'wallet-go');
  // The overview's own subject wins over the row's.
  assert.equal(runTitle(fromHistory({ ...item, subject: { repo: 'x' }, overview: ov('succeeded', { subject: { ticket: { key: 'WEB-1', url: 'u' } } }) })), 'WEB-1');
});

test('who started a run, one phrase: the name first, the ids only in the title', () => {
  const slack = { kind: 'chat' as const, source: 'slack' as const, user_id: 'U03D6L7RH', channel_id: 'C0BJ0N7NFKR' };
  const named = { ...slack, user_name: 'Dana Levi', channel_name: '#payments', thread_url: 'https://acme.slack.com/archives/C0BJ0N7NFKR/p1' };
  assert.equal(originLabel(named), 'Dana Levi in #payments (Slack)');
  assert.equal(originIds(named), 'Slack user U03D6L7RH · Slack channel C0BJ0N7NFKR');
  assert.deepEqual(originLink(named), { label: 'Open in Slack', url: named.thread_url });
  // While no name is known the id shows, as before; no message link, no link.
  assert.equal(originLabel({ ...slack, user_name: 'U03D6L7RH', channel_name: 'C0BJ0N7NFKR' }), 'U03D6L7RH in C0BJ0N7NFKR (Slack)');
  assert.equal(originLink(slack), null);
  assert.equal(originLink({ ...slack, thread_url: 'javascript:alert(1)' }), null);
  assert.equal(originLabel({ kind: 'chat', source: 'telegram', user_name: '@dana', channel_name: '-1001' }), '@dana in -1001 (Telegram)');
  assert.equal(originLabel({ kind: 'manual', user_id: 'u1', user_name: 'Eli Cohen' }), 'by Eli Cohen');
  assert.equal(originLabel({ kind: 'manual', user_id: 'u1' }), '', 'nothing while the name is unknown');
  assert.equal(originLabel({ kind: 'schedule' }), 'scheduled');
  assert.equal(originLabel({ kind: 'scheduled_task', name: 'Nightly' }), 'task Nightly');
  assert.equal(originLabel(null), '');
  // Line 1 of a Runs row ends with it.
  const item = { id: 'r1', workflow_id: 'wf', workflow_name: 'PR Reviewer', status: 'error' as const, started_at: at(0), trigger: 'chat', repo: 'go_deposit', origin: named };
  assert.equal(runContext(fromHistory(item)), 'PR Reviewer · go_deposit · Dana Levi in #payments (Slack)');
  assert.equal(runContext(fromHistory({ ...item, origin: undefined })), 'PR Reviewer · go_deposit');
});

test('row titles and the reason line say what the run is about, in names', () => {
  const pr = ov('running', { headline: 'Multi-agent PR review — 9 of 12 reviewers done', typical_ms: 25 * 60_000, subject: { pr: { repo: 'accounts-service', number: 88, url: 'u', title: 'Refresh tokens' } }, origin: { kind: 'chat', user_name: 'Eli Cohen', channel_name: '#pr-reviews' } });
  assert.equal(runTitle(row('a', 'running', { overview: pr })), 'PR #88 · Refresh tokens');
  assert.equal(runTitle(row('a', 'running', { overview: ov('running', { subject: { pr: { repo: 'api', number: 4, url: 'u' } } }) })), 'api #4');
  assert.equal(runTitle(row('a', 'running', { overview: ov('running', { subject: { ticket: { key: 'WEB-1', url: 'u' } } }) })), 'WEB-1');
  assert.equal(runTitle(row('a', 'running', { message: '\n fix the login page\nmore' })), 'fix the login page');
  assert.equal(runTitle(row('a', 'running')), 'PR Reviewer run');
  const reason = (r: InboxRun, now = NOW): string => { const { text, when } = rowReason(r, now); return [text, when].filter(Boolean).join(', '); };
  const branch = { subject: { branch: 'main' } };
  assert.equal(reason(row('a', 'running', { startedAt: at(0), overview: ov('running', { ...branch, steps_done: 2, steps_total: 8 }) }), ms(2)), 'Step 3 of 8, 2 min, main');
  assert.equal(reason(row('a', 'queued', { overview: ov('queued', { headline: 'Queued — 2nd in line' }) })), 'Queued, 2nd in line');
  assert.equal(reason(row('a', 'succeeded', { finishedAt: at(10), overview: ov('succeeded', { headline: 'Passed — 86/100' }) }), ms(130)), 'Passed — 86/100, 2 h ago', 'a score stays');
  assert.equal(reason(row('a', 'succeeded', { finishedAt: at(10), durationMs: 54_000, overview: ov('succeeded', { ...branch, headline: 'Done — 11 steps' }) }), ms(31)), 'main, 54 s, 21 min ago', 'a plain Done says nothing the group doesn’t');
  assert.equal(reason(row('a', 'failed', { error: 'boom\nstack' })), 'boom');
  assert.equal(reason(row('a', 'failed', { branch: 'release/rc2', error: 'signature does not match' })), 'release/rc2: signature does not match');
  assert.equal(reason(row('a', 'canceled', { finishedAt: at(10) }), ms(130)), '2 h ago');
  const waits = ov('needs_you', { headline: 'Needs you — approve posting 6 comments', attention: [approval] });
  assert.equal(reason(row('a', 'needs_you', { overview: waits })), 'Approve posting 6 comments, 3 min ago', 'the group says "needs you"; the rest starts a sentence');
  assert.equal(ago(25 * 3_600_000), '1 day ago');
  assert.equal(ago(30_000), 'just now');
});

test('the error card leads with the step’s own first sentence', () => {
  assert.deepEqual(errorParts('review_run: The summarizer passed its 20-minute deadline. 65 findings are saved but not verified.'), {
    title: 'The summarizer passed its 20-minute deadline.', body: '65 findings are saved but not verified.',
  });
  assert.deepEqual(errorParts('exit code 2'), { title: 'exit code 2', body: '' });
});

test('the conversation note reads the two retention settings', () => {
  assert.equal(retentionNote(24, 168), 'Read-only: this conversation belongs to the run. It is kept for 24 hours after the run ends (7 days if the run fails).');
  assert.equal(retentionNote(1, 36), 'Read-only: this conversation belongs to the run. It is kept for 1 hour after the run ends (36 hours if the run fails).');
  assert.equal(retentionNote(0, 168), 'Read-only: this conversation belongs to the run. It is removed when the step succeeds; a summary stays (7 days if the run fails).');
});

test('the ring centre time labels elapsed duration unmistakably per state', () => {
  assert.deepEqual(orbitTime('running', '2m'), { label: 'Running for 2m', sub: 'elapsed' });
  assert.deepEqual(orbitTime('running', '2m', '25m'), { label: 'Running for 2m (usually about 25m)', sub: 'of ~25m' });
  assert.deepEqual(orbitTime('waiting', '2m'), { label: 'Waiting 2m', sub: 'waiting' });
  assert.deepEqual(orbitTime('waiting', '2m', '10m'), { label: 'Waiting 2m (usually about 10m)', sub: 'of ~10m' });
  assert.deepEqual(orbitTime('needs_you', '3m'), { label: 'Waiting 3m', sub: 'waiting' });
  assert.deepEqual(orbitTime('blocked', '3m'), { label: 'Waiting 3m', sub: 'waiting' });
  assert.deepEqual(orbitTime('exhausted', '3m'), { label: 'Waiting 3m', sub: 'waiting' });
  assert.deepEqual(orbitTime('queued', '30s'), { label: 'Queued 30s', sub: 'queued' });
  assert.deepEqual(orbitTime('paused', '5m'), { label: 'Paused after 5m', sub: 'paused' });
  for (const state of ['succeeded', 'failed', 'canceled'] as const) {
    assert.deepEqual(orbitTime(state, '14m'), { label: 'Took 14m', sub: 'total' }, state);
  }
  assert.deepEqual(orbitTime('unknown', '2m'), { label: 'Elapsed 2m', sub: 'elapsed' });
});

test('waitingThreadLabel and summarizerWaitWord name threads and reviewer counts concisely', () => {
  assert.equal(waitingThreadLabel({ label: 'Correctness', provider: 'codex', startedAt: at(8) }, NOW), 'Correctness · codex · 4 min');
  assert.equal(waitingThreadLabel({ label: 'Security · Claude', provider: 'claude', startedAt: at(10) }, NOW), 'Security · Claude · 2 min');
  assert.equal(waitingThreadLabel({ label: 'Run tests', provider: '' }, NOW), 'Run tests');
  assert.equal(summarizerWaitWord(3, 0), 'After 3 running');
  assert.equal(summarizerWaitWord(2, 1), 'After 2 running, 1 queued');
  assert.equal(summarizerWaitWord(0, 4), 'After 4 queued');
  assert.equal(summarizerWaitWord(0, 0), undefined);
});

test('a live message reads as a message; a queued one says so; a note stays a note', async () => {
  const { humanLine } = await import('../src/modules/workflows/runs/runWaits.ts');
  const base = { kind: 'steer' as const, text: 'use the v2 API', by: 'Dana', at: '2026-01-01T00:00:00Z' };
  assert.equal(humanLine({ ...base, delivered: 'now' }), 'Dana messaged: “use the v2 API”');
  assert.equal(humanLine({ ...base, delivered: 'queued' }, 'Build'), 'Dana messaged Build: “use the v2 API” (queued for its next turn)');
  assert.match(humanLine(base), /^Dana left a note: /);
});
