// Node cards' second line and icon (modules/workflows/editor/nodeSummary.ts):
// one case per family, Default spelled out for an empty model or effort.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { nodeIcon, nodeSummary, nodeTags, modelChip, modelTag, purposeLine, defaultsLine, AGENT_KINDS } from '../src/modules/workflows/editor/nodeSummary.ts';

const n = (kind: string, params: Record<string, unknown> = {}, id = 'n', name = id) => ({ id, kind, name, x: 0, y: 0, params });

test('agent steps say their purpose; the model shows only where it departs from the default', () => {
  assert.equal(nodeSummary(n('agent_prompt', { provider: 'claude', effort: 'high', prompt: 'Write tests from the brief. Then run them.' })), 'Write tests from the brief');
  assert.equal(nodeSummary(n('agent_prompt', {}), { defaultProvider: 'codex' }), 'No prompt yet');
  assert.equal(nodeSummary(n('agent_prompt', { prompt: '# Review\nOTTO_FAKE: ask x' })), 'Review');
  assert.equal(nodeSummary(n('git_pr', {})), 'Opens a pull request');
  assert.equal(purposeLine('OTTO_FAKE: fail\n\n- Summarize the diff: keep it short'), 'Summarize the diff: keep it short');
  assert.equal(purposeLine('x'.repeat(100)).length, 72);
  assert.equal(modelChip({}, ''), 'Default · Default · Default');
  assert.equal(nodeIcon('agent_prompt'), 'assistant');
  assert.equal(nodeIcon('git_pr'), 'assistant');
  assert.ok(!AGENT_KINDS.includes('condition'), 'a condition has no provider');
});

test('model tag: empty for the default provider, model and effort', () => {
  assert.equal(modelTag({ provider: 'claude' }, 'claude'), '');
  assert.equal(modelTag({}, 'claude'), '');
  assert.equal(modelTag({ provider: 'codex' }, 'claude'), 'Codex');
  assert.equal(modelTag({ provider: 'codex', model: 'gpt-5.1-codex', effort: 'xhigh' }, 'claude'), 'Codex · gpt-5.1-codex · Extra high');
  assert.equal(modelTag({ effort: 'high' }, 'claude'), 'High effort');
  assert.match(defaultsLine('claude'), /^Agent steps use Claude with its default model and effort/);
});

test('tags: approval, loop, retry, model and a continued thread, in that order', () => {
  const ids = (node: ReturnType<typeof n> & { retry?: unknown }, ctx = {}) => nodeTags(node as never, ctx).map((t) => t.word);
  assert.deepEqual(ids(n('human_approval', { prompt: 'Ship?' })), ['Approval']);
  assert.deepEqual(ids(n('loop', { max_iterations: 3 })), ['Loop ×3']);
  assert.deepEqual(ids({ ...n('agent_prompt', { provider: 'codex', prompt: 'x' }), retry: { max_attempts: 3, backoff_ms: 1000 } }, { defaultProvider: 'claude' }), ['Retry ×3', 'Codex']);
  const nodes = [n('agent_prompt', {}, 'co', 'Check out PR')];
  assert.deepEqual(ids(n('agent_prompt', { provider: 'claude', continue_from: 'co' }), { nodes, defaultProvider: 'claude' }), ['Continues']);
  assert.deepEqual(ids(n('agent_prompt', { provider: 'claude' }), { defaultProvider: 'claude' }), [], 'the default says nothing');
  assert.deepEqual(ids(n('prepare_context', { provider: 'codex' }), { defaultProvider: 'claude' }), [], 'no prompt: no agent, no model');
  assert.deepEqual(ids({ ...n('script', { command: 'x' }), retry: { max_attempts: 1 } }), [], 'one attempt is no retry');
});

test('the trigger names how runs start and its declared inputs', () => {
  assert.equal(nodeSummary(n('manual_trigger', { inputs: [{ key: 'pr' }, { key: 'base' }, { key: 'goals' }, { key: 'msg' }] }), { triggerKinds: ['chat'] }), 'Chat or manual · 4 inputs');
  assert.equal(nodeSummary(n('manual_trigger')), 'Manual');
  assert.equal(nodeIcon('manual_trigger'), 'play');
});

