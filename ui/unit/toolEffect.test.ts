import { test } from 'node:test';
import assert from 'node:assert/strict';
import { serverToolEffect, toolEffect, toolTitle } from '../src/modules/mcp/toolEffect.ts';
import { pausedRules, ruleAge, ruleLimits, ruleWhere } from '../src/modules/mcp/ruleWords.ts';
import { requestHeading } from '../src/modules/mcp/requestWords.ts';
import { policyTouches } from '../src/modules/mcp/serverRules.ts';

const base = { name: 'otto.git_commit', description: 'Commit.', category: 'Git', enabled: true, mutating: true, gated: true };
const ctx = { approvalsOn: true, outside: false };
const rule = (over: object = {}) => ({ id: 'r1', name: 'Release check', scope: 'session', session_id: 's1', target_kind: 'tool', target: 'git_commit', ...over }) as any;
const say = (over: object, c: object = {}) => {
  const e = toolEffect({ ...base, ...over } as any, { ...ctx, ...c });
  return `${e.what} | ${e.why}`;
};

test('each tool says what a call leads to and why, from its own facts', () => {
  assert.equal(say({ mutating: false, gated: false }), 'Runs | Read-only');
  assert.equal(say({ gated: false }), 'Runs | Needs no approval');
  assert.equal(say({ name: 'otto.ui_click', gated: false }), 'Runs | Needs UI control');
  assert.equal(say({}), 'Asks you | Default');
  assert.equal(say({ irreversible: true }), 'Always asks you | Can’t be undone');
  assert.equal(say({ person_only: true, auto_approved_by: [rule({ scope: 'global' })] }), 'Always asks you | A person decides');
  assert.equal(say({ enabled: false }), 'Off | ');
  assert.equal(say({ enabled: false, session_writer: true }), 'Off | Sessions in Otto can still use it');
  assert.equal(say({}, { approvalsOn: false }), 'Runs | Approvals are off');
});

test('a rule names itself and how far it reaches', () => {
  assert.equal(say({ auto_approved_by: [rule()] }), 'Runs for 1 session | Rule: Release check');
  assert.equal(say({ auto_approved_by: [rule(), rule({ id: 'r2', session_id: 's2' })] }), 'Runs for 2 sessions | 2 rules');
  assert.equal(say({ auto_approved_by: [rule({ scope: 'workspace', workspace_id: 'w1' })] }), 'Runs in 1 workspace | Rule: Release check');
  assert.equal(say({ auto_approved_by: [rule({ scope: 'global', narrowed: true })] }), 'Runs for some calls | Rule: Release check');
  assert.equal(say({ auto_approved_by: [rule({ scope: 'global' })] }), 'Runs | Rule: Release check');
});

test('a token that skips approval counts only while outside clients are let in', () => {
  assert.equal(say({ tokens_skip_approval: 2 }), 'Asks you | Default');
  assert.equal(say({ tokens_skip_approval: 2 }, { outside: true }), 'Asks you | Default · 2 tokens skip it');
  assert.equal(say({ tokens_skip_approval: 1, auto_approved_by: [rule()] }, { outside: true }), 'Runs for 1 session | Rule: Release check · 1 token skips it');
  assert.equal(say({ tokens_skip_approval: 1, irreversible: true }, { outside: true }), 'Asks you | Can’t be undone · 1 token skips it');
});

test('a case a person always decides keeps "Runs" from being the whole truth', () => {
  const e = toolEffect({ ...base, asks_when: 'the target is production', auto_approved_by: [rule({ scope: 'global' })] } as any, ctx);
  assert.equal(e.what, 'Usually runs');
  assert.match(e.sentence, /A person still decides when the target is production\.$/);
});

test('an older daemon that sends no facts is described by its default, never by a guess', () => {
  const { gated: _gated, ...older } = base;
  assert.equal(toolEffect(older as any, ctx).what, 'Asks you');
  assert.equal(toolEffect({ ...older, mutating: false } as any, ctx).why, 'Read-only');
  assert.equal(serverToolEffect(undefined), null);
});

test('a registered server’s tool repeats the daemon’s answer', () => {
  const words = (effect: string, source: string, more: object = {}) => {
    const e = serverToolEffect({ effect, source, then_asks: false, ...more } as any)!;
    return `${e.what} | ${e.why}`;
  };
  assert.equal(words('asks', 'policy', { policy: 'No deletes' }), 'Asks you | Policy: No deletes');
  assert.equal(words('refused', 'allowlist'), 'Refused | Workspace allowlist');
  assert.equal(words('direct', 'server_direct'), 'Runs directly | Otto doesn’t check this server');
  assert.equal(words('previews', 'policy', { policy: 'Dry first', then_asks: true }), 'Previews, then asks you | Policy: Dry first');
  assert.equal(words('runs', 'default'), 'Runs | Default');
});

test('ids read as words', () => {
  assert.equal(toolTitle('otto.create_pr'), 'Create pull request');
  assert.equal(toolTitle('otto.db_query'), 'Database query');
});

test('a request is headed by what it does; a question or a telling title by itself', () => {
  const a = { kind: 'tool_call', tool: 'otto.create_pr', title: 'otto MCP server → otto.create_pr', server_id: null, server_name: 'otto' };
  assert.equal(requestHeading(a as any), 'Create pull request');
  assert.equal(requestHeading({ ...a, tool: 'delete_repo', title: 'github → delete_repo', server_id: 'x', server_name: 'github' } as any), 'Run delete_repo on github');
  assert.equal(requestHeading({ ...a, tool: 'otto.slack_post_message', title: 'Post as you in Slack to #daily' } as any), 'Post as you in Slack to #daily');
  assert.equal(requestHeading({ ...a, kind: 'human_ask', title: 'Ship it?' } as any), 'Ship it?');
});

test('a rule card says where, which calls and until when', () => {
  const full = rule({ created_at: '2026-12-20T10:00:00Z', session_title: 'Release check', enabled: true });
  assert.equal(ruleWhere(rule(), full), 'Only in Release check');
  assert.equal(ruleWhere(rule({ scope: 'global' })), 'Everywhere');
  assert.match(ruleAge(rule(), full), /^Added .+\. Ends with the session\.$/);
  assert.equal(ruleAge(rule({ scope: 'global' })), '');
  assert.deepEqual(ruleLimits(rule({ target_kind: 'category', target: 'Git' })), ['Covers eligible Git changes, not only this tool']);
  assert.deepEqual(ruleLimits(rule(), { ...full, args_match: { repo: 'otto' } }), ['repo = otto']);
  assert.deepEqual(pausedRules([{ ...full, enabled: false }, full], 'git_commit', 'Git').length, 1);
});

test('a server page lists only the policies that can decide its calls', () => {
  const server = { id: 'a', name: 'github' };
  const touches = (match: unknown) => policyTouches({ match } as any, server);
  assert.deepEqual([{}, { server_id: 'a' }, { server_name: 'github', tool: 'x' }, { tool_glob: '*' }].map(touches), [true, true, true, true]);
  assert.deepEqual([{ server_id: 'b' }, { server_name: 'gitlab' }].map(touches), [false, false]);
});
