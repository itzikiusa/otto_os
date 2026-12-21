import assert from 'node:assert/strict';
import { test } from 'node:test';
import { parser } from '@lezer/json';
import * as yaml from 'yaml';
import { loadSource } from './sourceHarness.ts';

const src = (path: string) => new URL('../src/' + path + '.ts', import.meta.url);
const types = { isSecretRef: (v: any) => !!v?.$secret };
const importer = loadSource(src('lib/api/importers'), { './types': types, yaml, '@lezer/json': { parser } }, {}, { relative: true });
const { previewRequest } = loadSource(src('modules/api/importPreview'), {}, {}, { relative: true });
const { staleExamples, exampleMarker } = loadSource(src('modules/api/exampleSchema'), {}, {}, { relative: true });
const model = loadSource(src('lib/stores/apiClient/model'), {
  '../../api/types': types, '../../confirm.svelte': {}, '../../id': { newId: () => 'tab' },
});
const { curlPreview, importCurl } = loadSource(src('lib/stores/apiClient/curl'), {
  './model': model, '../../api/types': types, '../../id': { newId: () => 'tab' },
  '../../toast.svelte': { toasts: { info() {}, error: assert.fail } },
  '../../api/client': { api: { post: async () => ({
    method: 'POST', url: '{{host}}/orders', query: [], headers: [], auth: { type: 'none' }, body_mode: 'json', body: '{"qty":1}',
  }) } },
});

const spec = {
  openapi: '3.0.3', info: { title: 'Orders' }, servers: [{ url: 'https://example.test/' }],
  paths: { '/orders': {
    parameters: [{ $ref: '#/components/parameters/filter' }],
    post: { tags: ['Sales'], requestBody: { $ref: '#/components/requestBodies/Add' } },
    get: { summary: 'Orders' },
  } },
  components: {
    parameters: { filter: { name: 'limit', in: 'query', schema: { type: 'integer', default: 3 } } },
    requestBodies: { Add: { content: { 'application/json': { schema: { $ref: '#/components/schemas/Order~1Input' } } } } },
    schemas: { 'Order/Input': { type: 'object', properties: {
      qty: { type: 'integer', example: 4 }, product: { type: 'string', example: 'tea' }, id: { readOnly: true },
    } } },
  },
};

test('OT-22.33 JSON, YAML and YML yield the same methods, URLs, local references, sample and preview', async () => {
  const json = await importer.parseImportFile(JSON.stringify(spec), 'orders.json');
  assert.deepEqual(Array.from(json.requests, (r: any) => r.method), ['GET', 'POST']);
  const r = json.requests[1];
  assert.equal(r.url, 'https://example.test/orders');
  assert.equal(r.query[0].value, '3');
  assert.deepEqual(JSON.parse(r.body), { qty: 4, product: 'tea' });
  for (const ext of ['yaml', 'yml']) {
    const doc = await importer.parseImportFile(yaml.stringify(spec), 'orders.' + ext);
    assert.deepEqual(doc, json);
    assert.deepEqual(previewRequest(doc.requests[1], {}, null), previewRequest(r, {}, null));
  }
});

test('OT-22.33 malformed syntax, missing targets and unsafe YAML stop before writes', async () => {
  let saves = 0;
  const { ApiCollectionsSync } = loadSource(src('lib/stores/apiClient/collectionsSync'), {
    '../../api/importers': importer, '../../api/client': {}, '../../toast.svelte': { toasts: { error() {} } },
    '../workspace.svelte': { ws: {} },
  });
  const sync = new ApiCollectionsSync({ wsId: () => 'A', workspaceOwner: () => () => true, saveCollection: () => { saves++; } });
  for (const [name, input, reason] of [
    ['bad.yaml', 'openapi: 3.0.2\npaths: [', /line \d+, column \d+/],
    ['bad.yml', 'openapi: 3.0.2\nx: &x []\npaths: *x', /aliases/],
    ['bad.yml', 'openapi: 3.0.2\npaths: !unsafe {}', /line 2/],
    ['bad.json', '{"openapi":"3.0.2", "paths": }', /position \d+|line \d+/],
    ['bad.json', JSON.stringify({ ...spec, components: {} }), /paths.*parameters/],
  ] as const) {
    await assert.rejects(importer.parseImportFile(input, name), reason);
    await sync.importFile({ name, text: async () => input });
  }
  assert.equal(saves, 0);
});

