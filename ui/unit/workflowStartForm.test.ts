// The start-a-run form (modules/workflows/runs/startForm.ts): fields from the
// Start step's inputs or the chat keys, the payload (empty optionals left
// out, goals as a list, the message also the prompt — what a chat message
// with the same values gives the run), Run again's prefill (this page, not
// the old thread, unless picked), and JSON both ways.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { buildInput, chatOrigin, DEFAULT_FIELDS, fromJson, prefill, startFields, startProblem } from '../src/modules/workflows/runs/startForm.ts';

/** What the chat trigger puts in a run's input (crates/otto-workflows/src/chat.rs). */
const chatInput = {
  trigger: 'chat', origin_workspace_id: 'w1', channel: 'slack', chat: 'C0123', thread: '1794.2', user: 'U9', name: 'PR Reviewer',
  msg: 'Check the cap', prompt: 'Check the cap', jira_ticket: 'PAY-907', working_directory: null, base: 'main',
  pr: 'payments-api #412', pr_branch: null, relevant_info: [], goals: ['Cap per session', 'No N+1'], raw: 'Action: Workflow …',
};

test('fields: the declared inputs, else the chat keys in the chat message’s order', () => {
  assert.deepEqual(startFields({}).map((f) => f.key), ['pr', 'jira_ticket', 'pr_branch', 'base', 'goals', 'msg']);
  assert.deepEqual(startFields({ working_directory: '~/src/app' }).at(-1), { key: 'working_directory', label: 'Working folder', placeholder: '~/src/app' });
  const declared = startFields({ inputs: [{ key: 'ticket', label: 'Ticket', required: true }, { key: 'notes', multiline: true }, { key: 'Bad Key' }] });
  assert.deepEqual(declared, [{ key: 'ticket', label: 'Ticket', required: true }, { key: 'notes', label: 'notes', multiline: true }]);
  const goals = startFields({ inputs: [{ key: 'goals', label: 'Goals', multiline: true }] });
  assert.deepEqual(buildInput(goals, { values: { goals: 'a\nb' }, extra: {} }), { goals: ['a', 'b'] }, 'a declared goals input is a list too');
});

test('payload: empty optionals left out, goals one per line → a list, the message is also the prompt', () => {
  const input = buildInput(DEFAULT_FIELDS, { values: { pr: ' #412 ', jira_ticket: '', goals: 'Cap per session\n\n No N+1 ', msg: 'Check the cap' }, extra: {} });
  assert.deepEqual(input, { pr: '#412', goals: ['Cap per session', 'No N+1'], msg: 'Check the cap', prompt: 'Check the cap' });
  // The keys and values a chat message with the same fields gives the run.
  const fromChat = Object.fromEntries(Object.entries(chatInput).filter(([k, v]) => ['pr', 'jira_ticket', 'base', 'goals', 'msg', 'prompt'].includes(k) && v !== null));
  const same = buildInput(DEFAULT_FIELDS, { values: { pr: 'payments-api #412', jira_ticket: 'PAY-907', base: 'main', goals: 'Cap per session\nNo N+1', msg: 'Check the cap' }, extra: {} });
  assert.deepEqual(same, fromChat);
});

test('Run again: the earlier input fills the form; who/where/raw and the result routing are dropped', () => {
  const s = prefill(DEFAULT_FIELDS, chatInput);
  assert.deepEqual(s.values, { msg: 'Check the cap', jira_ticket: 'PAY-907', base: 'main', pr: 'payments-api #412', goals: 'Cap per session\nNo N+1' });
  assert.deepEqual(s.extra, { relevant_info: [] }, 'keys without a field stay (in JSON)');
  const again = buildInput(DEFAULT_FIELDS, s);
  for (const k of ['channel', 'chat', 'thread', 'trigger', 'result_chat']) assert.ok(!(k in again), `${k} is not sent: the result goes to this page`);
});

