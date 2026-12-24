import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { argsLine, pendingOf, recentDenials, summarySentences } from '../src/modules/mcp/mcpHome.ts';
import { asMeEverywhere, catalogRows, firstSentence, parseRuleFilter, toolState } from '../src/modules/mcp/toolCatalog.ts';

const tool = (name: string, category: string, enabled = true, mutating = false, extra = {}) => ({ name, category, enabled, mutating, description: `Does ${name}. Then more detail.`, ...extra });
const CATALOG = [tool('otto.git_status', 'Git'), tool('otto.git_push', 'Git', true, true), tool('otto.git_delete', 'Git', false, true), tool('otto.run_workflow', 'Workflows', true, true, { approval_exempt: true })];

test('the catalog opens collapsed: one row per category with its count', () => {
  const rows = catalogRows(CATALOG, new Set(), '');
  assert.deepEqual(rows.map((r) => (r.kind === 'cat' ? `${r.cat} ${r.on}/${r.total}` : r.key)), ['Git 2/3', 'Workflows 1/1']);
});

test('an open category lists its tools; a search opens every category it matches', () => {
  assert.deepEqual(catalogRows(CATALOG, new Set(['Git']), '').map((r) => r.key), ['cat:Git', 'tool:otto.git_status', 'tool:otto.git_push', 'tool:otto.git_delete', 'cat:Workflows']);
  const found = catalogRows(CATALOG, new Set(), 'push');
  assert.deepEqual(found.map((r) => r.key), ['cat:Git', 'tool:otto.git_push']);
  assert.equal(found[0].kind === 'cat' && found[0].total, 3, 'counts stay the category’s');
});

test('each tool says its state in words; descriptions show their first sentence', () => {
  assert.deepEqual(CATALOG.map((t) => toolState(t, true)), ['Allowed', 'Asks first', 'Off', 'Runs without asking']);
  assert.equal(toolState(CATALOG[1], false), 'Runs without asking');
  const edit = tool('otto.update_workflow', 'Workflows', true, true);
  assert.equal(toolState(edit, false), 'Asks first');
  assert.equal(toolState({ ...edit, approval_exempt: true }, false), 'Runs without asking');
  assert.equal(firstSentence('Search code for a literal query. Returns file:line matches.'), 'Search code for a literal query.');
  assert.equal(firstSentence('No full stop here\nsecond line'), 'No full stop here');
});

const NOW = Date.parse('2026-11-24T10:00:00Z');
const appr = (status: string, decidedDaysAgo: number | null = null) => ({
  kind: 'tool_call', tool: 'otto.git_push', title: 'Push', args_redacted_json: '{}', status,
  decided_at: decidedDaysAgo === null ? null : new Date(NOW - decidedDaysAgo * 86_400_000).toISOString(), expires_at: null,
});

test('a request says what it will do from its redacted arguments', () => {
  assert.equal(argsLine({ tool: 'otto.git_push', args_redacted_json: JSON.stringify({ repo: 'otto', branch: 'fx/x', force: false, files: ['a'], body: 'x'.repeat(80) }) }), 'otto.git_push · repo otto · branch fx/x · force false');
  assert.equal(argsLine({ tool: 'otto.create_pr', args_redacted_json: 'not json' }), 'otto.create_pr');
  // An opaque id is no words (design review 2, M11): the title names the repository.
  assert.equal(argsLine({ tool: 'otto.create_pr', args_redacted_json: JSON.stringify({ repo_id: '01M86VCZNC85CVYV0HQY0HDKQH', target_branch: 'main' }) }), 'otto.create_pr · target_branch main');
});

test('pending first; denials counted for the last 7 days only', () => {
  const list = [appr('pending'), appr('denied', 1), appr('denied', 9), appr('approved', 0)];
  assert.equal(pendingOf(list).length, 1);
  assert.equal(recentDenials(list, NOW), 1);
});

