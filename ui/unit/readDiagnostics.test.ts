import assert from 'node:assert/strict';
import test from 'node:test';
import { readIssue, type ReadIssue } from '../src/lib/readIssue.ts';
import { readDiagnostics } from '../src/lib/readDiagnostics.ts';

for (const [status, kind, action] of [
  [401, 'expired', 'Sign in'], [403, 'denied', 'administrator'], [404, 'missing', 'workspace'],
  [405, 'unsupported', 'version'], [501, 'unsupported', 'version'], [409, 'stale', 'latest'],
  [412, 'stale', 'latest'], [400, 'invalid', 'filters'], [422, 'invalid', 'filters'],
  [408, 'timeout', 'connection'], [429, 'busy', 'Wait'], [503, 'unavailable', 'Retry'],
] as const) {
  test('recovery and shareable fields for ' + status, () => {
    const issue = readIssue('saved_queries', {
      status, message: 'private-example.internal query and user detail', code: 'unknown',
    });
    assert.equal(issue.kind, kind);
    assert.ok(issue.detail.includes(action));
    assert.ok(!issue.detail.includes('private-example'));
    assert.deepEqual(JSON.parse(readDiagnostics(issue, true)), {
      source: 'saved_queries', operation: 'refresh', cause: kind, http_status: status,
    });
  });
}

test('offline, timeout and service capability stay distinct without a valid HTTP status', () => {
  assert.equal(readIssue('api_lists', new TypeError('Failed to fetch')).kind, 'offline');
  assert.equal(readIssue('api_lists', { status: 0, code: 'timeout' }).kind, 'timeout');
  assert.equal(readIssue('api_lists', { code: 'unsupported' }).kind, 'unsupported');
  assert.equal(readIssue('api_lists', { status: 0 }).status, null);
  assert.equal(readIssue('history', Error('db error at /tmp/private')).kind, 'unavailable');
  assert.equal(readIssue('history', { status: 403, code: 'unsupported' }).kind, 'denied');
});

test('copy excludes unrecognized source, reason, free text, raw status and extra fields', () => {
  const privateValue = 'internal.example.invalid';
  const issue = { source: privateValue, kind: privateValue, detail: privateValue, status: privateValue, extra: privateValue };
  const summary = readDiagnostics(issue as unknown as ReadIssue, false);
  assert.deepEqual(JSON.parse(summary), { source: 'unknown', operation: 'load', cause: 'unknown', http_status: null });
  assert.ok(!summary.includes(privateValue));
  const outage = readIssue('requests', { status: 503, message: 'Requests store unavailable' });
  assert.ok(outage.detail.includes('Requests store unavailable'));
  assert.ok(!readDiagnostics(outage, true).includes('store unavailable'));
});
