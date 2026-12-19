import assert from 'node:assert/strict';
import { test } from 'node:test';
import { deferred, loadSource } from './sourceHarness.ts';
import { textFile, mergeTextFiles, readTextFiles } from '../src/modules/threads/runtime/textFiles.ts';
import { assembleComposerMessage } from '../src/modules/threads/runtime/composerContext.ts';

const file = (name: string, body = 'one', type = '') => new File([body], name, { type });

test('media stays native, UTF-8 source is labeled, same name in another folder may have different contents', async () => {
  const notices: string[] = [];
  const refuse = (s: string) => notices.push(s);
  const list = [
    file('first\nheader.md', 'line one\nבדיקה'),
    file('a.pdf', '', 'application/pdf'),
    file('a.svg', '', 'image/svg+xml'),
    file('a.jpg', '', 'image/jpeg'),
    file('Dockerfile'), file('Dockerfile', 'two'),
    file('a.TS'), file('a.TS'), file('read.foo', 'line', 'text/plain'),
    file('module.bin'),
  ];
  const read = await readTextFiles(list.filter(textFile), refuse);
  const docs = mergeTextFiles([], read, refuse);
  assert.deepEqual(docs.map(c => c.label), ['first header.md', 'Dockerfile', 'Dockerfile', 'a.TS', 'read.foo']);
  assert.equal(new Set(docs.map(c => c.id)).size, docs.length);
  assert.equal(assembleComposerMessage('review', [docs[0]]), 'review\n\n--- Attached text file: first header.md ---\nline one\nבדיקה');
  assert.deepEqual(notices, []);
});

test('obvious credential files, empty text, invalid UTF-8, binary and oversize files report refusal with no silent truncation', async () => {
  const notices: string[] = [];
  const list = [
    file('.env.local'), file('credentials.json'), file('auth.json'), file('id_rsa'), file('key.pem'),
    file('huge.toml', 'x'.repeat(128 * 1024 + 1)), file('empty.md', '\n '), file('binary.txt', 'binary\0one'),
    new File([new Uint8Array([0xff, 0xa0])], 'encoding.log'), file('valid.log'),
  ];
  const read = await readTextFiles(list.filter(textFile), s => notices.push(s));
  assert.deepEqual(read.map(c => c.label), ['valid.log']);
  assert.equal(notices.length, list.length - 1);
  assert.ok(notices.slice(0, 5).every(s => /credentials/.test(s)));
});

test('the byte and chip limits also apply when independent file picks finish together', async () => {
  const notices: string[] = [];
  const refuse = (s: string) => notices.push(s);
  const first = Array.from({ length: 4 }, (_, i) => file('part' + i + '.log', 'פ'.repeat(64 * 1024)));
  const [a, b] = await Promise.all([readTextFiles(first, refuse), readTextFiles([file('more.md')], refuse)]);
  assert.equal(a.length, 4);
  assert.equal(mergeTextFiles(a, b, refuse).length, 4);
  const full = Array.from({ length: 32 }, (_, i) => ({ ...a[0], id: 'dir:folder' + i, text: 'directory' }));
  assert.deepEqual(mergeTextFiles(full, b, refuse), full);
  assert.equal(notices.length, 2);
});

test('a deleted draft never accepts a slow read and its replacement stays untouched', async () => {
  let owns = true;
  let saved = 0;
  const { addFiles } = loadSource(new URL('../src/modules/threads/runtime/composerDrop.ts', import.meta.url), {
    '../../../lib/stores/runtimeDrafts.svelte': { runtimeDrafts: { owns: () => owns } },
    './attachmentSupport': {},
    './runtimeComposer': {},
    './textFiles': { textFile, mergeTextFiles, readTextFiles },
  });
  const gate = deferred<ArrayBuffer>();
  const draft = { context: [], pendingAttachments: 0, flushSave: () => saved++ };
  const opening = addFiles('a', draft, [{ name: 'slow.log', type: 'text/plain', size: 1, arrayBuffer: () => gate.promise }], {}, 'Agent');
  assert.equal(draft.pendingAttachments, 1);
  owns = false;
  gate.resolve(new Uint8Array([65]).buffer);
  await opening;
  assert.equal(draft.pendingAttachments, 0);
  assert.deepEqual(draft.context, []);
  assert.equal(saved, 0);
});
