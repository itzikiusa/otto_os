// Saved investigations (modules/workflows/investigations): stored data is
// re-validated, evidence from another environment is refused (never silently
// re-scoped), observations / live links / hypotheses stay distinct, missing
// links are marked, and a handoff shows each audience only what it may see.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  addEvidence, defaultSummary, handoffText, investigationOf, isOutward, missingLink, newInvestigation, outsideRange, parseStore,
  permitted, storeKey, withheld, type Investigation,
} from '../src/modules/workflows/investigations/investigationModel.ts';

const now = 1_765_700_000_000;
const base = () => newInvestigation('inv1', 'Why did Menu fail?', 'staging', '2026-12-13T08:00', '2026-12-14T08:00', now);

function seeded(): Investigation {
  let inv = base();
  const add = (input: Parameters<typeof addEvidence>[1], id: string) => {
    const r = addEvidence(inv, input, id, now + 1);
    assert.ok(r.ok, JSON.stringify(r));
    if (r.ok) inv = r.inv;
  };
  add({ kind: 'ci', mode: 'observation', source: 'Kitchen CI · Menu #5', environment: 'staging', observedAt: '2026-12-14T07:00', excerpt: 'ERROR: exit 2', restricted: false }, 'e1');
  add({ kind: 'terminal', mode: 'observation', source: 'deploy shell', environment: 'staging', observedAt: '2026-12-14T07:10', excerpt: 'token=…redacted', restricted: true }, 'e2');
  add({ kind: 'ci', mode: 'live', source: 'Kitchen CI · Menu', environment: 'staging', observedAt: '2026-12-14T07:20', route: 'ci', restricted: false }, 'e3');
  return {
    ...inv,
    related: [{ id: 'r1', kind: 'commit', ref: 'abc123', sourceAt: '2026-12-14T06:00', note: '' }, { id: 'r2', kind: 'deployment', ref: '', sourceAt: null, note: '' }],
    hypotheses: [{ id: 'h1', text: 'The edition bump broke Compile', author: { kind: 'agent', name: 'Claude' }, status: 'supported' },
      { id: 'h2', text: 'Flaky agent', author: { kind: 'person' }, status: 'rejected' }],
    questions: ['Did #4 fail the same way?'],
  };
}

test('environment mismatch is refused, never re-scoped; time range is reported', () => {
  const inv = base();
  const prod = addEvidence(inv, { kind: 'log', mode: 'observation', source: 'prod log', environment: 'prod', observedAt: '2026-12-14T07:00', excerpt: 'x', restricted: true }, 'p1', now);
  assert.equal(prod.ok, false);
  if (!prod.ok) assert.match(prod.error, /from prod; the investigation is staging/);
  const late = addEvidence(inv, { kind: 'log', mode: 'observation', source: 's', environment: 'staging', observedAt: '2026-12-15T07:00', excerpt: 'x', restricted: false }, 'l1', now);
  assert.ok(late.ok && late.outside);
  if (late.ok) assert.equal(outsideRange(late.inv, late.inv.evidence[0]), true);
  const empty = addEvidence(inv, { kind: 'log', mode: 'observation', source: 's', environment: 'staging', observedAt: '2026-12-14T07:00', excerpt: '  ', restricted: false }, 'x1', now);
  assert.equal(empty.ok, false);
  const badRoute = addEvidence(inv, { kind: 'ci', mode: 'live', source: 's', environment: 'staging', observedAt: '2026-12-14T07:00', route: 'https://evil.example', restricted: false }, 'x2', now);
  assert.equal(badRoute.ok, false, 'a live link is an Otto route, never a URL');
});

test('observation, live link and hypothesis stay distinct after a reload', () => {
  const inv = seeded();
  const back = parseStore(JSON.stringify([inv, { v: 1, id: 'bad id!' }, 'junk']));
  assert.equal(back.length, 1);
  const r = back[0];
  assert.deepEqual(r.evidence.map((e) => e.mode), ['observation', 'observation', 'live']);
  assert.equal(r.evidence[0].excerpt, 'ERROR: exit 2');
  assert.equal(r.evidence[2].route, 'ci');
  assert.equal(r.evidence[2].excerpt, undefined);
  assert.deepEqual(r.hypotheses[0].author, { kind: 'agent', name: 'Claude' });
  assert.equal(investigationOf({ ...inv, environment: 'qa' }), null);
  assert.notEqual(storeKey('u', 'w1'), storeKey('u', 'w2'));
});

test('missing links are marked', () => {
  const inv = seeded();
  assert.deepEqual(inv.related.map(missingLink), [false, true]);
  assert.match(handoffText(inv, 's', new Set(), 'me'), /deployment \(missing\) — missing link/);
});

test('a restricted observer and an outside audience see only permitted evidence', () => {
  const inv = seeded();
  const none = new Set<string>();
  assert.deepEqual(permitted(inv, none, 'workspace').map((e) => e.id), ['e1', 'e2', 'e3']);
  assert.deepEqual(permitted(inv, none, 'restricted').map((e) => e.id), ['e1', 'e3']);
  assert.deepEqual(permitted(inv, new Set(['e1']), 'external').map((e) => e.id), ['e3']);
  assert.deepEqual(withheld(inv, new Set(['e1']), 'external').map((e) => e.id), ['e1', 'e2']);
  const text = handoffText(inv, 'Summary here', none, 'restricted');
  assert.equal(text.includes('token=…redacted'), false);
  assert.equal(text.includes('deploy shell'), false, 'withheld material is counted, never named');
  assert.match(text, /1 item withheld from this audience/);
  assert.match(text, /Agent suggestion · Claude \(unverified\)/);
  assert.match(text, /Did #4 fail the same way\?/);
  assert.match(text, /Live link · Kitchen CI · Menu .*may have changed/);
  assert.match(text, /Observation · Kitchen CI · Menu #5 .*frozen/);
  assert.equal(isOutward('external'), true);
  assert.equal(isOutward('workspace'), false);
  assert.match(defaultSummary(inv), /Most likely: The edition bump broke Compile/);
});
