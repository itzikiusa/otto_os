import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { Session } from '../src/lib/api/types.ts';
import { focusSessionCommands, listedSession } from '../src/lib/paletteSessions.ts';

const sample = {
  kind: 'agent', title: 'Build', provider: 'shell', workspace_id: 'demo', archived: false,
  id: 'session-north', cwd: '/project/North & 東京/app/Console', meta: {}, connection_id: null,
} as Session;

test('same title, provider and folder show a distinguishing local suffix', () => {
  const other = { ...sample, id: 'session-south', cwd: '/project/South & 東京/app/Console' };
  const rows = focusSessionCommands([sample, other], s => s.id, other.id);
  assert.deepEqual(rows.map(r => r.detail), ['North & 東京/app/Console · shell', 'South & 東京/app/Console · shell']);
  assert.equal(rows[0].run(), sample.id);
  assert.equal(rows[1].run(), other.id);
  assert.match(rows[1].title, /Active session/);
});

test('identical paths stay short and connection sessions never reveal remote paths', () => {
  for (const session of [sample, { ...sample, connection_id: 'remote' }]) {
    const rows = focusSessionCommands([session, { ...session, id: 'session-second' }], s => s.id);
    assert.notEqual(rows[0].detail, rows[1].detail);
    for (const row of rows) {
      assert.doesNotMatch(row.detail!, /project/);
      if (session.connection_id) assert.doesNotMatch(row.detail + ' ' + row.keywords, /Console/);
    }
  }
});

test('only foreground sessions allowed in Agents appear in the lookup', () => {
  assert.equal(listedSession(sample), true);
  assert.equal(listedSession({ ...sample, meta: { source: 'workflow' } }), false);
  assert.equal(listedSession({ ...sample, meta: { ide_terminal: true } }), false);
  assert.equal(listedSession({ ...sample, meta: { ide_terminal: true, show_in_agents: true } }), true);
  assert.equal(listedSession({ ...sample, archived: true }), false);
});
