// An OpenAPI file may be written in YAML (the Import sheet offers .yaml/.yml):
// it imports like its JSON twin, and a JSON file never loads the YAML parser.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import * as yaml from 'yaml';
import { loadSource } from './sourceHarness.ts';

function setup() {
  let yamlLoads = 0;
  const importers = loadSource(new URL('../src/lib/api/importers.ts', import.meta.url), {
    './types': { isSecretRef: () => false },
    get yaml() { yamlLoads++; return yaml; },
  });
  return { detectAndParse: importers.detectAndParse, yamlLoads: () => yamlLoads };
}

test('an OpenAPI document in YAML becomes a collection', async () => {
  const { detectAndParse } = setup();
  const doc = await detectAndParse(
    "openapi: 3.0.0\ninfo: {title: Orders, version: '1'}\npaths:\n  /orders:\n    get: {summary: List}\n",
    'orders.yaml',
  );
  assert.equal(doc.name, 'Orders');
  assert.equal(doc.format, 'openapi');
  assert.equal(doc.requests.length, 1);
  assert.equal(doc.requests[0].method, 'GET');
  assert.equal(doc.requests[0].url, '/orders');
  assert.equal(doc.requests[0].name, 'List');
});

test('YAML that leaves a path empty or a title unquoted still imports', async () => {
  const { detectAndParse } = setup();
  const doc = await detectAndParse('openapi: 3.0.0\ninfo: {title: 2026}\npaths:\n  /later:\n  /now:\n    get:\n      summary: Now\n', 'x.yml');
  assert.equal(doc.name, '2026');
  assert.deepEqual([...doc.requests].map((r: { name: string }) => r.name), ['Now']);
});

test('text that is neither JSON nor YAML, or not a document, is refused', async () => {
  const { detectAndParse } = setup();
  const refused = { message: 'File is not valid JSON or YAML' };
  await assert.rejects(async () => detectAndParse('a: [', 'x.yaml'), refused);
  await assert.rejects(async () => detectAndParse('just some words', 'x.txt'), refused);
  await assert.rejects(async () => detectAndParse('', 'empty.json'), refused);
});

test('a JSON file never loads the YAML parser', async () => {
  const { detectAndParse, yamlLoads } = setup();
  const doc = await detectAndParse(JSON.stringify({ openapi: '3.0.0', info: { title: 'Orders' }, paths: { '/orders': { get: {} } } }), 'orders.json');
  assert.equal(doc.name, 'Orders');
  await assert.rejects(async () => detectAndParse('[1, 2]', 'list.json'));
  assert.equal(yamlLoads(), 0);
  await detectAndParse('openapi: 3.0.0\npaths: {}\n', 'orders.yaml');
  assert.equal(yamlLoads(), 1, 'the counter sees a real load');
});
