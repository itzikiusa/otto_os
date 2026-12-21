import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

function setup() {
  const storage = new Map<string, string>();
  const localStorage = { removeItem: (k: string) => storage.delete(k), getItem: (k: string) => storage.get(k) ?? null, setItem: (k: string, v: string) => storage.set(k, v) };
  const importer = loadSource(new URL('../src/lib/api/importers.ts', import.meta.url), {
    './types': { isSecretRef: (v: any) => !!v?.$secret },
  }, {}, { relative: true });
  const { planGitUpdate } = loadSource(new URL('../src/modules/api/gitCollectionUpdate.ts', import.meta.url), {
    '../../lib/api/importers': importer,
  }, { localStorage, TextEncoder }, { relative: true });

  const state = { collections: [] as any[], requests: [] as any[] };
  const writes: string[] = [];
  const save = (rows: any[], data: object, id?: string) => {
    writes.push(id ? 'patch' : 'post');
    const row = { ...data, id: id ?? 'id-' + writes.length, updated_at: String(writes.length) };
    if (id) rows[rows.findIndex(r => r.id === id)] = row;
    else rows.push(row);
    return row;
  };
  const host = {
    tabs: [] as any[], isDirty: () => true, wsId: () => 'home',
    saveCollection: async (data: object, id?: string) => save(state.collections, data, id),
    saveRequest: async (data: object, id?: string) => save(state.requests, data, id),
  };
  const remote = {
    id: 'request-1', name: 'Orders',
    request: {
      method: 'POST', url: 'https://private.test/orders', body: { mode: 'raw', raw: '{"count":3}' },
      auth: { type: 'bearer', bearer: [{ key: 'token', value: '{{otto:secret}}' }] },
    },
  };
  const file = () => ({
    name: 'orders.json', content: JSON.stringify({ info: { name: 'Orders', _postman_id: 'root' },
      item: [{ name: 'Group', id: 'folder-1', item: [remote] }] }),
  });
  const review = (files = [file()]) => planGitUpdate('home', 'repo', files, state);
  return { review, file, host, state, writes, remote, storage, importer };
}

test('OT-22.35 repeated Git imports keep counts stable, rename by identity and preserve credentials and local body', async () => {
  const { review, host, state, writes, remote, storage, importer } = setup();
  const first = await review();
  assert.equal(writes.length, 0);
  await first.apply(host, {}, state);
  assert.deepEqual(writes, ['post', 'post', 'post']);
  const again = await review();
  await again.apply(host, {}, state);
  assert.deepEqual(writes, ['post', 'post', 'post']);
  assert.equal(state.collections.length, 2);
  assert.equal(state.requests.length, 1);
  const saved = state.requests[0];
  saved.auth.token = { $secret: 'private-keychain-ref' };
  saved.body = '{"count":42}';
  saved.ssh_connection_id = 'local-ssh';
  saved.extras = { v: 1, docs_md: 'Local note' };
  remote.name = 'All orders';
  const rename = await review();
  assert.equal(rename.rows.at(-1).action, 'Update');
  await rename.apply(host, {}, state);
  assert.equal(writes.length, 4);
  assert.equal(state.requests[0].id, saved.id);
  assert.equal(state.requests[0].name, 'All orders');
  assert.equal(state.requests[0].body, saved.body);
  assert.equal(state.requests[0].auth.token.$secret, 'private-keychain-ref');
  assert.equal(state.requests[0].ssh_connection_id, 'local-ssh');
  assert.equal(state.requests[0].extras.docs_md, 'Local note');
  assert.doesNotMatch(JSON.stringify([...storage]), /private|count|orders/i);
  state.requests[0].headers = [{ key: 'Authorization', value: 'Bearer private-auth' }];
  state.requests[0].query = [{ key: 'token', value: 'private-query', query_format: { value: 'private%2Dquery' } }];
  const exported = importer.collectionToPostman(state.collections[0].id, state.collections, state.requests);
  assert.equal(exported.info._postman_id, state.collections[0].id);
  assert.equal(exported.item[0].id, state.collections[1].id);
  assert.equal(exported.item[0].item[0].id, saved.id);
  assert.doesNotMatch(JSON.stringify(exported), /private-keychain-ref|private-auth|private-query|private%2Dquery/);
});

test('OT-22.35 matching edits require a choice per field, preserving unrelated edits after resolution', async () => {
  const { review, host, state, writes, remote } = setup();
  await (await review()).apply(host, {}, state);
  const saved = state.requests[0];
  saved.auth.token = { $secret: 'ref' };
  saved.name = 'Local name';
  saved.url = 'https://local.test';
  remote.name = 'Remote name';
  remote.request.url = 'https://remote.test';
  const conflict = await review();
  const row = conflict.rows.at(-1);
  assert.equal(row.action, 'Review');
  const [name, url] = row.conflicts;
  assert.equal(name.field, 'Name');
  assert.equal(url.field, 'URL');
  assert.equal(name.local, 'Local name');
  assert.equal(name.remote, 'Remote name');
  assert.equal(url.local, 'https://local.test');
  await assert.rejects(conflict.apply(host, { [name.key]: 'remote' }, state), /every conflict/);
  assert.equal(writes.length, 3);
  await conflict.apply(host, { [name.key]: 'remote', [url.key]: 'local' }, state);
  assert.equal(state.requests[0].name, remote.name);
  assert.equal(state.requests[0].url, saved.url);
  assert.equal(state.requests[0].auth.token.$secret, 'ref');
  await (await review()).apply(host, {}, state);
  assert.equal(writes.length, 4);
});

test('OT-22.35 duplicate identities, dirty drafts and stale snapshots do not silently overwrite', async () => {
  const { review, host, state, writes, file, remote } = setup();
  await assert.rejects(review([file(), file()]), /Duplicate/);
  await (await review()).apply(host, {}, state);
  remote.name = 'Rename';
  const plan = await review();
  host.tabs.push({ requestId: state.requests[0].id });
  await assert.rejects(plan.apply(host, {}, state), /edited request tabs/);
  host.tabs = [];
  state.requests[0].updated_at = 'later';
  await assert.rejects(plan.apply(host, {}, state), /changed/);
  assert.equal(writes.length, 3);
});