test('four sentences, one link each, in words', () => {
  const s = summarySentences({
    servers: [{ health_status: 'healthy' }, { health_status: 'unknown' }],
    tools: [
      { enabled: true, mutating: true },
      { enabled: true, mutating: false },
      { enabled: false, mutating: true },
    ],
    rules: 0,
    approvalsOn: true,
    approvals: [appr('denied', 2), appr('denied', 3)],
    now: NOW,
  });
  assert.deepEqual(s.map((x) => x.text), [
    '2 external servers: 1 connected, 1 not checked.',
    'Agents may use 2 of Otto’s 3 tools; 1 of them can change things.',
    'Every call that can change things asks a person first.',
    '2 calls denied in the last 7 days.',
  ]);
  assert.deepEqual(s.map((x) => x.to), ['mcp/servers', 'mcp/access', 'mcp/access', 'mcp/audit']);
});

test('what is still loading is left out; rules and an approvals-off switch read plainly', () => {
  const s = summarySentences({ servers: null, tools: null, rules: 3, approvalsOn: true, approvals: [], now: NOW });
  assert.deepEqual(s.map((x) => x.text), [
    'Calls that can change things ask a person first; 3 auto-approve rules let some run without asking.',
    'No calls were denied in the last 7 days.',
  ]);
  const off = summarySentences({ servers: [], tools: null, rules: 0, approvalsOn: false, approvals: [], now: NOW });
  assert.equal(off[0].text, 'No external MCP servers yet.');
  assert.match(off[1].text, /turned off/);
});

test('denials not loaded (yet, or failed) say nothing instead of "No calls were denied"', () => {
  const s = summarySentences({ servers: null, tools: null, rules: null, approvalsOn: true, approvals: null, now: Date.now() });
  assert.deepEqual(s.map((x) => x.testid), []);
});

test('missing approval policy never implies that every change asks first', () => {
  for (const rules of [0, 3]) {
    const rows = summarySentences({ servers: null, tools: null, rules, approvalsOn: null, approvals: [], now: NOW });
    assert.equal(rows[0].text, 'Approval policy unavailable.');
    assert.equal(rows[0].link, 'Review tools');
    assert.equal(rows[1].testid, 'mcp-sum-denials');
  }
});

test('a failed status refresh cannot reuse an old approval switch alongside new rules', async () => {
  const home = componentFunctions(new URL('../src/modules/mcp/McpHome.svelte', import.meta.url), ['load'], {
    loadGeneration: 0, ownError: null, status: { require_approval_dangerous: true }, rules: 3, denied: null,
    mcpCpApi: { cpOttoServer: async () => { throw new Error('offline'); }, cpApprovals: async () => [] },
    mcpCpExtraApi: { autoApproveRules: async () => ({ rules: [] }) },
    loadErrorText: (e: Error) => e.message,
  });
  await home.load();
  assert.equal(home.status, null);
  assert.equal(home.rules, 0);
  assert.equal(home.ownError, 'offline');
});

test('the catalog distinguishes a workspace rule, a global rule and Slack identities', () => {
  const scoped = { auto_approved_by: [{ scope: 'workspace' }] };
  const global = { auto_approved_by: [{ scope: 'global' }] };
  const post = (extra = {}) => tool('otto.slack_post_message', 'Channels', true, true, extra);
  assert.equal(toolState(tool('otto.git_push', 'Git', true, true, scoped), true), 'Scoped rules');
  assert.equal(toolState(tool('otto.git_push', 'Git', true, true, global), true), 'Runs without asking');
  assert.equal(toolState(post(), true), 'Asks first');
  assert.equal(toolState(post(scoped), true), 'Scoped Slack rules');
  assert.equal(toolState(post({ auto_approved_by: [{ scope: 'global', narrowed: true }] }), true), 'Scoped Slack rules');
  assert.equal(toolState(post(global), true), 'Bot won’t ask · posts as you still ask');
  assert.equal(toolState(post(), false), 'Bot won’t ask · posts as you still ask');
  assert.equal(toolState({ ...post(global), person_only: true }, false), 'Asks first');
  assert.equal(toolState(tool('otto.slack_upload_file', 'Channels', true, true, global), false), 'Asks first');
  assert.equal(toolState(tool('otto.slack_mark_unread', 'Channels', true, true, global), false), 'Asks first');
});

