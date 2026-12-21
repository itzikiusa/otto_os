// Reviewable engineering memory (settings/memoryReview): categories and who
// reads them, a suggestion that becomes exactly one scoped request, and the
// inspector's provenance / use / conflict / reference wording.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  CATEGORIES, STORABLE, appliedOf, categoryOfMemory, conflictOf, expiryOf, newMemoryOf, previewOf, provenanceOf,
  stillPresent, suggestionProblems, unavailableRefs,
} from '../src/modules/settings/memoryReview/memoryReviewModel.ts';

test('five kinds, three stored here, each with readers', () => {
  assert.deepEqual(CATEGORIES.map((c) => c.id), ['preference', 'decision', 'convention', 'persona', 'vault']);
  assert.deepEqual(STORABLE.map((c) => c.id), ['preference', 'decision', 'convention']);
  for (const c of CATEGORIES) assert.ok(c.readers.length > 5);
  assert.equal(categoryOfMemory({ kind: 'decision', visibility: 'private' }).id, 'preference');
  assert.equal(categoryOfMemory({ kind: 'convention', visibility: 'shared' }).id, 'convention');
  assert.equal(categoryOfMemory({ kind: 'fact', visibility: 'shared' }).id, 'decision');
});

test('a suggestion previews its exact scope and approves into one request', () => {
  const s = { title: 'Prefer squash merges', body: 'Squash on merge.', why: 'Keeps main linear', source: 'Review of PR 42', category: 'preference' as const };
  assert.deepEqual(suggestionProblems(s), []);
  const body = newMemoryOf(s);
  assert.equal(body.scope, 'workspace');
  assert.equal(body.visibility, 'private');
  assert.equal(body.kind, 'preference');
  assert.equal(body.source_ref, 'Review of PR 42');
  assert.match(body.body, /Why it matters: Keeps main linear/);
  assert.equal(newMemoryOf({ ...s, category: 'decision' }).visibility, 'shared');
  const pv = previewOf(s, 'Kitchen');
  assert.ok(pv.some((l) => /“Kitchen” only — other workspaces never see it/.test(l)));
  assert.ok(pv.some((l) => /Readable by: Only you/.test(l)));
  assert.deepEqual(suggestionProblems({ ...s, source: ' ', category: 'vault' }), ['Say where this came from', 'This kind is not stored in workspace memory']);
});

test('inspector wording: provenance, use, conflicts, references, expiry', () => {
  assert.equal(provenanceOf({ provenance_json: '{"op":"merge","sources":["a","b"]}', source_kind: 'manual', source_ref: 'PR 42', created_at: '' }), 'merge of 2 memories · manual · PR 42');
  assert.equal(provenanceOf({ provenance_json: '{bad', source_kind: 'import', source_ref: null, created_at: '' }), 'import');
  assert.equal(appliedOf({ access_count: 0, last_accessed_at: null }), 'Not used by any session yet');
  assert.match(appliedOf({ access_count: 3, last_accessed_at: '2026-12-13T10:00:00Z' }), /^Used 3 times, last /);
  assert.match(conflictOf({ state: 'accepted', superseded_by: 'm2', active: false })!, /Replaced by a newer memory/);
  assert.match(conflictOf({ state: 'contradicted', superseded_by: null, active: true })!, /contradicted/);
  assert.equal(conflictOf({ state: 'accepted', superseded_by: null, active: true }), null);
  const refs = [{ kind: 'file', ref: '', url: null, label: 'old design doc' }, { kind: 'pr', ref: '42', url: null, label: null }];
  assert.deepEqual(unavailableRefs({ refs }).map((r) => r.label), ['old design doc']);
  assert.equal(expiryOf({ expires_at: null }), 'No expiry');
  assert.match(expiryOf({ expires_at: '2026-01-01T00:00:00Z' }, Date.parse('2026-12-14')), /^Expired /);
  assert.deepEqual(stillPresent(['a', 'b'], new Set(['b'])), ['b']);
});
