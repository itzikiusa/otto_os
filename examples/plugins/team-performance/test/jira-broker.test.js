'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const { EventEmitter } = require('node:events');
const http = require('node:http');
const { makeClient } = require('../lib/jira.js');

function fixture(t, responses) {
  const calls = [];
  t.mock.method(http, 'request', (options, handleResponse) => {
    const req = new EventEmitter();
    let body = '';
    req.setTimeout = () => {};
    req.write = (data) => { body += data; };
    req.end = () => {
      calls.push({ options, body: JSON.parse(body) });
      const { statusCode = 200, payload } = responses.shift();
      const response = Object.assign(new EventEmitter(), { statusCode, headers: {} });
      handleResponse(response);
      response.emit('data', JSON.stringify(payload));
      response.emit('end');
    };
    return req;
  });
  const client = makeClient({ hostApi: 'http://fixture/plugin-host', token: 'ptok', account: 'acc1' });
  return { calls, client };
}

test('manifest grants broker reads without write or credential export', () => {
  assert.deepEqual([...require('../otto-plugin.json').capabilities].sort(),
    ['agents:run', 'jira:accounts:read', 'jira:proxy:read', 'repos:prs:read', 'repos:read']);
});

test('broker receives only GET operations and preserves JQL and opaque page tokens', async (t) => {
  const jql = 'project = "TP" AND text ~ "a+b & c?"';
  const nextPageToken = 'opaque?+&/=%';
  const { calls, client } = fixture(t, [
    { payload: { status: 200, body: { issues: [{ key: 'TP-1' }], nextPageToken } } },
    { payload: { status: 200, body: { issues: [{ key: 'TP-2' }], isLast: true } } },
  ]);
  assert.deepEqual(await client.searchAll(jql, ['updated']), [{ key: 'TP-1' }, { key: 'TP-2' }]);
  assert.equal(calls.length, 2);
  for (const [i, { options, body }] of calls.entries()) {
    assert.equal(options.hostname, 'fixture');
    assert.equal(options.path, '/plugin-host/jira/proxy');
    assert.equal(options.method, 'POST');
    assert.equal(options.headers.Authorization, 'Bearer ptok');
    assert.deepEqual(body, {
      account: 'acc1', method: 'GET', path: '/rest/api/3/search/jql',
      query: { jql, maxResults: '100', fields: 'updated', ...(i ? { nextPageToken } : {}) },
    });
  }
});

test('revocation stops immediately and never tries the raw credentials endpoint', async (t) => {
  const { calls, client } = fixture(t, [{ statusCode: 403, payload: {} }]);
  await assert.rejects(client.fields(), { brokerDenied: true });
  assert.equal(calls.length, 1);
  assert.equal(calls[0].options.path, '/plugin-host/jira/proxy');
});

test('an upstream rate limit inside HTTP 200 still slows the client and retries', async (t) => {
  const { calls, client } = fixture(t, [
    { payload: { status: 429, body: {} } },
    { payload: { status: 200, body: [{ id: 'field' }] } },
  ]);
  assert.deepEqual(await client.fields(), [{ id: 'field' }]);
  assert.equal(calls.length, 2);
  assert.equal(client.retries, 1);
  assert.equal(client.paceMs, 500);
});
