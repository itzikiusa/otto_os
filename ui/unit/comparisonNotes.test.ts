import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  documented, exportNotes, fileIdentity, hasNote, importNotes, newNote, noteKey, type DifferenceNote,
} from '../src/modules/ide/security/comparisonNotes.ts';

const pair = { saved: 'a'.repeat(64), file: 'b'.repeat(64) };
const source = { file: 'labels.ts', rule: 'style', line: 2, column: 29, occurrences: 1,
  priorities: ['warning'], suppressions: [] };
const details = {
  leftOnly: [source, { ...source, column: 40 }], rightOnly: [{ ...source, line: 6 }], common: [], ambiguous: [],
};
const completed: DifferenceNote = { reason: 'version', evidence: 'record 4', explanation: 'Version changed', owner: '' };
const notes = new Map([[noteKey('leftOnly', 0), completed],
  [noteKey('rightOnly', 0), { ...newNote(), owner: 'A' }]]);
const fixture = () => structuredClone(exportNotes(pair, details, notes));

test('A draft, a blank note and a documented difference are distinct', () => {
  assert.equal(hasNote(newNote()), false);
  for (const change of [{ reason: 'unknown' as const }, { explanation: ' ' }, { evidence: '\n' }]) {
    assert.equal(documented({ ...completed, ...change }), false);
  }
  const value = fixture();
  assert.equal(value.unresolved, 2);
  assert.deepEqual(value.entries.map(e => e.status), ['documented', 'unresolved']);
  value.unresolved = 0;
  value.entries[1].status = 'documented';
  const restored = importNotes(pair, details, value);
  assert.deepEqual(restored, notes);
  assert.equal(exportNotes(pair, details, restored).unresolved, 2);
});

test('An altered or repeated position rejects the entire import', () => {
  const doc = fixture();
  const entry = doc.entries[1];
  for (const change of [{ source: { ...entry.source, line: 3 } }, { side: 'other' },
    { index: -1 }, { index: 1.4 }, { index: 3 }, doc.entries[0]]) {
    const entries = [doc.entries[0], { ...entry, ...change }];
    assert.throws(() => importNotes(pair, details, { ...doc, entries }));
  }
  assert.throws(() => importNotes(pair, details, { ...doc, entries: Array(4).fill(entry) }));
  assert.throws(() => importNotes(pair, details, { ...doc, pair: { saved: pair.file, file: pair.saved } }));
  assert.throws(() => importNotes(pair, details, { ...doc, version: 2 }));
});

test('Unknown, inherited, malformed and oversized fields cannot become reviewer evidence', () => {
  for (const change of [{ reason: 'toString' }, { reason: 'other' }, { explanation: 'x'.repeat(801) },
    { evidence: 'x'.repeat(401) }, { owner: 'x'.repeat(121) }, { explanation: null }]) {
    const doc = fixture();
    Object.assign(doc.entries[1].note, change);
    assert.throws(() => importNotes(pair, details, doc));
  }
  const doc = fixture();
  Object.assign(doc.entries[0].note, { unexpected: 'unused' });
  assert.deepEqual(importNotes(pair, details, doc), notes);
});

test('The identity includes the exact bytes on each side', async () => {
  const id = (s: string) => fileIdentity(new Blob([s]));
  assert.match(await id('abc'), /^[a-f0-9]{64}$/);
  assert.equal(await id('abc'), await id('abc'));
  assert.notEqual(await id('abc'), await id('abc\n'));
});
