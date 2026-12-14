import { test } from 'node:test';
import assert from 'node:assert/strict';
import { artifactQuery, editorArtifacts, linkedArtifact, preview, rankedArtifacts, threadQuery, uniqueHits, type Artifact } from '../src/lib/artifactSearch.ts';
import { rankCommands } from '../src/lib/commandSearch.ts';

const cmd = (id: string, title: string, artifact?: Artifact, keywords?: string) => ({
  id, title, artifact, keywords, run: () => assert.fail('Searching should never execute a command'),
});
const hit = (kind: string, id: string, title: string) => ({ kind, id, title, actions: ['open'] });

test('recognized filters strip syntax and keep local lookups off the network', () => {
  for (const name of ['conversation', 'file', 'symbol', 'pr', 'build', 'query', 'git']) {
    const q = artifactQuery('  IN:' + name + '   Catalog ENTRY    ');
    assert.equal(q.source, name);
    assert.equal(q.term, 'Catalog ENTRY');
    assert.equal(q.remote, '');
  }
  for (const name of ['issue', 'api', 'repo', 'workflow', 'broker', 'memory', 'vault', 'canvas']) {
    assert.equal(artifactQuery('in:' + name + '  HELLO').remote, 'HELLO');
  }
  assert.equal(threadQuery('in:conversation draft'), 'draft');
  assert.equal(threadQuery('in:file draft'), null);
  assert.equal(threadQuery('in:'), null);
  assert.equal(artifactQuery('in:constructor no').source, null);
  assert.equal(artifactQuery('in:unknown example').remote, 'in:unknown example');
  assert.equal(artifactQuery('plain in:api').term, 'plain in:api');
  assert.equal(artifactQuery('in:').help, true);
});

test('a shared key keeps one destination per source at the front, with exact bounds and continuation', () => {
  const files = Array.from({ length: 40 }, (_, i) => cmd('t' + i, 'File ' + i, { source: 'file', key: 'file' + i }, 'ONE-42'));
  const build = cmd('ci', 'Project build #42', { source: 'build', key: 'ci:42' }, 'one-42');
  const pr = cmd('pr', 'Pull request #420', { source: 'pr', key: 'pr:420' }, 'ONE-42');
  const pool = [...files, ...files, build, pr, cmd('other', 'ONE-420', { source: 'issue', key: 'story:0' }),
    cmd('suffix', 'ANYONE-42', { source: 'issue', key: 'story:1' })];
  const rank = (input: string, n: number) => rankedArtifacts(pool, [], artifactQuery(input), {}, 0, n);
  const page = rank('ONE-42', 3);
  assert.deepEqual(new Set(page.visible.map(r => r.cmd.artifact?.source)), new Set(['file', 'pr', 'build']));
  assert.equal(page.more, 39);
  assert.equal(page.keys.size, 42);
  assert.deepEqual(rank('ONE-42', 12).visible.slice(0, 3), page.visible);
  assert.deepEqual(rank('in:build #42', 10).visible.map(r => r.cmd.id), ['ci']);
  assert.deepEqual(rank('in:pr #42', 10).visible, []);
  assert.equal(rank('in:file', 10).more, 30);
  assert.deepEqual(rank('in:', 10).visible, []);
});

test('aliases for a session resolve once while different workspace object kinds remain distinct', () => {
  const link = linkedArtifact({ kind: 'agents', id: '7', label: 'Draft' }, 'task7');
  const linked = cmd('linked', 'Draft', link);
  const thread = cmd('thread:7', 'Draft');
  const result = rankedArtifacts([cmd('session.7', 'Draft'), linked, cmd('repo.7', 'Draft')], [thread], artifactQuery('Draft'), {}, 1, 5);
  assert.deepEqual(result.visible.map(row => row.cmd.id), ['thread:7', 'repo.7']);
  assert.deepEqual([...result.keys], ['session:7', 'repo:7']);
  const vault = hit('vault_note', '7', 'Notes');
  const memory = hit('memory', '7', 'ONE-42');
  const hits = [vault, vault, memory, hit('story', '8', 'ONE-420 · other')];
  assert.deepEqual(uniqueHits(hits, artifactQuery('one-42')), [vault, memory]);
  assert.deepEqual(uniqueHits(hits, artifactQuery('in:vault one-42')), [vault]);
  assert.deepEqual(uniqueHits([hit('story', 'a', 'Draft #420')], artifactQuery('#42')), []);
  link.available = () => false;
  assert.deepEqual(rankedArtifacts([linked], [], artifactQuery('Draft'), {}, 1, 5).visible, []);
});

