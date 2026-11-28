import assert from 'node:assert/strict';
import { test } from 'node:test';
import { lspActionsFrom, type RawAction } from '../src/lib/components/cm-ide-lsp-actions.ts';

// The Jenkinsfile server's JX005 fix ("Pin node to its current digest") is a quick fix
// whose edit needs the daemon's registry lookup: offered among the Fixes, looked up
// only when the person highlights or picks it.
test('the Jenkinsfile digest pin is a lazy, preferred fix; other quick fixes still come apart', () => {
  const uri = 'file:///p/Jenkinsfile';
  const range = { start: { line: 16, character: 34 }, end: { line: 16, character: 38 } };
  const raw: RawAction[] = [
    { title: 'Pin node to its current digest', kind: 'quickfix', isPreferred: true, command: { title: 'Pin node to its current digest', command: 'otto.jenkins.pinImageDigest', arguments: [{ uri, range, image: 'node' }] } },
    { title: 'Suppress JX005 here (write the reason after the colon)', kind: 'quickfix', edit: { changes: { [uri]: [{ range, newText: '' }] } } },
  ];
  let calls = 0;
  const rpc = { request: async () => { calls += 1; return null; } };
  for (const opts of [{ canResolve: false, commands: false }, { canResolve: true, commands: true }]) {
    const actions = lspActionsFrom(raw, rpc, opts);
    assert.deepEqual(actions.map((a) => [a.title, a.group, a.isPreferred]), [['Pin node to its current digest', 'fix', true]]);
    assert.ok(actions[0].edits && !actions[0].execute, 'an edit the IDE makes, never a server command');
  }
  assert.equal(calls, 0, 'nothing is asked of the server');
});