test('the original thread is offered from the run’s input and, when picked, routes the result there', () => {
  const origin = chatOrigin(chatInput);
  assert.deepEqual(origin, { channel: 'slack', chat: 'C0123', thread: '1794.2' });
  assert.equal(chatOrigin({ msg: 'manual' }), null);
  assert.deepEqual(chatOrigin({ result_channel: 'telegram', result_chat: '-100', thread: 'x' }), { channel: 'telegram', chat: '-100' });
  const input = buildInput(DEFAULT_FIELDS, { values: { pr: '#5' }, extra: {} }, origin);
  assert.deepEqual(input, { pr: '#5', result_channel: 'slack', result_chat: 'C0123', result_thread: '1794.2' });
});

test('JSON both ways: fields and extra keys round-trip; bad JSON is an error, not a payload', () => {
  const state = { values: { pr: '#7', goals: 'a\nb' }, extra: { repos: [{ repo: 'app' }] } };
  const text = JSON.stringify(buildInput(DEFAULT_FIELDS, state), null, 2);
  const back = fromJson(DEFAULT_FIELDS, text);
  assert.deepEqual(back, state);
  assert.deepEqual(buildInput(DEFAULT_FIELDS, back as typeof state), JSON.parse(text));
  assert.match((fromJson(DEFAULT_FIELDS, '{"pr":') as { error: string }).error, /isn’t valid JSON/);
  assert.match((fromJson(DEFAULT_FIELDS, '[1]') as { error: string }).error, /JSON object/);
  assert.deepEqual(fromJson(DEFAULT_FIELDS, '  '), { values: {}, extra: {} });
});

test('Run is held for a required field or a template value', () => {
  const fields = startFields({ inputs: [{ key: 'ticket', label: 'Ticket', required: true }] });
  assert.equal(startProblem(fields, { values: {}, extra: {} }, {}), 'Fill in Ticket.');
  const state = { values: { ticket: 'X-1' }, extra: { repo: '<repo id>' } };
  assert.match(startProblem(fields, state, buildInput(fields, state))!, /placeholder in “repo”/);
  assert.equal(startProblem(fields, { values: { ticket: 'X-1' }, extra: {} }, { ticket: 'X-1' }), null);
});

test('P0: Only this page strips external result-routing keys even when present in JSON extra', () => {
  const fields = startFields({});
  const parsed = fromJson(fields, JSON.stringify({
    pr: '#99',
    result_channel: 'slack',
    result_chat: 'C999',
    result_thread: '123.45',
    result_webhook: 'https://hooks.example/x',
    chat_updates: 'per_step',
  }));
  assert.ok(!('error' in parsed));
  const payload = buildInput(fields, parsed, null);
  assert.deepEqual(payload, { pr: '#99' });
  for (const k of ['result_channel', 'result_chat', 'result_thread', 'result_webhook', 'chat_updates']) {
    assert.ok(!(k in payload), `${k} stripped when Only this page is selected`);
  }
});

test('JSON types (boolean, number, object, array) are preserved when round-tripping configured fields', () => {
  const fields = startFields({
    inputs: [
      { key: 'dry_run', label: 'Dry run' },
      { key: 'retries', label: 'Retries' },
      { key: 'opts', label: 'Options' },
      { key: 'goals', label: 'Goals', multiline: true },
    ],
  });
  const input = { dry_run: true, retries: 3, opts: { strict: false, tags: ['a', 'b'] }, goals: ['g1', 'g2'] };
  const parsed = fromJson(fields, JSON.stringify(input));
  assert.ok(!('error' in parsed));
  const rebuilt = buildInput(fields, parsed, null);
  assert.strictEqual(rebuilt.dry_run, true);
  assert.strictEqual(rebuilt.retries, 3);
  assert.deepEqual(rebuilt.opts, { strict: false, tags: ['a', 'b'] });
  assert.deepEqual(rebuilt.goals, ['g1', 'g2']);
});