test('a Slack tool says who still asks, and never counts another person’s rule or an uncovered account', () => {
  const acme = { team_id: 'T1', user_id: 'U1' }, globex = { team_id: 'T2', user_id: 'U7' };
  const bot = { scope: 'global' };
  const me = (extra = {}) => ({ scope: 'global', narrowed: true, slack_as_me: { team: 'T1', slack_member_id: 'U1', everywhere: true, mine: true, ...extra } });
  const post = (...auto_approved_by: object[]) => tool('otto.slack_post_message', 'Channels', true, true, { auto_approved_by });
  const react = { ...post(bot), name: 'otto.slack_react' };
  const cases: [object, typeof acme[] | null, string][] = [
    [post(bot, me()), [acme], 'Runs without asking'],
    [post(bot), [acme], 'Bot won’t ask · posts as you still ask'],
    [react, [acme], 'Bot won’t ask · reactions as you still ask'],
    [post(me()), [acme], 'Posts as you won’t ask · bot still asks'],
    [post(me(), { scope: 'session' }), [acme], 'Posts as you won’t ask · bot sometimes asks'],
    // Another person's rule, or one for an account no longer connected.
    [post(bot, me({ mine: false })), [acme], 'Bot won’t ask · posts as you still ask'],
    [post(me({ mine: false })), [acme], 'Asks first'],
    [post(bot, me()), [], 'Bot won’t ask · posts as you still ask'],
    [post(bot, me({ slack_member_id: 'U9' })), [acme], 'Bot won’t ask · some posts as you still ask'],
    // One of two accounts, one channel, or accounts not read yet.
    [post(bot, me()), [acme, globex], 'Bot won’t ask · some posts as you still ask'],
    [post(bot, me(), me({ team: 'T2', slack_member_id: 'U7' })), [acme, globex], 'Runs without asking'],
    [post(bot, me({ everywhere: false })), [acme], 'Bot won’t ask · some posts as you still ask'],
    [post(me({ everywhere: false })), [acme], 'Scoped Slack rules'],
    [post(bot, me()), null, 'Bot won’t ask · some posts as you still ask'],
  ];
  for (const [t, accounts, want] of cases) assert.equal(toolState(t as typeof react, true, accounts), want);
  assert.equal(toolState(post(me()), false, [acme]), 'Runs without asking', 'default approvals off covers the bot only');
});

test('the as-you switch finds only its own person, account, tool and shape', () => {
  const rule = { scope: 'global' as const, target: 'slack_post_message', created_by: 'me', args_match: { team: 'T1', slack_member_id: 'U1', channel: '*' } };
  const is = (r: object, name = 'otto.slack_post_message') => asMeEverywhere({ ...rule, ...r }, name, 'me', { team_id: 'T1', user_id: 'U1' });
  assert.equal(is({}), true);
  assert.equal(is({}, 'otto.slack_react'), false);
  for (const other of [{ created_by: 'bob' }, { scope: 'workspace' }, { args_match: null }, { args_match: { ...rule.args_match, channel: 'C00000001' } }, { args_match: { ...rule.args_match, slack_member_id: 'U2' } }])
    assert.equal(is(other), false, JSON.stringify(other));
});

test('incomplete argument filters never silently broaden auto-approval', () => {
  assert.equal(parseRuleFilter('   '), undefined);
  assert.deepEqual(parseRuleFilter(' channel=#daily, text = a=b '), { channel: '#daily', text: 'a=b' });
  for (const input of ['channel', 'channel=', '=x', 'channel=#daily, as', 'channel=x, channel=y', 'name=x,']) {
    assert.equal(parseRuleFilter(input), null, input);
  }
});
