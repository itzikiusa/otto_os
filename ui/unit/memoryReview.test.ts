// Reviewable engineering memory (settings/memoryReview): categories and who
// reads them, a suggestion that becomes exactly one scoped request, and the
// inspector's provenance / use / conflict / reference wording.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import {
  CATEGORIES, STORABLE, appliedOf, categoryOfMemory, conflictOf, expiryOf, newMemoryOf, previewOf, provenanceOf,
  stillPresent, suggestionProblems, unavailableRefs,
} from '../src/modules/settings/memoryReview/memoryReviewModel.ts';
import { explainRecallSearchTerms, tokenizeSearchTerms } from '../src/lib/contextMemoryRecall.ts';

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

test('OT-07.19: MemoryReview rehearsal uses scoped rehearse endpoint independently of Remembered-list search', async () => {
  const alphaNote = {
    id: 'mem-alpha', workspace_id: 'ws-1', title: 'Alpha note', body: 'Only about alpha.',
    kind: 'decision', tags: [], entities: [], source_kind: 'manual', visibility: 'shared',
    state: 'accepted', active: true, version: 1, confidence: 0.9, salience: 0.8,
    created_by: 'alice', created_at: '2026-01-01T00:00:00Z', updated_at: '2026-01-01T00:00:00Z',
    access_count: 0, refs: [],
  };
  const betaHit = {
    memory_id: 'mem-beta',
    workspace_id: 'ws-1',
    title: 'Beta retry policy',
    kind: 'decision',
    score: 4.5,
    estimated_tokens: 24,
    included_in_budget: true,
    stale: false,
    canonical: false,
    explanation: {
      query_terms: ['beta'],
      matched_terms: [{ term: 'beta', matched_in: ['title', 'body'], weight: 4.0 }],
      unmatched_terms: [],
      coverage_ratio: 1,
      boost_factors: [],
      summary: "Matched 1/1 terms: 'beta' (title+body)",
    },
  };
  const rehearseCalls: Array<{ ws: string; prompt: string }> = [];

  const mr = componentFunctions(
    new URL('../src/modules/settings/memoryReview/MemoryReview.svelte', import.meta.url),
    ['load', 'runRehearsal'],
    {
      workspaceId: 'ws-1',
      q: '',
      searched: '',
      rows: null,
      searchHitsById: {},
      loadErr: '',
      loadReqId: 0,
      rehearsalPrompt: 'beta',
      rehearsalBudget: 1500,
      rehearsalResult: null,
      rehearsalLoading: false,
      rehearsalErr: '',
      rehearsalReqId: 0,
      loadErrorText: String,
      mapi: {
        list: async () => [alphaNote],
        search: async (_ws: string, text: string) =>
          text === 'alpha'
            ? [{ memory: alphaNote, score: 3.0, why: ["term 'alpha' matched in title+body"], reasons: [{ kind: 'term_match', detail: "term 'alpha' matched in title+body", weight: 4.0 }] }]
            : [],
        rehearse: async (ws: string, body: { prompt: string }) => {
          rehearseCalls.push({ ws, prompt: body.prompt });
          return {
            workspace_id: ws,
            prompt: body.prompt,
            extracted_terms: ['beta'],
            selected: [betaHit],
            skipped: [],
            total_tokens_used: 24,
            token_budget: 1500,
            rendered_preview_md: '## Rehearsed Workspace Memory\n\n- **Beta retry policy**',
          };
        },
      },
    },
  );

  // Rehearse BEFORE filtering Remembered list.
  await mr.runRehearsal();
  const beforeIds = mr.rehearsalResult.selected.map((h: { memory_id: string }) => h.memory_id);
  assert.deepEqual(beforeIds, ['mem-beta']);

  // Now search Remembered list for 'alpha' (restricting `rows` to alphaNote ONLY).
  mr.q = 'alpha';
  await mr.load();
  assert.deepEqual(mr.rows.map((r: { id: string }) => r.id), ['mem-alpha']);

  // Rehearse 'beta' AFTER filtering Remembered list: MUST still return mem-beta!
  await mr.runRehearsal();
  const afterIds = mr.rehearsalResult.selected.map((h: { memory_id: string }) => h.memory_id);
  assert.deepEqual(afterIds, ['mem-beta']);
  assert.equal(rehearseCalls.length, 2);
});

test('OT-07.20: tokenizer keeps indexed words like use and MemoryReview displays server-returned matched terms', async () => {
  assert.deepEqual(tokenizeSearchTerms('use-timeout'), ['use', 'timeout']);
  const note = {
    id: 'm-use', workspaceId: 'ws-1', recordType: 'item' as const, kind: 'decision',
    title: 'Pool note', body: 'Always use connection pooling.', tags: [], entities: [],
    sourceKind: 'manual', visibility: 'shared' as const, state: 'accepted' as const, active: true,
    version: 1, confidence: 0.8, salience: 0.7, createdBy: 'alice',
    createdAt: '2026-01-01T00:00:00Z', updatedAt: '2026-01-01T00:00:00Z', accessCount: 0,
  };
  const localExpl = explainRecallSearchTerms('use-timeout', note);
  assert.deepEqual(localExpl.matchedTerms.map((t) => t.term), ['use']);
  assert.deepEqual(localExpl.unmatchedTerms, ['timeout']);

  const apiMem = {
    id: 'm-use', workspace_id: 'ws-1', title: 'Pool note', body: 'Always use connection pooling.',
    kind: 'decision', tags: [], entities: [], source_kind: 'manual', visibility: 'shared',
    state: 'accepted', active: true, version: 1, confidence: 0.8, salience: 0.7,
    created_by: 'alice', created_at: '2026-01-01T00:00:00Z', updated_at: '2026-01-01T00:00:00Z',
    access_count: 0, refs: [],
  };
  const mr = componentFunctions(
    new URL('../src/modules/settings/memoryReview/MemoryReview.svelte', import.meta.url),
    ['load', 'formatMatchExplanation'],
    {
      workspaceId: 'ws-1',
      q: 'use-timeout',
      searched: '',
      rows: null,
      searchHitsById: {},
      loadErr: '',
      loadReqId: 0,
      loadErrorText: String,
      explainRecallSearchTerms,
      toMemoryRecord: () => note,
      mapi: {
        search: async () => [{
          memory: apiMem,
          score: 2.1,
          why: ["Matched 1/2 terms: 'use' (body)", "term 'use' matched in body"],
          reasons: [
            { kind: 'keyword', detail: "Matched 1/2 terms: 'use' (body)", weight: 1.0 },
            { kind: 'term_match', detail: "term 'use' matched in body", weight: 1.0 },
          ],
        }],
      },
    },
  );
  await mr.load();
  const shown = mr.formatMatchExplanation(apiMem);
  assert.match(shown, /'use'/);
  assert.doesNotMatch(shown, /No retrieval term hits/i);
});
