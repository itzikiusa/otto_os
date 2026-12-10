// Build facts helpers (modules/ci/jenkins/buildFacts.ts): version display,
// the build picker's rows and words, the History strip's numbers.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { buildHint, buildLabel, durationBars, percent, pickerBuilds, versionText } from '../src/modules/ci/jenkins/buildFacts.ts';
import type { JenkinsBuildFacts } from '../src/lib/api/types/jenkins.ts';

const f = (number: number, extra: Partial<JenkinsBuildFacts> = {}): JenkinsBuildFacts => ({
  controller_id: 'c1', job: 'svc-gateway', number, building: false, timestamp: 1_000, duration_ms: 125_000,
  display_name: `#${number}`, parameters: [], result: 'SUCCESS', ...extra,
});

test('version: the parsed one, else a display name that says more than #n, else nothing', () => {
  assert.equal(versionText(f(12, { version: '1.02.03', display_name: '#12 - release/1.02.03 [abc1234] by someone' })), '1.02.03');
  assert.equal(versionText(f(12, { display_name: 'shop-2026.12.10' })), 'shop-2026.12.10');
  assert.equal(versionText(f(12)), '');
  assert.equal(versionText(f(12, { display_name: '  #12 ' })), '');
  assert.equal(versionText({ number: 3 }), '');
  assert.equal(versionText(null), '');
});

test('picker: newest first as given, filtered, capped; a running build only under All', () => {
  const rows = [f(9, { building: true, result: undefined }), f(8, { result: 'FAILURE' }), f(7), f(6, { result: 'UNSTABLE' }), f(5, { result: 'ABORTED' }), f(4)];
  assert.deepEqual(pickerBuilds(rows, 'all').map((r) => r.number), [9, 8, 7, 6, 5, 4]);
  assert.deepEqual(pickerBuilds(rows, 'failure').map((r) => r.number), [8, 6]);
  assert.deepEqual(pickerBuilds(rows, 'success').map((r) => r.number), [7, 4]);
  assert.deepEqual(pickerBuilds(rows, 'all', 2).map((r) => r.number), [9, 8]);
  assert.deepEqual(pickerBuilds([], 'failure'), []);
});

test('picker words: number, version, status; who, when, how long', () => {
  assert.equal(buildLabel(f(334, { version: '1.02.03', result: 'FAILURE' })), '#334 · 1.02.03 · Failed');
  assert.equal(buildLabel(f(2, { building: true, result: undefined })), '#2 · Running');
  assert.equal(buildHint(f(1, { started_by: 'someone' }), () => '4 h ago'), 'someone · 4 h ago · 2 min 5 s');
  assert.equal(buildHint(f(1, { building: true }), () => 'now'), 'now', 'a running build has no duration yet');
});

test('History strip: bars against the longest (never invisible), rate as a percent', () => {
  const bars = durationBars([{ number: 1, duration_ms: 0 }, { number: 2, duration_ms: 50 }, { number: 3, duration_ms: 100, result: 'FAILURE' }]);
  assert.deepEqual(bars.map((b) => b.h), [0.04, 0.5, 1]);
  assert.equal(bars[2].result, 'FAILURE');
  assert.deepEqual(durationBars([]), []);
  assert.equal(percent(0.814), '81 %');
  assert.equal(percent(undefined), '—');
});
