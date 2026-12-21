import test from 'node:test';
import assert from 'node:assert/strict';
import { groupTotals, detailPath, accountScope, coverageAccounts, importCoverage, inspectCoverage, scanState, type Observation } from '../src/modules/usage/reconciliation.ts';

test('assigned + unassigned reconciles and traces preserve an empty key, days and scope', () => {
  const query = { by: 'pr', days: 7, otto_only: true } as const;
  assert.deepEqual(groupTotals([
    { key: '47', cost_usd: 0.7, tokens: 70, sessions: 2 },
    { key: '', cost_usd: 0.3, tokens: 30, sessions: 1 },
  ]), { cost: 1, tokens: 100, assigned: 70, unassigned: 30 });
  assert.equal(detailPath(query, ''), '/usage/attribution?by=pr&days=7&otto_only=true&detail=events&key=&offset=0');
  assert.match(detailPath(query, 'a & b', 100), /key=a\+%26\+b&offset=100$/);
  assert.match(detailPath({ ...query, otto_only: false }, null), /otto_only=false&detail=coverage$/);
});

test('two accounts preserve a confirmed zero and one final gap despite prior measurements', () => {
  const base: Observation = { session_id: 's1', provider: 'pi', account_id: 'one', surface: 'thread', state: 'zero', ended: '', turn_id: '1', known_tokens: 0 };
  const gap: Observation = { ...base, account_id: 'two', session_id: 's2', state: 'missing_final', started: '2026-12-20T12:00:00Z', ended: '2026-12-20T12:00:30Z', known_tokens: 30 };
  const result = { observations: [base, gap], truncated: false };
  assert.deepEqual(inspectCoverage(result, ''), { checked: 2, zero: 1, gaps: [gap], known: 30 });
  assert.deepEqual(inspectCoverage(result, accountScope(gap)), { checked: 1, zero: 0, gaps: [gap], known: 30 });
  assert.deepEqual(inspectCoverage(result, accountScope(base)), { checked: 1, zero: 1, gaps: [], known: 0 });
  const pending: Observation = { ...gap, provider: 'other', state: 'no_counts', known_tokens: null };
  const mixed = { ...result, observations: [base, gap, pending] };
  assert.equal(inspectCoverage(mixed, accountScope(pending)).known, null);
  assert.equal(inspectCoverage(mixed, accountScope(gap)).gaps.length, 1);
  const previous = { ...base, known_tokens: 70 };
  assert.equal(inspectCoverage({ ...result, observations: [previous, gap] }, '').known, 100);
});

test('a recent partial check does not hide an overdue full scan or a journal delay', () => {
  const scan = { last_pass: 1000, last_full: 900, failed: false, held: 0, awaiting_owner: 0, pending_seconds: null };
  assert.equal(scanState(scan, 1000), 'Transcripts checked');
  assert.equal(scanState({ ...scan, last_full: 100 }, 1000), 'Full scan overdue');
  assert.equal(scanState({ ...scan, pending_seconds: 0 }, 1000), 'Delivery pending');
  assert.equal(scanState({ ...scan, failed: true }, 1000), 'Scan failed');
  assert.equal(scanState({ ...scan, last_full: null }, 1000), 'Waiting for the first full scan');
});

test('a missing imported interval explains recorded tokens once and shrinks on backfill', () => {
  const gap = { session_id: 's', provider: 'codex', account_id: 'B', start: 50, end: 70, observed: '2026-12-20T12:00:30Z' };
  const selected = accountScope(gap);
  const result = { observations: [], truncated: false, imports: { ranges: [gap], truncated: false } };
  assert.deepEqual(importCoverage(result, selected), { ranges: [gap], tokens: 20 });
  assert.equal(importCoverage(result, accountScope({ ...gap, account_id: 'A' })).tokens, 0);
  assert.equal(importCoverage(result, accountScope({ ...gap, provider: 'other' })).tokens, 0);
  assert.equal(inspectCoverage(result, selected).known, null, 'imports are never added to closed sessions');
  result.imports.ranges = [{ ...gap, start: 60 }];
  assert.equal(importCoverage(result, '').tokens, 10);
  result.imports.ranges = [];
  assert.equal(importCoverage(result, selected).tokens, 0);
});

test('one closed session with two path logins counts once and scopes its measured tokens', () => {
  const mixed: Observation = { provider: 'codex', account_id: null, session_id: 's',
    state: 'measured', known_tokens: 75, account_totals: { B: 70, C: 5 },
    ended: '2026-12-20T12:00:00Z', turn_id: null, surface: 'terminal' };
  const data = { observations: [mixed], truncated: false };
  const scope = (account_id: string) => accountScope({ provider: mixed.provider, account_id });
  assert.deepEqual([...coverageAccounts(data).values()], ['codex · B', 'codex · C']);
  assert.deepEqual(inspectCoverage(data, ''), { checked: 1, zero: 0, known: 75, gaps: [] });
  assert.equal(inspectCoverage(data, scope('B')).known, 70);
  assert.equal(inspectCoverage(data, scope('C')).known, 5);
  assert.equal(inspectCoverage(data, scope('other')).known, null);
  mixed.state = 'missing_final';
  assert.equal(inspectCoverage(data, '').gaps.length, 1);
  assert.equal(inspectCoverage(data, scope('B')).gaps.length, 0);
});