test('OT-22.26 Postman inheritance, disabled events, overrides and redacted resolution across environments', () => {
  const event = (code: string) => ({ listen: 'prerequest', script: { exec: [code] } });
  const req = { url: '{{host}}/orders', header: [{ key: 'Authorization', value: 'secretliteral' }, { key: 'Region', value: '{{region}}' }] };
  const doc = importer.detectAndParse({
    info: { name: 'Shop' }, variable: [{ key: 'region', value: 'global' }], auth: { type: 'bearer', bearer: [{ key: 'token', value: '{{token}}' }] },
    event: [event('root()')], item: [{ name: 'A', event: [event('folder()')], item: [{ name: 'B',
      variable: [{ key: 'region', value: 'override' }], item: [
        { name: 'Inherited', request: req, event: [event('own()'), { ...event('disabled()'), disabled: true }] },
        { name: 'Own', request: { ...req, auth: { type: 'noauth' } } },
        { name: 'Unsupported', request: { ...req, auth: { type: 'digest' } } },
      ] }] }],
  }, 'example.json');
  const [r, own, unsupported] = doc.requests;
  assert.deepEqual([...r.folderPath], ['A', 'B']);
  assert.equal(r.auth.token, '{{token}}');
  assert.match(r.extras.scripts.pre, /^root\(\).*folder\(\).*own\(\)$/s);
  assert.match(r.notes.join(';'), /Override for/);
  assert.equal(own.auth.type, 'none');
  assert.equal(own.extras.auth_override.collection, 'bearer');
  assert.match(unsupported.notes.join(';'), /Unsupported authentication/);
  for (const region of ['east', 'west']) {
    const p = previewRequest(r, {}, { name: region, variables: { host: 'https://' + region + '.test', region }, secret_keys: ['token'] });
    assert.equal(p.url, 'https://' + region + '.test/orders');
    assert.deepEqual([...p.headers], ['Authorization: ••••', 'Region: ' + region]);
    assert.doesNotMatch(JSON.stringify(p), /secretliteral|global|override/);
  }
});

test('OT-22.18, OT-22.09 skipped curl flags and stale examples do not send. Two explicit sends select QA 200 and Dev 503', async () => {
  const raw = `curl -sLm2.5 --retry 2 --proxy=http://private.test -H 'test: -k --retry' --data '{"qty":1}' '{{host}}/orders'`;
  const p = curlPreview(raw);
  assert.deepEqual([...p.skipped], ['-s', '--retry', '--proxy']);
  assert.equal(p.settings.verify_ssl, true);
  assert.equal(p.settings.timeout_ms, 2500);
  assert.deepEqual([...curlPreview(`curl -kL -d '--retry' --cookie file.txt test`).skipped], ['--cookie (cookie file)']);
  let draft = model.blankDraft();
  const calls: string[] = [];
  await importCurl({ workspaceOwner: () => () => true, draft, placeDraft: (d: any) => { draft = d; }, isDirty: () => false }, raw);
  const marker = exampleMarker(draft);
  draft.body = '{"qty":2}';
  assert.deepEqual([...staleExamples(marker, draft)], []);
  draft.body = '{"qty":"2"}';
  assert.deepEqual([...staleExamples(marker + '\n' + exampleMarker(draft), draft)], [1]);
  assert.equal(calls.length, 0);
  const { ApiExecute } = loadSource(src('lib/stores/apiClient/execute.svelte'), {
    '../../api/client': { api: { long: { post: async (path: string, req: any) => {
      assert.equal(path, '/fixture/execute');
      calls.push(req.environment_id);
      return { status: req.environment_id === 'QA' ? 200 : 503, headers: [], body: '{}' };
    } } } },
    '../../live': { appLive: { connected: () => false } }, '../../toast.svelte': {}, '../../api/scripts': {},
    '../../api/scriptRunner': {}, '../../api/graphqlVars': {}, './model': model,
  });
  const slot = {};
  const host = { draft, wsId: () => 'A', base: () => '/fixture', activeEnv: { id: 'QA', variables: { host: 'qa.test' } },
    tabSet: { tabs: [draft], cancelExecute() {}, slot: () => slot, patchSlot: (_id: string, patch: object) => Object.assign(slot, patch) },
    loadHistory() {},
  };
  const exec = new ApiExecute(host);
  assert.equal((await exec.execute()).status, 200);
  host.activeEnv = { id: 'Dev', variables: { host: 'dev.test' } };
  assert.equal((await exec.execute()).status, 503);
  assert.deepEqual(calls, ['QA', 'Dev']);
});
