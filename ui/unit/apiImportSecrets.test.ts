import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

const importers = loadSource(new URL('../src/lib/api/importers.ts', import.meta.url), {
  './types': { isSecretRef: (v: unknown) => typeof v === 'object' && v !== null && typeof (v as { $secret?: unknown }).$secret === 'string' },
});

const env = {
  name: 'Prod',
  _postman_variable_scope: 'environment',
  values: [
    { key: 'base_url', value: 'https://api.example.com', enabled: true, type: 'default' },
    { key: 'signing', value: 's3cr3t', enabled: true, type: 'secret' },
    { key: 'api_token', value: 'tok-1', enabled: true, type: 'default' },
    { key: 'empty_secret', value: '', enabled: true, type: 'secret' },
    { key: 'off', value: 'x', enabled: false, type: 'secret' },
  ],
};

test('postman secret and credential-named variables import as Keychain secrets', async () => {
  const parsed = await importers.detectAndParse(JSON.stringify(env), 'prod.postman_environment.json');
  assert.equal(parsed.format, 'postman-env');
  assert.deepEqual([...parsed.secretKeys], ['signing', 'api_token']);
  const req = importers.environmentUpsertFor(parsed);
  assert.deepEqual({ ...req.variables }, { base_url: 'https://api.example.com', empty_secret: '' });
  assert.deepEqual({ ...req.secret_values }, { signing: 's3cr3t', api_token: 'tok-1' });
  assert.deepEqual([...req.secret_keys], ['signing', 'api_token']);
  // No secret value ever rides in the plain variables.
  assert.ok(!JSON.stringify(req.variables).includes('s3cr3t'));
});

test('an environment without secrets sends no secret values', () => {
  const req = importers.environmentUpsertFor({ format: 'postman-env', name: 'Dev', variables: { host: 'localhost' } });
  assert.deepEqual({ ...req.secret_values }, {});
  assert.deepEqual([...req.secret_keys], []);
});

test('postman urlencoded and formdata skip disabled fields on import (UX #74)', async () => {
  const col = {
    info: { name: 'Forms' },
    item: [
      {
        name: 'UrlEncoded',
        request: {
          method: 'POST',
          url: 'https://example.test/form',
          body: {
            mode: 'urlencoded',
            urlencoded: [
              { key: 'active', value: 'yes' },
              { key: 'off', value: 'no', disabled: true },
            ],
          },
        },
      },
      {
        name: 'Multipart',
        request: {
          method: 'POST',
          url: 'https://example.test/upload',
          body: {
            mode: 'formdata',
            formdata: [
              { key: 'title', value: 'doc', type: 'text' },
              { key: 'skip_text', value: 'hidden', type: 'text', disabled: true },
              { key: 'skip_file', src: '/tmp/secret.bin', type: 'file', disabled: true },
            ],
          },
        },
      },
    ],
  };
  const parsed = await importers.detectAndParse(JSON.stringify(col), 'forms.postman_collection.json');
  assert.equal(parsed.format, 'postman');
  assert.equal(parsed.requests[0].body_mode, 'form');
  assert.equal(parsed.requests[0].body, 'active=yes');
  assert.equal(parsed.requests[1].body_mode, 'multipart');
  assert.deepEqual(JSON.parse(parsed.requests[1].body), [{ key: 'title', type: 'text', value: 'doc' }]);
});

test('a script that isn’t JavaScript comes back from an export with its language', async () => {
  const at = { workspace_id: 'w', created_at: '', updated_at: '', position: 0 };
  const extras = { v: 1, scripts: { pre: 'from otto import pm', pre_lang: 'python', post: 'pm.test()' } };
  const doc = importers.collectionToPostman('c', [{ ...at, id: 'c', name: 'C', parent_id: null }], [{
    ...at, id: 'r', collection_id: 'c', name: 'Orders', method: 'GET', url: 'https://x.example', headers: [], query: [],
    body_mode: 'none', body: '', auth: { type: 'none' }, extras, left_out: ['Sign (Go)'],
  }]);
  const [pre, post] = doc.item[0].event;
  assert.match(pre.script.exec.join('\n'), /^\/\/ Left out: this script is in Python/);
  assert.equal(post.script.exec.join('\n'), 'pm.test()');
  assert.equal(doc.item[0]._otto.scripts_left_out.join(), 'Sign (Go)');
  const [back] = (await importers.detectAndParse(JSON.stringify(doc), 'c.json')).requests;
  assert.deepEqual(JSON.parse(JSON.stringify(back.extras.scripts)), extras.scripts);
});

test('a Postman export says which cluster route a request takes, beside its timeout', () => {
  const at = { workspace_id: 'w', created_at: '', updated_at: '', position: 0 };
  const doc = importers.collectionToPostman('c', [{ ...at, id: 'c', name: 'C', parent_id: null }], [{
    ...at, id: 'r', collection_id: 'c', name: 'Orders', method: 'GET', url: 'http://orders.shop.svc:8080', headers: [], query: [],
    body_mode: 'none', body: '', auth: { type: 'none' }, extras: { v: 1, settings: { timeout_ms: 500 } },
    k8s_route: { cluster_id: 'c1', namespace: 'shop', kind: 'service', name: 'orders', port: 8080 },
  }]);
  assert.deepEqual(JSON.parse(JSON.stringify(doc.item[0]._otto)), { settings: { timeout_ms: 500 }, sent_through: 'service/orders:8080 in shop' });
});
