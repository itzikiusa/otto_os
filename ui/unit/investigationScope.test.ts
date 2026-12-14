// Scoped runtime evidence (E4): cues are kept, another connection or
// environment is refused (never silently switched), changing the pinned
// connection marks earlier evidence stale, and joins are explained.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { addEvidence, handoffText, investigationOf, newInvestigation, outsideRange, type Evidence, type Investigation } from '../src/modules/workflows/investigations/investigationModel.ts';
import { checkScope, defaultsFrom, joinReport, pinConnection, scopeLine, scopeOf } from '../src/modules/workflows/investigations/scope.ts';

const now = 1_765_700_000_000;
const base = () => newInvestigation('inv1', 'Why are payments 500ing?', 'staging', '2026-12-13T08:00', '2026-12-14T08:00', now);
const pinned = (): Investigation => {
  const r = pinConnection(base(), { name: 'staging-eks', environment: 'staging', account: '1111', region: 'eu-west-1', cluster: 'staging-eks', namespace: 'payments' }, now);
  assert.ok(r.ok);
  return r.ok ? r.inv : base();
};
const add = (inv: Investigation, id: string, scope: Record<string, string>, mode: 'observation' | 'live' = 'observation') => {
  const s = scopeOf(scope);
  const c = checkScope(inv, s);
  if (!c.ok) return { inv, error: c.error, notes: [] as string[] };
  const r = addEvidence(inv, { kind: 'k8s', mode, source: 'pod logs ' + id, environment: 'staging', observedAt: '2026-12-14T07:00', ...(mode === 'observation' ? { excerpt: '500 ' + id } : { route: 'kubernetes' }), restricted: false, ...(s ? { scope: s } : {}) }, id, now + 1);
  assert.ok(r.ok);
  return { inv: r.ok ? r.inv : inv, error: '', notes: c.notes };
};

test('a staging investigation cannot switch to a production connection', () => {
  const inv = pinned();
  const r = pinConnection(inv, { name: 'prod-eks', environment: 'prod', cluster: 'prod-eks' }, now + 5);
  assert.equal(r.ok, false);
  if (!r.ok) assert.match(r.error, /prod-eks is prod; this investigation is staging. It was not switched/);
  assert.equal(inv.connection?.name, 'staging-eks');
});

test('cues are kept, another connection is refused, a different cluster is explained', () => {
  let inv = pinned();
  assert.deepEqual(defaultsFrom(inv.connection), { connection: 'staging-eks', account: '1111', region: 'eu-west-1', cluster: 'staging-eks', namespace: 'payments' });
  let r = add(inv, 'e1', { ...defaultsFrom(inv.connection), deployment: 'payments-api', revision: 'r42' });
  inv = r.inv;
  assert.equal(scopeLine(inv.evidence[0].scope), 'via staging-eks · account 1111 · region eu-west-1 · cluster staging-eks · namespace payments · deployment payments-api · revision r42');
  r = add(inv, 'e2', { connection: 'prod-eks', cluster: 'prod-eks' });
  assert.match(r.error, /came from connection prod-eks; the investigation is pinned to staging-eks/);
  assert.equal(r.inv.evidence.length, 1);
  r = add(inv, 'e3', { connection: 'staging-eks', cluster: 'staging-eks-b', deployment: 'payments-api' });
  assert.deepEqual(r.notes, ['Its cluster is staging-eks-b, not staging-eks — it is kept apart, not joined.']);
  inv = r.inv;
  const joins = joinReport({ ...inv, related: [{ id: 'd1', kind: 'deployment', ref: 'r41', sourceAt: '2026-12-14T06:00', note: '' }] });
  assert.ok(joins.some((j) => /spans 2 clusters \(staging-eks: 1, staging-eks-b: 1\)/.test(j)));
  assert.ok(joins.some((j) => /1 item names a deployment without a revision/.test(j)));
  assert.ok(joins.some((j) => /deployment r41 has no evidence from that revision/.test(j)));
});

test('changing the pinned connection makes earlier evidence stale; switching back clears it', () => {
  let inv = add(pinned(), 'e1', { connection: 'staging-eks' }, 'live').inv;
  inv = add(inv, 'e2', {}).inv;
  const r = pinConnection(inv, { name: 'staging-eks-2', environment: 'staging', cluster: 'staging-eks-2' }, now + 9);
  assert.ok(r.ok);
  if (!r.ok) return;
  assert.deepEqual(r.invalidated, ['e1']);
  assert.equal(r.inv.evidence[0].staleFrom, 'staging-eks');
  assert.equal(r.inv.evidence[1].staleFrom, undefined, 'evidence without a connection cue is not guessed stale');
  assert.ok(joinReport(r.inv).some((j) => /gathered under a previous connection \(staging-eks\)/.test(j)));
  assert.ok(joinReport(r.inv).some((j) => /1 item has no scope cues/.test(j)));
  assert.match(handoffText(r.inv, 's', new Set(), 'workspace'), /stale: from previous connection staging-eks[\s\S]*Pinned to staging-eks-2 \(staging\)/);
  const back = pinConnection(r.inv, { name: 'staging-eks', environment: 'staging' }, now + 10);
  assert.ok(back.ok && back.inv.evidence[0].staleFrom === undefined);
  // round-trip through storage keeps cues, staleness and the pin
  const again = investigationOf(JSON.parse(JSON.stringify(r.inv)));
  assert.equal(again?.connection?.name, 'staging-eks-2');
  assert.equal(again?.evidence[0].staleFrom, 'staging-eks');
  assert.equal(investigationOf({ ...JSON.parse(JSON.stringify(r.inv)), connection: { name: 'p', environment: 'prod', since: 1 } })?.connection, undefined, 'a stored pin from another environment is dropped');
});

test('the time range is inclusive through the minute shown in its "To" field', () => {
  const inv = newInvestigation('i', 'Why?', 'staging', '2026-03-10T00:00', '2026-03-10T18:00', 0);
  const at = (observedAt: string) => outsideRange(inv, { observedAt } as Evidence);
  assert.equal(at('2026-03-10T18:00'), false, 'same minute as To');
  assert.equal(at('2026-03-10T18:00:59'), false, 'seconds inside the To minute');
  assert.equal(at('2026-03-10T18:01'), true, 'next minute');
  assert.equal(at('2026-03-10T00:00'), false, 'From is inclusive');
  assert.equal(at('2026-03-09T23:59'), true, 'before From');
  // A "To" with seconds keeps its exact instant.
  const exact = newInvestigation('j', 'Why?', 'staging', '2026-03-10T00:00', '2026-03-10T18:00:30', 0);
  assert.equal(outsideRange(exact, { observedAt: '2026-03-10T18:00:31' } as Evidence), true);
});