test('ordinary commands keep their previous ranking and API previews omit saved URLs', () => {
  const commands = [cmd('a', 'Preview'), cmd('b', 'Choose Preview'), cmd('c', 'Other')];
  const usage = { b: { count: 7, lastUsed: 10 } };
  assert.deepEqual(rankedArtifacts(commands, [], artifactQuery('preview'), usage, 15, 2).visible,
    rankCommands(commands, 'preview', usage, 15, 2));
  const req = { ...hit('api_request', 'x', 'Example'), subtitle: 'POST https://example.invalid/?detail=sample' };
  assert.equal(preview(req), 'POST');
  assert.equal(preview({ ...req, subtitle: 'https://example.invalid/' }), undefined);
  assert.equal(preview({ ...req, kind: 'story', subtitle: 'In progress' }), 'In progress');
  assert.ok(req.subtitle.endsWith('sample'));
});

test('the editor contributes open files and nested outline names, never signatures, and jumps on selection only', () => {
  const file = { kind: 'ide' as const, file: '/Sample/Main.txt', root: '/Sample', project: null, label: 'Main.txt', line: 1, col: 1 };
  const calls: unknown[] = [];
  const snapshot = {
    files: [file], open: (...args: unknown[]) => { calls.push(args); },
    symbols: { [file.file]: [{ name: 'Parent', kind: 'class', line: 1, end_line: 4, children: [
      { name: 'Child', kind: 'method', detail: 'Private signature', line: 3, end_line: 3 },
      { name: 'Bad', kind: 'fn', line: 0, end_line: 0 },
    ] }] },
  };
  assert.equal(editorArtifacts(undefined, 'file').length, 0);
  assert.equal(editorArtifacts(snapshot, 'file').length, 1);
  const symbols = editorArtifacts(snapshot, 'symbol');
  assert.deepEqual(symbols.map(row => row.title), ['Parent', 'Child']);
  assert.ok(symbols.every(row => row.artifact?.temporary && !/Main|Child|Sample/.test(row.id)));
  assert.ok(!JSON.stringify(symbols).includes('Private signature'));
  assert.deepEqual(calls, []);
  symbols[1].run();
  assert.deepEqual(calls, [[file, 3]]);
});

test('every scoped page matches exhaustive ranking with tied scores, late aliases and unavailable entries', () => {
  const entries = Array.from({ length: 1200 }, (_, i) => {
    const key = 'file:' + ((i * 137) % 331);
    return cmd('row' + i, i % 7 ? 'Open Catalog' : 'Catalog', { source: 'file', key, available: () => i % 11 !== 0 }, 'ONE-42');
  });
  const other = cmd('other', 'Catalog', { source: 'build', key: 'file:7' });
  const usage = { row1198: { count: 100, lastUsed: 15 }, row800: { count: 1, lastUsed: 14 } };
  for (const term of ['', 'cat', 'Catalog', 'ONE-42', 'no-match']) {
    const keys = new Set<string>();
    const expected = rankCommands(entries, term, usage, 15, Infinity).filter(({ cmd }) => {
      const item = cmd.artifact!;
      if (keys.has(item.key) || !item.available?.()) return false;
      keys.add(item.key);
      return true;
    });
    for (const count of [1, 2, 8, 16, 70, 234, 400]) {
      const result = rankedArtifacts([other, ...entries], [], artifactQuery('in:file ' + term), usage, 15, count);
      assert.deepEqual(result.visible, expected.slice(0, count));
      assert.deepEqual(result.keys, keys);
      assert.equal(result.more, Math.max(0, expected.length - count));
    }
  }
});

test('scoped conversation continuation reserves pinned rows and suppresses duplicate aliases', () => {
  const pinned = cmd('thread:1', 'Recent match');
  const entries = [cmd('session.1', 'Match'), cmd('session.2', 'Match'), cmd('session.3', 'Match')];
  const query = artifactQuery('in:conversation match');
  const page = (n: number) => rankedArtifacts(entries, [pinned], query, {}, 0, n);
  assert.equal(page(1).more, 2);
  assert.equal(page(2).more, 1);
  assert.deepEqual(page(3).visible.map(r => r.cmd.id), ['thread:1', 'session.2', 'session.3']);
});