test('review: lenses × providers and the pass mark', () => {
  const reviewers = [
    { lens: 'a', providers: ['claude', 'codex'] }, { lens: 'b', providers: ['claude'] }, { lens: 'c', providers: ['codex'] },
    { lens: 'd' }, { lens: 'e' }, { lens: 'f' },
  ];
  assert.equal(nodeSummary(n('review_run', { reviewers, threshold: 80 })), '6 lenses × Claude, Codex · pass ≥ 80');
  assert.equal(nodeSummary(n('review_run')), 'Default lenses · pass ≥ 80');
  assert.equal(nodeIcon('review_run'), 'eye');
});

test('deterministic steps say what they do', () => {
  assert.equal(nodeSummary(n('git_checkout', {})), 'PR from input, then branch');
  assert.equal(nodeSummary(n('git_checkout', { mode: 'branch' })), 'Branch from input, then base');
  assert.equal(nodeSummary(n('script', { command: 'bash ~/skills/go/pr_gates.sh "$OTTO_WORKTREE"', timeout_s: 900 })), 'Runs pr_gates.sh · 15 min limit');
  assert.equal(nodeSummary(n('script', {})), 'No command yet');
  assert.equal(nodeSummary(n('post_review_comments', {})), 'Bug and warn inline · notes combined · summary');
  assert.equal(nodeSummary(n('post_review_comments', { inline: [], info: 'skip', summary: false })), 'Nothing inline');
  assert.equal(nodeSummary(n('check', { criteria: [{ verify: 'command' }, { verify: 'human' }, { verify: 'agent' }] })), '3 criteria · 1 by you');
  assert.deepEqual([nodeIcon('git_checkout'), nodeIcon('script'), nodeIcon('post_review_comments'), nodeIcon('check')], ['branch', 'command', 'comment', 'target']);
});

test('delay cards show the effective wait, including the engine’s ten-second cap', () => {
  const wait = (ms: unknown) => nodeSummary(n('delay', { ms }));
  assert.equal(wait(300_000), 'Waits 10 s (maximum)');
  assert.equal(wait(10_000), 'Waits 10 s');
  assert.equal(wait(9_999), 'Waits 9999 ms');
  assert.equal(wait(250), 'Waits 250 ms');
  for (const invalid of [undefined, -1, 1.5, '500']) assert.equal(wait(invalid), 'Waits 0 s');
});

test('flow and I/O steps', () => {
  assert.equal(nodeSummary(n('condition', { expr: 'repos.count > 1' })), 'repos.count > 1');
  assert.equal(nodeSummary(n('loop', { max_iterations: 3, until: 'passed' })), 'Up to 3 times · until passed');
  assert.equal(nodeSummary(n('human_approval', { prompt: 'Publish to Confluence?' })), 'Asks: Publish to Confluence?');
  assert.equal(nodeSummary(n('http_request', { method: 'post', url: 'https://api.example.com/x' })), 'POST api.example.com');
  assert.equal(nodeSummary(n('db_query', { statement: 'SELECT  id\nFROM orders' })), 'SELECT id FROM orders');
  assert.equal(nodeSummary(n('db_execute', { statement: 'DELETE FROM t', allow_write: { by: 'migrated from db_query', at: '2026-12-01' } })), 'DELETE FROM t · migrated from DB Query');
  assert.equal(nodeSummary(n('db_execute', { statement: 'DELETE FROM t', allow_write: { by: 'Ann', at: '2026-12-08' } })), 'DELETE FROM t · writes allowed');
  assert.equal(nodeSummary(n('db_execute', {})), 'No statement yet');
  assert.equal(nodeIcon('db_execute'), 'db');
  assert.equal(nodeSummary(n('channel_notify', { channel: 'slack', message: 'Score {score}' })), 'Slack · Score {score}');
  assert.equal(nodeSummary(n('prepare_context', {})), 'Fetches the Jira ticket', 'no prompt: no agent');
  assert.equal(nodeSummary(n('prepare_context', { prompt: 'Summarise', provider: 'codex' })), 'Summarise');
  assert.equal(nodeIcon('budget_gate'), 'gauge');
  assert.equal(nodeIcon('some_future_kind'), 'box');
});
