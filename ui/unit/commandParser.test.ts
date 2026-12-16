import { test } from 'node:test';
import assert from 'node:assert/strict';
import { spawnSync } from 'node:child_process';
import { parseClose, parseCommand, resolveProvider } from '../src/lib/commandParser.ts';

test('a range above the exact integer limit returns without blocking input', () => {
  // Run separately so a regression in the synchronous parser cannot hang the suite.
  const path = new URL('../src/lib/commandParser.ts', import.meta.url);
  const result = spawnSync(process.execPath, ['--experimental-strip-types', '--input-type=module', '-e',
    `import { parseClose } from '${path.href}';
     console.log(parseClose('close sessions 9007199254740992-9007199254740992'));`],
    { timeout: 3000, encoding: 'utf8' });
  assert.ifError(result.error);
  assert.equal(result.status, 0, result.stderr);
  assert.equal(result.stdout.trim(), 'null');
});

test('invalid positions do not select every provider session or a partial range', () => {
  for (const target of ['0', '65', '2-65', '4 through 2', '1, 999', '-1', '1.5']) {
    assert.equal(parseClose('close claude sessions ' + target), null, target);
  }
  assert.deepEqual(parseClose('close claude sessions 1, 62–64, 62')?.positions, [1, 62, 63, 64]);
  assert.deepEqual(parseClose('close claude sessions 1 through 3')?.positions, [1, 2, 3]);
  assert.equal(parseClose('close claude sessions')?.all, true);
});

test('provider digits are not extra session positions', () => {
  for (const name of ['gpt-5', 'gpt5', 'assistant-23']) {
    const request = parseClose('close ' + name + ' session 2', ['assistant-23']);
    assert.equal(request?.provider, name === 'assistant-23' ? name : 'codex');
    assert.deepEqual(request?.positions, [2]);
  }
});

test('an unmatched close instruction cannot fall through into an instant spawn', () => {
  assert.equal(parseCommand('close 99 claude sessions'), null);
});

test('the deterministic spawn path respects the daemon per-action limit after merging', () => {
  assert.deepEqual(parseCommand('open 8 codex'), [{ action: 'spawn_sessions', provider: 'codex', count: 8 }]);
  assert.equal(parseCommand('open 5 codex and 4 codex'), null);
  assert.equal(parseCommand('open 9 codex'), null);
});

test('prototype properties are not providers or count words', () => {
  assert.equal(resolveProvider('constructor'), null);
  assert.equal(parseCommand('open constructor'), null);
  assert.equal(resolveProvider('constructor', ['constructor']), 'constructor');
});

test('a negative spawn count cannot turn into a positive one', () => {
  assert.equal(parseCommand('open -2 codex sessions'), null);
  assert.equal(parseCommand('open 0.5 claude sessions'), null);
});

test('exclusions must not widen a close selection to every session', () => {
  for (const request of ['close all sessions except 2', 'close all but session 2', 'close sessions 1-4 excluding 3']) {
    assert.equal(parseClose(request), null, request);
  }
});

test('number words in a close request narrow the selection just like digits', () => {
  assert.deepEqual(parseClose('close claude session two')?.positions, [2]);
  assert.deepEqual(parseClose('close sessions two through four')?.positions, [2, 3, 4]);
});

test('only a broadcast addressed to everyone can run from the command parser', () => {
  assert.deepEqual(parseCommand('tell everyone to run tests'), [{ action: 'broadcast', text: 'run tests' }]);
  for (const request of ['please do not tell everyone to stop', 'message missing: run all tests', 'ask missing to open codex']) {
    assert.equal(parseCommand(request), null, request);
  }
});

test('negation and unknown explicit addressees cannot silently open sessions', () => {
  for (const text of ["don't open claude", 'do not open 2 codex', 'missing: open codex', '@missing open claude']) {
    assert.equal(parseCommand(text), null, text);
  }
});

test('digit counts before session nouns stay ambiguous just like number words', () => {
  assert.equal(parseClose('close 2 claude sessions'), null);
  assert.equal(parseClose('close two claude sessions'), null);
  assert.deepEqual(parseClose('close claude session 2')?.positions, [2]);
});

test('a numbered range includes the middle position even with # prefixes', () => {
  assert.deepEqual(parseClose('close sessions #1-#3')?.positions, [1, 2, 3]);
  assert.equal(parseClose('close sessions 1 through'), null);
  assert.equal(parseClose('close sessions - 1'), null);
});