test('a declared constructor input is a blank field until filled, including typed JSON', () => {
  const fields = startFields({ inputs: [{ key: 'constructor', required: true }] });
  const empty = { values: {}, extra: {} };
  assert.deepEqual(buildInput(fields, empty), {});
  assert.match(startProblem(fields, empty, {})!, /constructor/);
  assert.deepEqual(buildInput(fields, prefill(fields, { constructor: 0 })), { constructor: 0 });
});

test('repeated declarations yield one keyed control and retain required validation', () => {
  const fields = startFields({ inputs: [{ key: 'ticket', label: 'Ticket' }, { key: 'ticket', required: true }] });
  assert.deepEqual(fields, [{ key: 'ticket', label: 'Ticket', required: true }]);
});

test('an explicit prompt distinct from msg survives JSON and Run again', () => {
  const fields = startFields({ inputs: [{ key: 'msg' }, { key: 'prompt' }] });
  const input = { msg: 'description', prompt: 'instructions' };
  const parsed = fromJson(fields, JSON.stringify(input));
  assert.ok(!('error' in parsed));
  assert.deepEqual(buildInput(fields, parsed), input);
  assert.deepEqual(buildInput(DEFAULT_FIELDS, prefill(DEFAULT_FIELDS, input)), input);
});

test('declared routing fields cannot override Only this page or add recipients to a chosen thread', () => {
  const fields = startFields({ inputs: [{ key: 'ticket' }, { key: 'result_webhook' }, { key: 'result_thread' }] });
  const parsed = fromJson(fields, JSON.stringify({ ticket: 'T-1', result_webhook: 'https://example.invalid', result_thread: 'old' }));
  assert.ok(!('error' in parsed));
  assert.deepEqual(buildInput(fields, parsed), { ticket: 'T-1' });
  assert.deepEqual(buildInput(fields, parsed, { channel: 'slack', chat: 'C' }), { ticket: 'T-1', result_channel: 'slack', result_chat: 'C' });
});

test('workflow picker and Clear drop the previous review override and validation state', async () => {
  const { componentFunctions } = await import('./componentFunctions.ts');
  const ctx = componentFunctions(new URL('../src/modules/workflows/runs/StartRunModal.svelte', import.meta.url), ['resetChoices'], {
    reviewMode: "orchestrator", error: "workflow A failed", tried: true, validationFailed: true,
    fromRun: true, sendTo: "page", jsonDraft: null, jsonError: "", routingStrippedNotice: false,
  });
  ctx.resetChoices();
  assert.equal(ctx.reviewMode, '');
  assert.equal(ctx.error, '');
  assert.equal(ctx.tried, false);
  assert.equal(ctx.validationFailed, false);
});

test('Run again preserves a declared manual name but discards the chat sender', () => {
  const fields = startFields({ inputs: [{ key: 'name', required: true }] });
  assert.deepEqual(buildInput(fields, prefill(fields, { name: 'Release' })), { name: 'Release' });
  assert.equal(prefill(fields, chatInput).values.name, undefined);
});

test('refreshing a workflow while Start is open preserves edits, switching workflows restores its draft', async () => {
  const { componentFunctions } = await import('./componentFunctions.ts');
  const c = componentFunctions(new URL('../src/modules/workflows/runs/StartRunModal.svelte', import.meta.url), ['restoreSelection'], {
    untrack: (f: () => any) => f(),
    form: null, fields: DEFAULT_FIELDS, wf: { id: 'a' }, prefill: null, fromRun: false, restoredId: undefined,
    loadDraft: (id: string) => ({ values: { msg: id }, extra: {} }),
  });
  c.restoreSelection();
  c.form.values.msg = 'typed';
  c.fields = [...DEFAULT_FIELDS]; c.wf = { id: 'a' }; c.restoreSelection();
  assert.equal(c.form.values.msg, 'typed');
  c.wf = { id: 'b' }; c.restoreSelection();
  assert.equal(c.form.values.msg, 'b');
});
