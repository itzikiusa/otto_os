import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { FileDiff, Session } from '../src/lib/api/types';
import { availableTarget, diffFile, diffSource, sameTarget } from '../src/lib/agentHandoff.ts';

const target: Session = {
  id: 'agent', workspace_id: 'ws', title: 'Editing', provider: 'codex', status: 'idle', kind: 'agent',
  created_by: 'demo', created_at: '2026-12-01T00:00:00Z', cwd: '/example', provider_session_id: 'thread',
  connection_id: null, live: true, archived: false, last_active_at: '2026-12-02T00:00:00Z', meta: {},
};
test('only a live, uninterrupted recipient can accept the reviewed draft', () => {
  assert.equal(sameTarget(target, { ...target, status: 'working', last_active_at: 'later' }), true);
  assert.equal(sameTarget(target, null), false);
  const stale: Partial<Session>[] = [
    { meta: { ide_terminal: true } }, { meta: { source: 'review' } },
    { workspace_id: 'other' }, { title: 'Other' }, { id: 'changed' }, { kind: 'connection' },
    { provider: 'claude' }, { created_by: 'someone' }, { created_at: 'later' }, { cwd: '/other' },
    { provider_session_id: 'later' }, { connection_id: 'other' }, { status: 'exited' },
    { status: 'reconnectable' }, { archived: true }, { live: false }, { live: undefined }, { prompt_waiting: true },
  ];
  for (const change of stale) assert.equal(sameTarget(target, { ...target, ...change }), false, JSON.stringify(change));
  assert.equal(availableTarget({ ...target, live: undefined }, 'ws'), true);
  // An agent that only ended its turn with a question takes a message.
  assert.equal(availableTarget({ ...target, prompt_waiting: false, waiting: { kind: 'question', text: 'Red or blue?' } }, 'ws'), true);
});

const file: FileDiff = {
  path: 'new.txt', old_path: 'notes.txt', is_binary: false, fingerprint: 'v1',
  hunks: [{ header: '@@ -1 +1 @@', lines: [{ origin: 'add', content: 'Friday', old_line: null, new_line: 1 }] }],
};
test('partial, unrelated and binary diffs do not offer a draft', () => {
  const path = file.path;
  assert.equal(diffFile({ files: [file] }, path), file);
  assert.equal(diffFile({ files: [file] }, 'other'), null);
  assert.equal(diffFile({ files: [file, file] }, path), null);
  assert.equal(diffFile({ files: [file], truncated: true }, path), null);
  for (const flags of [{ is_binary: true }, { hunks_omitted: true }, { too_large: true }, { hunks: [] }, { fingerprint: '' }]) {
    assert.equal(diffFile({ files: [{ ...file, ...flags }] }, path), null);
  }
});

test('rechecks both displayed lines and fingerprint, including a staged rename', async () => {
  const ctl = new AbortController();
  let latest = file;
  const source = diffSource(file, '/diff?target=staged&ignore_whitespace=true', () => true, async signal => {
    assert.equal(signal, ctl.signal);
    return { files: [latest] };
  });
  assert.match(source.title, /Staged diff · new.txt/);
  assert.match(source.scope, /Whitespace/);
  assert.match(source.text, /rename from notes.txt\nrename to new.txt/);
  assert.match(source.text, /\+Friday/);
  assert.equal(await source.verify!(ctl.signal), true);
  for (const change of [{ fingerprint: 'v2' }, { old_path: 'renamed.txt' }, { hunks: [{ header: '@@', lines: [] }] }]) {
    latest = { ...file, ...change };
    assert.equal(await source.verify!(ctl.signal), false);
  }
});
