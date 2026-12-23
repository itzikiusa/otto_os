// A session row's icon and the words after its status (lib/sessionRow.ts): the
// same in the Agents list and the Threads list.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { agoText, clockOrAgo, sessionDetail, sessionRowIcon, sessionWants, sinceText, spanText, workingOn } from '../src/lib/sessionRow.ts';
import type { SessionLike } from '../src/lib/status.ts';

const row = (extra: Partial<SessionLike> = {}): SessionLike => ({ kind: 'agent', status: 'idle', meta: {}, ...extra }) as SessionLike;

test('the icon says terminal or chat, and rings while someone is waited for', () => {
  assert.equal(sessionRowIcon(false, false), 'terminal');
  assert.equal(sessionRowIcon(true, false), 'comment');
  assert.equal(sessionRowIcon(true, true), 'bell');
});

test('a waiting session shows its question, never a permission’s raw text', () => {
  const asks = row({ waiting: { kind: 'question', text: 'Keep the\n old chip?' } } as unknown as Partial<SessionLike>);
  assert.equal(sessionDetail(asks, 'needs'), 'keep the old chip?');
  assert.equal(sessionDetail(row({ waiting: { kind: 'permission', text: 'rm -rf build' } } as unknown as Partial<SessionLike>), 'needs'), null);
  assert.equal(sessionDetail(row(), 'needs'), null);
});

test('a working session names its task, else its agents, else its own command', () => {
  assert.equal(sessionDetail(row({ working_agents: 2 } as unknown as Partial<SessionLike>), 'working', { task: 'Running tests' }), 'running tests');
  assert.equal(sessionDetail(row(), 'working', { task: 'API client polish' }), 'API client polish');
  assert.equal(sessionDetail(row({ working_agents: 1 } as unknown as Partial<SessionLike>), 'working'), '1 agent running');
  assert.equal(sessionDetail(row({ working_agents: 3 } as unknown as Partial<SessionLike>), 'working'), '3 agents running');
  assert.equal(sessionDetail(row({ waits_for_command: true } as unknown as Partial<SessionLike>), 'working'), 'its own command is running');
  assert.equal(sessionDetail(row(), 'working'), null);
});

test('a waiting thread says what it wants, from the request its provider sent', () => {
  const thread = row({ meta: { runtime_waiting: true } });
  assert.equal(sessionWants(thread, { kind: 'command', prompt: 'npm run migrate\n--force' }), 'wants to run npm run migrate');
  assert.equal(sessionWants(thread, { kind: 'command' }), 'wants to run a command');
  assert.equal(sessionWants(thread, { kind: 'command', prompt: 'Run command' }), 'wants to run a command');
  assert.equal(sessionWants(thread, { kind: 'file_change', prompt: 'src/a.ts' }), 'wants to edit files');
  assert.equal(sessionWants(thread, { kind: 'question', question: 'Which queue library?' }), 'which queue library?');
  assert.equal(sessionWants(thread, { kind: 'question' }), 'asks you a question');
  assert.equal(sessionWants(thread, { kind: 'tool', prompt: 'create pr' }), 'wants to create pr');
  assert.equal(sessionWants(thread, { kind: 'permission' }), 'asks for permission');
  assert.equal(sessionWants(thread), null, 'nobody said: nothing is made up');
  assert.equal(sessionDetail(thread, 'needs', { request: { kind: 'command', prompt: 'git push' } }), 'wants to run git push');
  const dialog = row({ waiting: { kind: 'approval', text: 'rm -rf build' } });
  assert.equal(sessionWants(dialog), 'asks for permission');
  assert.ok((sessionWants(thread, { kind: 'command', prompt: 'x'.repeat(300) }) ?? '').length < 100);
});

test('a working session says for how long, once a minute has passed', () => {
  assert.equal(spanText(59_000), '');
  assert.equal(spanText(180_000), '3 min');
  assert.equal(spanText(3_900_000), '1 h 5 min');
  assert.equal(spanText(7_200_000), '2 h');
  assert.equal(spanText(Number.NaN), '');
  assert.equal(sessionDetail(row(), 'working', { task: 'Running tests', workedMs: 180_000 }), 'running tests, 3 min');
  assert.equal(sessionDetail(row(), 'working', { workedMs: 180_000 }), '3 min');
  assert.equal(workingOn({ type: 'command_execution', input: 'npm test' }), 'running npm test');
  assert.equal(workingOn({ type: 'file_change' }), 'editing files');
  assert.equal(workingOn({ type: 'system_notice' }), null);
});

test('today is a time of day, anything older an age', () => {
  const now = new Date(2026, 5, 10, 12, 0).getTime();
  const today = new Date(2026, 5, 10, 7, 8).toISOString();
  const before = new Date(2026, 5, 8, 7, 8).toISOString();
  assert.match(clockOrAgo(today, now, () => '5h ago'), /0?7.08/);
  assert.equal(clockOrAgo(before, now, () => '2d ago'), '2d ago');
  assert.match(sinceText(today, now, () => '5h ago'), /^since 0?7.08/);
  assert.equal(sinceText(before, now, () => '2d ago'), '2d ago');
  assert.equal(clockOrAgo('', now, () => 'x'), '');
});

test('idle says finished only when a turn is known to have ended, failed says why', () => {
  const at = { created_at: '2026-06-10T07:00:00Z', last_active_at: '2026-06-10T07:08:00Z' };
  const agent = row({ status_source: 'turns', ...at } as Partial<SessionLike>);
  assert.equal(sessionDetail(agent, 'other', { lastActive: '07:08' }), 'finished 07:08');
  const fresh = row({ status_source: 'turns', ...at, created_at: '2026-06-10T07:07:50Z' } as Partial<SessionLike>);
  assert.equal(sessionDetail(fresh, 'other', { lastActive: '07:08' }), null, 'just started, no turn yet');
  assert.equal(sessionDetail(row({ status_source: 'screen', ...at } as Partial<SessionLike>), 'other', { lastActive: '07:08' }), null);
  assert.equal(sessionDetail(row({ meta: { last_turn_status: 'completed' } }), 'other', { lastActive: '07:08' }), 'finished 07:08');
  assert.equal(sessionDetail(row({ meta: { last_error_class: 'auth' } }), 'failed', { lastActive: '07:08' }), 'the agent isn’t signed in, 07:08');
  assert.equal(sessionDetail(row({ meta: {} }), 'failed', { lastActive: '2m' }), '2m ago');
});

test('a finished session says when; an idle one leaves the line to where it is', () => {
  assert.equal(sessionDetail(row(), 'done', { lastActive: '2m' }), 'finished 2m ago');
  assert.equal(sessionDetail(row(), 'done', { lastActive: 'now' }), 'finished just now');
  assert.equal(agoText('Nov 3'), 'Nov 3');
  assert.equal(sessionDetail(row(), 'other', { lastActive: '2m' }), null);
});
