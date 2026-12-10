import test from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

const { loadErrorText, providerErrorText } = loadSource(new URL('../src/lib/loadError.ts', import.meta.url), {}, { TypeError, Error, String });

class FakeApiError extends Error {
  status: number;
  constructor(status: number, message: string) {
    super(message);
    this.status = status;
  }
}

test('maps auth / missing statuses to human causes', () => {
  assert.match(loadErrorText(new FakeApiError(401, 'unauthorized')), /session expired/i);
  assert.match(loadErrorText(new FakeApiError(403, 'forbidden')), /access/);
  assert.match(loadErrorText(new FakeApiError(404, 'not found')), /no longer exists/);
});

test('a size limit reads as its own sentence, without the code prefix', () => {
  const msg = 'payload too large: This conversation is too large to show here (transcript resource limit).';
  assert.equal(loadErrorText(new FakeApiError(413, msg)), 'This conversation is too large to show here (transcript resource limit).');
  assert.equal(loadErrorText(new FakeApiError(413, '')), 'It is too large to show here.');
});

test('keeps the daemon message for other statuses, falls back to the code', () => {
  assert.equal(loadErrorText(new FakeApiError(500, 'clickhouse is down')), 'clickhouse is down');
  assert.equal(loadErrorText(new FakeApiError(502, '')), 'The daemon answered 502.');
  // A plain object carrying a status is treated the same (duck-typed ApiError).
  assert.equal(loadErrorText({ status: 503 }), 'The daemon answered 503.');
});

test('a provider failure reads as its sentence, without the error kind', () => {
  const e = new FakeApiError(502, 'upstream: GitHub\'s rate limit for git account "acme" is used up until 14:44 UTC.');
  assert.equal(loadErrorText(e), 'GitHub\'s rate limit for git account "acme" is used up until 14:44 UTC.');
  assert.equal(loadErrorText(new FakeApiError(409, 'conflict: The artefact "coverage" has expired on GitHub.')), 'The artefact "coverage" has expired on GitHub.');
  assert.equal(loadErrorText(new FakeApiError(400, 'invalid: Add at least one repository (owner/name).')), 'Add at least one repository (owner/name).');
});

test('an unreachable daemon (fetch TypeError) reads as such', () => {
  assert.equal(loadErrorText(new TypeError('Failed to fetch')), 'Otto can’t reach the daemon.');
});

test('plain errors and junk never render empty', () => {
  assert.equal(loadErrorText(new Error('boom')), 'boom');
  assert.equal(loadErrorText(new Error('')), 'Something went wrong.');
  assert.equal(loadErrorText(undefined), 'Something went wrong.');
  assert.equal(loadErrorText(null), 'Something went wrong.');
  assert.equal(loadErrorText('nope'), 'nope');
});

test('providerErrorText keeps a cloud CLI refusal on 403, otherwise reads as loadErrorText', () => {
  const rbac = 'cluster RBAC: pods is forbidden: User "u" cannot list resource "pods" at the cluster scope';
  assert.equal(providerErrorText(new FakeApiError(403, rbac)), rbac);
  assert.match(providerErrorText(new FakeApiError(401, 'unauthorized')), /session expired/i);
  assert.equal(providerErrorText(new TypeError('Load failed')), loadErrorText(new TypeError('Load failed')));
  assert.doesNotMatch(providerErrorText(new TypeError('Load failed')), /Load failed/);
});

test('a 403 keeps the server’s reason when it gives one', () => {
  const e = new FakeApiError(403, "forbidden: function sleep() isn't on restricted SQL's list");
  assert.equal(loadErrorText(e), "You don’t have access to this: function sleep() isn't on restricted SQL's list");
  assert.equal(loadErrorText(new FakeApiError(403, '')), 'You don’t have access to this.');
});
