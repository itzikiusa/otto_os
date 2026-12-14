import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { Repo, Session } from '../src/lib/api/types.ts';
import { focusSessionCommand, sessionFolder, sessionFolderCommand } from '../src/lib/paletteSessions.ts';
import { repoCommands } from '../src/shell/paletteSources/repos.ts';
import { rankCommands } from '../src/lib/commandSearch.ts';
import { buildRows } from '../src/lib/floatingBar.ts';

const session = {
  id: 's', title: 'Fix tests', provider: 'codex', cwd: '/private/tmp/services/queue/',
  kind: 'agent', connection_id: null, workspace_id: 'w', archived: false, meta: {},
} as Session;

test('same-title sessions show and match their folders while retaining command IDs', () => {
  const commands = [session, { ...session, id: 's2', cwd: '/tmp/payments' }]
    .map((s) => focusSessionCommand(s, () => s.id, s.id === 's'));
  assert.equal(commands[0].detail, 'queue · codex');
  assert.equal(commands[1].detail, 'payments · codex');
  assert.equal(commands[1].title, 'Focus Fix tests');
  assert.equal(rankCommands(commands, 'payments', {})[0].cmd.id, 'session.s2');
  assert.equal(rankCommands(commands, 'services', {})[0].cmd.id, 'session.s');
  assert.equal(rankCommands(commands, 'codex', {}).length, 2);
  const active = rankCommands(commands, 'active session', {}).map((r) => r.cmd);
  assert.equal(buildRows('active session', active)[0].kind, 'cmd');
  assert.equal(active[0].run(), 's');
});

test('session folder command encodes the exact local root and wins over Ask Otto', () => {
  let path = '';
  const root = sessionFolder({ ...session, cwd: '/private/tmp/One & Two/#界?x/' });
  assert.equal(root, '/tmp/One & Two/#界?x');
  const cmd = sessionFolderCommand('s', root, (p) => { path = p; });
  assert.equal(buildRows('session folder', [cmd])[0].kind, 'cmd');
  cmd.run();
  assert.equal(path.split('?')[0], 'ide');
  assert.deepEqual([...new URLSearchParams(path.split('?')[1])], [['root', root]]);
});

test('absent, archived, hidden, remote, and non-project sessions supply no local destination', () => {
  assert.equal(sessionFolder(null), null);
  const cases: Partial<Session>[] = [
    { archived: true }, { meta: { ide_terminal: true } }, { meta: { source: 'workflow' } },
    { kind: 'connection' }, { connection_id: 'connection' }, { cwd: 'relative' },
    { cwd: '/' }, { cwd: '/Users/person' }, { cwd: '/private/tmp/' },
  ];
  for (const input of cases) assert.equal(sessionFolder({ ...session, ...input }), null, JSON.stringify(input));
  assert.equal(focusSessionCommand({ ...session, kind: 'connection' }, () => {}).detail, 'codex');
});

test('session repo marks the deepest matching Git command only in its workspace', () => {
  const repos = [
    ['other', '/tmp/services/queue', 'other'], ['outer', '/tmp/services', 'w'],
    ['inner', '/private/tmp/services/queue/', 'w'], ['prefix', '/tmp/services/queue/src', 'w'],
  ].map(([id, path, workspace_id]) => ({ id, name: id, path, workspace_id } as Repo));
  const root = '/tmp/services/queue/src2';
  const paths: string[] = [];
  const commands = repoCommands(repos, (r) => paths.push(r), root, 'w');
  assert.equal(commands.length, repos.length);
  assert.deepEqual(commands.filter((c) => c.title.includes('Session repo')).map((c) => c.id), ['repo.inner']);
  const ranked = rankCommands(commands, 'session repo', {}).map((r) => r.cmd);
  assert.equal(buildRows('session repo', ranked)[0].kind, 'cmd');
  ranked[0].run();
  assert.deepEqual(paths, ['git/inner']);
  assert.equal(repoCommands(repos, () => {}, root, 'unknown').some((c) => c.title.includes('Session repo')), false);
});
