// An open request never overwrites a newer version silently: a tab remembers
// which saved version it came from. Untouched, it follows newer versions; edited,
// it keeps the person's text and Save asks (lib/stores/apiClient/drafts.svelte.ts).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { randomUUID } from 'node:crypto';
import { transpileFileCached } from './sourceHarness.ts';
import { apiClientParts } from './apiClientParts.ts';
import { strictRequire } from './strictRequire.ts';
import * as loadError from '../src/lib/loadError.ts';
import { HistoryRefresh, HistoryDetail } from '../src/lib/stores/apiHistory.ts';
import * as secretShapes from '../src/lib/api/apiSecretShapes.ts';

const WS = 'A';
const BASE = `/workspaces/${WS}/api-client`;

/** The daemon's saved requests: every write is a new version, and a PATCH that
 *  names an older one is a 409. `change` is somebody else's save. */
function daemon() {
  let tick = 1;
  const rows = new Map<string, any>();
  const writes: any[] = [];
  const version = () => `2026-12-22T10:00:00.${String(tick++).padStart(6, '0')}Z`;
  const seed = (id: string, patch: object = {}) => {
    const row = { id, workspace_id: WS, collection_id: null, name: id, method: 'GET', url: 'https://api.test/v1', headers: [], query: [],
      body_mode: 'json', body: '{"v":1}', auth: { type: 'none' }, extras: null, position: 0, created_at: 't', updated_at: version(), ...patch };
    rows.set(id, row);
    return row;
  };
  const change = (id: string, patch: object) => { rows.set(id, { ...rows.get(id), ...patch, updated_at: version() }); };
  const missing = () => Object.assign(new Error('not found'), { status: 404 });
  const api: Record<string, any> = {
    get: async (url: string) => {
      if (url.endsWith('/requests/summaries')) return [...rows.values()].map(({ id, name, method, url: u, collection_id, updated_at, position }) =>
        ({ id, name, method, url: u, collection_id, auth_type: 'none', has_ssh: false, agent_authored: false, updated_at, position }));
      const one = /\/requests\/([^/?]+)$/.exec(url);
      if (!one) return [];
      if (!rows.has(one[1])) throw missing();
      return structuredClone(rows.get(one[1]));
    },
    patch: async (url: string, sent: any) => {
      const id = url.split('/').pop()!;
      const { expected_updated_at: expected, ...body } = JSON.parse(JSON.stringify(sent));
      const row = rows.get(id);
      if (!row) throw missing();
      if (expected && expected !== row.updated_at) throw Object.assign(new Error('saved elsewhere'), { status: 409 });
      writes.push({ id, expected, ...body });
      change(id, body);
      return structuredClone(rows.get(id));
    },
    post: async (_url: string, body: any) => structuredClone(seed('new', JSON.parse(JSON.stringify(body)))),
    del: async () => {},
  };
  api.long = api;
  return { api, rows, writes, seed, change };
}

type Daemon = ReturnType<typeof daemon>;

/** One window: its own store on a shared daemon. `disk` survives a reload. */
function open(d: Daemon, disk = new Map<string, string>()) {
  const dialogs: { message: string; options?: any[] }[] = [];
  const answers: (string | null | Promise<string>)[] = [];
  const toasts: string[] = [];
  const say = (title: string, body = '') => { toasts.push(`${title}: ${body}`); };
  const parts = apiClientParts();
  const context = {
    exports: {} as Record<string, any>,
    $state: Object.assign((v: unknown) => v, { snapshot: (v: unknown) => v, raw: (v: unknown) => v }),
    $derived: (v: unknown) => v,
    crypto: { randomUUID }, URL, URLSearchParams, AbortController, DOMException, setTimeout, clearTimeout, performance, encodeURIComponent,
    localStorage: { getItem: (k: string) => disk.get(k) ?? null, setItem: (k: string, v: string) => { disk.set(k, v); }, removeItem: (k: string) => { disk.delete(k); } },
    require: strictRequire([
      ...parts.entries,
      ['/announce.svelte', { announce() {} }],
      ['/api/client', { api: d.api, isAbortError: () => false, newHostConfirmHost: () => null }],
      ['/workspace.svelte', { ws: { currentId: WS } }],
      ['/toast.svelte', { toasts: { error: say, success: say, info: say } }],
      ['/confirm.svelte', { confirmer: {
        choose: async (message: string, opts: any) => {
          dialogs.push({ message: `${opts.title}: ${message}`, options: opts.options });
          assert.ok(answers.length, `unexpected dialog: ${message}`);
          return { value: await answers.shift(), remember: false };
        },
        ask: async (message: string) => {
          dialogs.push({ message });
          assert.ok(answers.length, `unexpected dialog: ${message}`);
          return (await answers.shift()) === 'yes';
        },
      } }],
      ['/apiHistory', { HistoryRefresh, HistoryDetail }],
      ['/apiSecretShapes', secretShapes],
      ['/scriptRunner', {}],
      ['/graphqlVars', {}],
      ['/lazyModule', { announceModule() {} }],
      ['/plural', {}],
      ['/api/scripts', {}],
      ['/importers', {}],
      ['/api/types', { isSecretRef: (v: any) => !!v?.$secret }],
      ['/loadError', loadError],
    ]),
  };
  parts.load(context);
  transpileFileCached(new URL('../src/lib/stores/apiClient.svelte.ts', import.meta.url)).runInNewContext(context);
  const v = context.exports.apiClient;
  return {
    v, dialogs, answers, toasts, disk, appLive: parts.appLive,
    type: (patch: object) => { v.draft = { ...v.draft, ...patch }; },
    /** The daemon announced a change of these requests. */
    async told(...ids: string[]) {
      for (const id of ids) v.noteClientChanged({ workspace_id: WS, kind: 'request', id, deleted: false });
      await v.flushClientChanges();
      await settle();
    },
    /** ⌘S as RequestBuilder calls it. */
    save: () => {
      const saved = v.requests.find((r: any) => r.id === v.draft.requestId);
      return v.saveDraft(v.draft.name.trim() || saved.name, saved.collection_id ?? null);
    },
  };
}
const settle = async () => { for (let i = 0; i < 10; i++) await new Promise((r) => setImmediate(r)); };

async function openWith(d: Daemon, ...ids: string[]) {
  const w = open(d);
  await w.v.loadAll();
  for (const id of ids) { w.v.newDraft(); await w.v.openRequest(id); }
  return w;
}
async function reload(d: Daemon, w: ReturnType<typeof open>) {
  w.v.tabSet.flush();
  const next = open(d, w.disk);
  await next.v.loadAll();
  await settle();
  return next;
}

test('an untouched tab takes the newer version: active, in the background, and after a reload', async () => {
  const d = daemon();
  d.seed('r1'); d.seed('r2');
  let w = await openWith(d, 'r1', 'r2');
  const ids = w.v.tabs.map((t: any) => t.tabId);
  const tab = (id: string) => w.v.tabs.find((t: any) => t.requestId === id);
  d.change('r1', { method: 'PUT', url: 'https://api.test/v2', body: '{"v":2}', headers: [{ key: 'X', value: '2', enabled: true }] });
  await w.told('r1');
  d.change('r2', { body: '{"v":2}' });
  await w.told('r2');
  for (const id of ['r1', 'r2']) {
    assert.equal(tab(id).body, '{"v":2}', id);
    assert.equal(w.v.isDirty(tab(id)), false, `${id} is not marked unsaved by someone else's save`);
    assert.equal(w.v.changedElsewhere(tab(id)), false);
  }
  assert.equal(tab('r1').method, 'PUT');
  assert.equal(tab('r1').headers[0].value, '2');
  assert.deepEqual([...w.v.tabs.map((t: any) => t.tabId)], [...ids], 'the same tabs');

  w.v.tabSet.flush();
  d.change('r1', { body: '{"v":3}' });
  w = await reload(d, w);
  assert.equal(tab('r1').body, '{"v":3}');
  assert.equal(w.v.isDirty(tab('r1')), false);
  assert.equal(d.writes.length, 0);
});

test('several requests changed at once reach every open tab', async () => {
  const d = daemon();
  d.seed('r1'); d.seed('r2');
  const w = await openWith(d, 'r1', 'r2');
  d.change('r1', { body: 'one' }); d.change('r2', { body: 'two' });
  await w.told('r1', 'r2');
  assert.deepEqual([...w.v.tabs.filter((t: any) => t.requestId).map((t: any) => t.body)], ['one', 'two']);
});

test('an edited tab keeps its text and says the request changed, also after a reload', async () => {
  const d = daemon();
  d.seed('r1');
  let w = await openWith(d, 'r1');
  w.type({ body: 'mine' });
  assert.equal(w.v.changedElsewhere(w.v.draft), false);
  d.change('r1', { url: 'https://api.test/v2' });
  await w.told('r1');
  for (let i = 0; i < 2; i++) {
    assert.equal(w.v.draft.body, 'mine');
    assert.equal(w.v.draft.url, 'https://api.test/v1');
    assert.equal(w.v.isDirty(w.v.draft), true);
    assert.equal(w.v.changedElsewhere(w.v.draft), true);
    w = await reload(d, w);
  }
  assert.equal(w.dialogs.length, 0, 'a notice, not a dialog');
});

test('Save over a newer version asks; Cancel, Keep mine and Load newer do what they say', async () => {
  const edited = async () => {
    const d = daemon();
    d.seed('r1');
    const w = await openWith(d, 'r1');
    w.type({ body: 'mine' });
    d.change('r1', { body: 'theirs', auth: { type: 'bearer', token: 'sk-theirs' } });
    return { d, w };
  };
  { // The event may never have arrived: the daemon's 409 is enough.
    const { d, w } = await edited();
    w.answers.push(null);
    assert.equal(await w.save(), null);
    assert.equal(w.dialogs.length, 1);
    assert.match(w.dialogs[0].message, /discard/i);
    assert.doesNotMatch(JSON.stringify([w.dialogs, w.toasts]), /sk-theirs|theirs|mine/, 'no request content in the dialog');
    assert.equal(w.v.draft.body, 'mine');
    assert.equal(d.rows.get('r1').body, 'theirs');
    assert.equal(w.v.isDirty(w.v.draft), true);
    w.answers.push(null);
    await w.save();
    assert.equal(w.dialogs.length, 2, 'Cancel is not an answer for the next Save');
    assert.equal(d.writes.length, 0);
  }
  {
    const { d, w } = await edited();
    w.answers.push('overwrite');
    assert.equal((await w.save()).body, 'mine');
    assert.equal(d.rows.get('r1').body, 'mine');
    assert.equal(w.v.isDirty(w.v.draft), false);
    assert.equal(w.v.changedElsewhere(w.v.draft), false);
  }
  {
    const { d, w } = await edited();
    w.answers.push('reload');
    await w.save();
    assert.equal(w.v.draft.body, 'theirs');
    assert.equal(w.v.isDirty(w.v.draft), false);
    assert.equal(d.writes.length, 0);
  }
});

test('Keep mine asks again when a third version lands while the dialog is open', async () => {
  const d = daemon();
  d.seed('r1');
  const w = await openWith(d, 'r1');
  w.type({ body: 'mine' });
  d.change('r1', { body: 'second' });
  const patch = d.api.patch;
  let raced = false;
  d.api.patch = async (url: string, body: any) => {
    if (w.dialogs.length === 1 && !raced) { raced = true; d.change('r1', { body: 'third' }); }
    return patch(url, body);
  };
  w.answers.push('overwrite', null);
  await w.save();
  assert.equal(w.dialogs.length, 2);
  assert.equal(d.rows.get('r1').body, 'third');
  assert.equal(w.v.draft.body, 'mine');
});

test('Save in an untouched tab that missed the change never writes its old text', async () => {
  const d = daemon();
  d.seed('r1');
  const w = await openWith(d, 'r1');
  d.change('r1', { body: 'theirs' });
  await w.save();
  assert.equal(d.writes.length, 0);
  assert.equal(d.rows.get('r1').body, 'theirs');
  assert.equal(w.v.draft.body, 'theirs');
  assert.equal(w.dialogs.length, 0);
});

test('a tab stored before versions were remembered: equal follows, different asks', async () => {
  const d = daemon();
  d.seed('same'); d.seed('diff');
  const first = await openWith(d, 'same', 'diff');
  first.type({ body: 'typed before the update' });
  first.v.tabSet.flush();
  const [key] = [...first.disk.keys()].filter((k) => k.startsWith('otto_api_tabs'));
  const stored = JSON.parse(first.disk.get(key)!);
  for (const t of stored.tabs) delete t.base;
  first.disk.set(key, JSON.stringify(stored));
  const w = open(d, first.disk);
  await w.v.loadAll();
  await settle();
  const at = (id: string) => w.v.tabs.findIndex((t: any) => t.requestId === id);
  d.change('same', { body: 'theirs' });
  await w.told('same');
  assert.equal(w.v.tabs[at('same')].body, 'theirs');

  w.v.switchTab(at('diff'));
  assert.equal(w.v.draft.body, 'typed before the update');
  assert.equal(w.v.isDirty(w.v.draft), true);
  w.answers.push(null, 'overwrite');
  await w.save();
  assert.equal(w.v.draft.body, 'typed before the update');
  assert.equal(d.writes.length, 0);
  await w.save();
  assert.equal(w.dialogs.length, 2);
  assert.equal(d.rows.get('diff').body, 'typed before the update');
  w.type({ body: 'and on' });
  await w.save();
  assert.equal(w.dialogs.length, 2, 'the save gave the tab a version');
});

for (const heard of [true, false]) {
  test(`a rename, move or reorder elsewhere is kept and raises no conflict (${heard ? 'announced' : 'missed'})`, async () => {
    const d = daemon();
    d.seed('r1');
    const w = await openWith(d, 'r1');
    w.type({ body: 'mine' });
    d.change('r1', { name: 'Renamed', collection_id: 'c9', position: 7 });
    if (heard) {
      await w.told('r1');
      assert.equal(w.v.draft.name, 'Renamed');
      assert.equal(w.v.changedElsewhere(w.v.draft), false);
    }
    assert.equal((await w.save())?.body, 'mine');
    assert.equal(w.dialogs.length, 0);
    const row = d.rows.get('r1');
    assert.deepEqual([row.name, row.collection_id, row.position, row.body], ['Renamed', 'c9', 7, 'mine']);
    assert.equal(w.v.draft.name, 'Renamed');
    assert.equal(w.v.isDirty(w.v.draft), false);
  });
}

test('Keep mine keeps a new name and place the person did not touch', async () => {
  const d = daemon();
  d.seed('r1');
  const w = await openWith(d, 'r1');
  w.type({ body: 'mine' });
  d.change('r1', { name: 'Renamed', collection_id: 'c9', body: 'theirs' });
  w.answers.push('overwrite');
  await w.save();
  const row = d.rows.get('r1');
  assert.deepEqual([row.name, row.collection_id, row.body], ['Renamed', 'c9', 'mine']);
});

test('two different new names are a conflict; a name typed here survives other changes', async () => {
  const d = daemon();
  d.seed('r1');
  const w = await openWith(d, 'r1');
  w.type({ name: 'My name' });
  d.change('r1', { collection_id: 'c9' });
  await w.told('r1');
  assert.equal(w.v.draft.name, 'My name');
  assert.equal(w.v.changedElsewhere(w.v.draft), false);
  d.change('r1', { name: 'Their name' });
  await w.told('r1');
  assert.equal(w.v.changedElsewhere(w.v.draft), true);
  w.answers.push(null);
  await w.save();
  assert.equal(d.rows.get('r1').name, 'Their name');
  assert.equal(w.v.draft.name, 'My name');
});

test('a read that a save here overtook does not bring the older version back', async () => {
  const d = daemon();
  d.seed('r1');
  const w = await openWith(d, 'r1');
  w.type({ body: 'mine' });
  const get = d.api.get;
  let release = () => {};
  d.api.get = async (url: string) => {
    const row = await get(url);
    await new Promise<void>((r) => { release = r; });
    return row;
  };
  const reading = w.v.loadNewerVersion();
  await settle();
  await w.save();
  release();
  await reading;
  await settle();
  assert.equal(d.rows.get('r1').body, 'mine');
  assert.equal(w.v.draft.body, 'mine');
  assert.equal(w.v.isDirty(w.v.draft), false);
  assert.equal(w.v.changedElsewhere(w.v.draft), false);
});

test('a new name typed here goes on top of newer content, also while it is still being typed', async () => {
  const d = daemon();
  d.seed('r1');
  const w = await openWith(d, 'r1');
  w.type({ name: 'My name' });
  d.change('r1', { body: 'theirs' });
  const saving = w.save();
  w.type({ name: 'My name, longer' });
  await saving;
  assert.equal(w.dialogs.length, 0);
  assert.deepEqual([d.rows.get('r1').name, d.rows.get('r1').body], ['My name', 'theirs']);
  assert.deepEqual([w.v.draft.name, w.v.draft.body], ['My name, longer', 'theirs']);
  assert.equal(w.v.isDirty(w.v.draft), true);
  assert.equal(w.v.changedElsewhere(w.v.draft), false);
});

test('the notice loads the newer version, asking first when that drops edits', async () => {
  const d = daemon();
  d.seed('r1');
  const w = await openWith(d, 'r1');
  w.type({ body: 'mine' });
  d.change('r1', { body: 'theirs' });
  await w.told('r1');
  w.answers.push('no', 'yes');
  await w.v.loadNewerVersion();
  assert.equal(w.v.draft.body, 'mine');
  await w.v.loadNewerVersion();
  assert.equal(w.v.draft.body, 'theirs');
  assert.equal(w.v.changedElsewhere(w.v.draft), false);
  assert.match(w.dialogs[0].message, /discard/i);
});

test('a read for the notice or a save that overtakes a newer read is followed by another', async () => {
  for (const how of ['load', 'load, answered late', 'save']) {
    const d = daemon();
    d.seed('r1');
    const w = await openWith(d, 'r1');
    w.type({ body: 'mine' });
    d.change('r1', { body: 'second' });
    await w.told('r1');
    const get = d.api.get;
    const held: (() => void)[] = [];
    d.api.get = async (url: string) => {
      const row = await get(url);
      if (held.length < 2) await new Promise<void>((r) => { held.push(r); });
      return row;
    };
    let answer = () => {};
    w.answers.push(how === 'save' ? 'reload' : how === 'load' ? 'yes' : new Promise((r) => { answer = () => r('yes'); }));
    const reading = how === 'save' ? w.save() : w.v.loadNewerVersion();
    await settle();
    d.change('r1', { body: 'third' });
    const told = w.told('r1');
    await settle();
    assert.equal(held.length, 2, how);
    held[0]();
    await settle();
    held[1]();
    await settle();
    answer();
    await Promise.all([reading, told]);
    await settle();
    assert.equal(w.v.draft.body, 'third', how);
    assert.equal(w.v.changedElsewhere(w.v.draft), false, how);
    assert.equal(w.v.isDirty(w.v.draft), false, how);
  }
});

test('the notice loads a renamed version into a tab that still lacks a credential', async () => {
  const d = daemon();
  d.seed('r1');
  let w = await openWith(d, 'r1');
  w.type({ name: 'Mine', headers: [key('typed-key')] });
  w = await reload(d, w);
  d.change('r1', { name: 'Theirs' });
  await w.told('r1');
  assert.deepEqual([...w.v.lostCredentials(w.v.draft)], ['X-Api-Key']);
  assert.equal(w.v.changedElsewhere(w.v.draft), true);
  w.answers.push('no', 'yes');
  await w.v.loadNewerVersion();
  assert.deepEqual([w.dialogs.length, w.v.draft.name], [1, 'Mine']);
  await w.v.loadNewerVersion();
  assert.deepEqual([w.dialogs.length, w.v.draft.name], [2, 'Theirs']);
  assert.deepEqual([...w.v.lostCredentials(w.v.draft)], []);
});

test('quick saves in a row, and typing or undoing during one, never look like a conflict', async () => {
  const d = daemon();
  d.seed('r1');
  const w = await openWith(d, 'r1');
  w.type({ body: 'one' });
  const first = w.save();
  w.type({ body: 'two' });
  const second = w.save();
  await Promise.all([first, second]);
  assert.deepEqual(d.writes.map((x) => x.body), ['one', 'two']);
  w.type({ body: 'three' });
  const third = w.save();
  w.type({ body: 'two' }); // undone while the save is on its way
  await third;
  await w.told('r1');
  assert.equal(w.v.draft.body, 'two', 'the undo is not replaced by the saved text');
  assert.equal(w.v.isDirty(w.v.draft), true);
  assert.equal(w.v.changedElsewhere(w.v.draft), false);
  assert.equal(w.dialogs.length, 0);
});

test('a second quick save keeps the new name and place the first one found', async () => {
  const d = daemon();
  d.seed('r1');
  const w = await openWith(d, 'r1');
  w.type({ body: 'one' });
  d.change('r1', { name: 'Renamed', collection_id: 'c9' });
  const first = w.save();
  w.type({ body: 'two' });
  await Promise.all([first, w.save()]);
  const row = d.rows.get('r1');
  assert.deepEqual([row.name, row.collection_id, row.body], ['Renamed', 'c9', 'two']);
  assert.equal(w.dialogs.length, 0);

  // A name typed and taken back between two quick saves is taken back.
  w.type({ name: 'Typo' });
  const typo = w.save();
  w.type({ name: 'Renamed' });
  await Promise.all([typo, w.save()]);
  assert.equal(d.rows.get('r1').name, 'Renamed');
});

test('a save queued behind a conflict is dropped with it', async () => {
  for (const answer of ['reload', null]) {
    const d = daemon();
    d.seed('r1');
    const w = await openWith(d, 'r1');
    w.type({ body: 'mine' });
    d.change('r1', { body: 'theirs' });
    w.answers.push(answer);
    await Promise.all([w.save(), w.save()]);
    assert.equal(w.dialogs.length, 1);
    assert.equal(d.rows.get('r1').body, 'theirs');
    assert.equal(w.v.draft.body, answer ? 'theirs' : 'mine');
  }
});

test('a change made elsewhere right after a save here is not taken for its echo', async () => {
  const d = daemon();
  d.seed('r1');
  const w = await openWith(d, 'r1');
  w.type({ body: 'mine' });
  const patch = d.api.patch;
  d.api.patch = async (url: string, body: any) => {
    const saved = await patch(url, body);
    // The daemon announces before it answers.
    w.v.noteClientChanged({ workspace_id: WS, kind: 'request', id: 'r1', deleted: false });
    return saved;
  };
  await w.save();
  await w.v.flushClientChanges();
  d.change('r1', { body: 'theirs' });
  await w.told('r1');
  assert.equal(w.v.draft.body, 'theirs');
});

test('a change read while a save was on its way still arrives', async () => {
  const d = daemon();
  d.seed('r1');
  const w = await openWith(d, 'r1');
  w.type({ body: 'mine' });
  const patch = d.api.patch;
  d.api.patch = async (url: string, body: any) => {
    const saved = await patch(url, body);
    d.change('r1', { body: 'theirs' });
    await w.told('r1');
    return saved;
  };
  await w.save();
  await settle();
  assert.equal(w.v.draft.body, 'theirs');
});

test('a change whose read a save here overtook is read again', async () => {
  for (const write of ['save', 'rename']) {
    const d = daemon();
    d.seed('r1');
    const w = await openWith(d, 'r1');
    if (write === 'save') w.type({ body: 'mine' });
    const { patch, get } = d.api;
    let release = () => {};
    d.api.patch = async (url: string, body: any) => {
      const saved = await patch(url, body);
      d.change('r1', { body: 'theirs' });
      d.api.get = async (u: string) => {
        d.api.get = get;
        const row = await get(u);
        await new Promise<void>((r) => { release = r; });
        return row;
      };
      // The read of "theirs" is still under way when this reply arrives.
      w.v.noteClientChanged({ workspace_id: WS, kind: 'request', id: 'r1', deleted: false });
      void w.v.flushClientChanges();
      await settle();
      return saved;
    };
    await (write === 'save' ? w.save() : w.v.patchRequest('r1', { name: 'Renamed' }));
    release();
    await settle();
    assert.equal(w.v.draft.body, 'theirs', write);
    assert.equal(w.v.isDirty(w.v.draft), false, write);
  }
});

const key = (value: string) => ({ key: 'X-Api-Key', value, enabled: true });

test('an edited tab never comes back from a reload with a newer version’s credentials', async () => {
  const d = daemon();
  d.seed('r1', { headers: [key('v1key')], query: [{ key: 'access_token', value: 'v1query', enabled: true }] });
  let w = await openWith(d, 'r1');
  w.type({ url: 'https://api.test/mine' });
  d.change('r1', { headers: [key('v2key')], query: [{ key: 'access_token', value: 'v2query', enabled: true }] });
  await w.told('r1');
  assert.equal(w.v.draft.headers[0].value, 'v1key');
  assert.deepEqual([...w.v.lostCredentials(w.v.draft)], [], 'nothing is lost before a reload');
  for (let i = 0; i < 2; i++) {
    w.v.tabSet.draft = { ...w.v.draft }; // rewritten to storage
    w = await reload(d, w);
    assert.doesNotMatch([...w.disk.values()].join(), /v[12](key|query)/, 'no credential in storage');
    assert.deepEqual([w.v.draft.url, w.v.draft.headers[0].value, w.v.draft.query[0].value], ['https://api.test/mine', '', '']);
    assert.deepEqual([...w.v.lostCredentials(w.v.draft)], ['X-Api-Key', 'access_token']);
    assert.equal(w.v.changedElsewhere(w.v.draft), true);
  }
  // Keeping this version says that the blank ones go with it.
  w.answers.push(null);
  await w.save();
  assert.match(w.dialogs[0].message, /credential/i);
  // Typed again, there is nothing left to say.
  w.type({ headers: [key('typed')], query: [] });
  assert.deepEqual([...w.v.lostCredentials(w.v.draft)], []);
  w.answers.push('overwrite');
  await w.save();
  assert.doesNotMatch(w.dialogs[1].message, /credential/i);
  assert.equal(d.rows.get('r1').headers[0].value, 'typed');
});

test('credentials the newer version did not change stay in the tab', async () => {
  const d = daemon();
  d.seed('r1', { headers: [key('same')] });
  let w = await openWith(d, 'r1');
  w.type({ url: 'https://api.test/mine' });
  d.change('r1', { body: 'theirs' });
  await w.told('r1');
  w.v.tabSet.draft = { ...w.v.draft };
  w = await reload(d, w);
  assert.equal(w.v.draft.headers[0].value, 'same');
  assert.deepEqual([...w.v.lostCredentials(w.v.draft)], []);
});

test('a tab with no remembered version does not take credentials from the saved request either', async () => {
  const d = daemon();
  d.seed('r1', { headers: [key('v1key')] });
  let w = await openWith(d, 'r1');
  w.v.draft = { ...w.v.draft, base: undefined, url: 'https://api.test/mine' };
  d.change('r1', { headers: [key('v2key')] });
  await w.told('r1');
  w = await reload(d, w);
  assert.equal(w.v.draft.headers[0].value, '');
  assert.deepEqual([...w.v.lostCredentials(w.v.draft)], ['X-Api-Key']);
});

test('an auth secret typed over an older version is blank after a reload, not the newer one', async () => {
  const d = daemon();
  d.seed('r1', { auth: { type: 'bearer', token: { $secret: 'v1' } } });
  let w = await openWith(d, 'r1');
  w.type({ auth: { type: 'bearer', token: 'typed' } });
  d.change('r1', { auth: { type: 'bearer', token: { $secret: 'v2' } } });
  await w.told('r1');
  w = await reload(d, w);
  assert.equal(w.v.draft.auth.token, '');
  assert.deepEqual([...w.v.lostCredentials(w.v.draft)], ['bearer token']);
});

test('a tab written before its saved request was read back is whole again once it is', async () => {
  for (const change of [null, { headers: [key('v2key')], body: 'theirs' }]) {
    for (const typed of [false, true]) {
      const d = daemon();
      d.seed('r1', { headers: [key('v1key')] });
      let w = await openWith(d, 'r1');
      if (typed) w.type({ url: 'https://api.test/mine' });
      w.v.fullRequests = new Map(); // as between a restore and the first read
      w.v.tabSet.draft = { ...w.v.draft };
      w.v.tabSet.flush();
      if (change) d.change('r1', change);
      w = await reload(d, w);
      const at = JSON.stringify({ change: !!change, typed });
      assert.equal(w.v.isDirty(w.v.draft), typed, at);
      assert.equal(w.v.draft.headers[0].value, !change ? 'v1key' : typed ? '' : 'v2key', at);
      assert.equal(w.v.lostCredentials(w.v.draft).length, change && typed ? 1 : 0, at);
      assert.equal(w.v.draft.url, typed ? 'https://api.test/mine' : 'https://api.test/v1', at);
    }
  }
});

test('a typed credential the saved request does not hold stays named after a reload', async () => {
  for (const headers of [[], [key('')]]) {
    const d = daemon();
    d.seed('r1', { headers });
    let w = await openWith(d, 'r1');
    w.type({ headers: [key('typed-key')] });
    w = await reload(d, w);
    assert.equal(w.v.draft.headers[0].value, '');
    assert.deepEqual([...w.v.lostCredentials(w.v.draft)], ['X-Api-Key'], JSON.stringify(headers));
    assert.doesNotMatch(JSON.stringify([...w.disk]), /typed-key/);
  }
});

test('Save right after a reload does not write credentials blank that are only not read back yet', async () => {
  const d = daemon();
  d.seed('r1', { headers: [key('v1key')] });
  let w = await openWith(d, 'r1');
  w.type({ body: 'mine' });
  w.v.fullRequests = new Map();
  w.v.tabSet.draft = { ...w.v.draft };
  w.v.tabSet.flush();
  w = open(d, w.disk);
  const { get } = d.api;
  let release = () => {};
  d.api.get = async (url: string) => {
    if (url.endsWith('/requests/r1')) await new Promise<void>((r) => { release = r; });
    return get(url);
  };
  await w.v.loadAll();
  assert.equal(w.v.draft.headers[0].value, '');
  const saving = w.save();
  await settle();
  release();
  await saving;
  assert.deepEqual([d.rows.get('r1').headers[0].value, d.rows.get('r1').body], ['v1key', 'mine']);
  assert.equal(w.dialogs.length, 0);
});

test('the URL field is reset by a new version of the tab in front, not of one behind it', async () => {
  const d = daemon();
  d.seed('r1'); d.seed('r2');
  const w = await openWith(d, 'r1', 'r2');
  const before = w.v.tabSet.loads;
  d.change('r1', { url: 'https://api.test/v2' });
  await w.told('r1');
  assert.equal(w.v.tabs.find((t: any) => t.requestId === 'r1').url, 'https://api.test/v2');
  d.change('r2', { name: 'Renamed' });
  await w.told('r2');
  assert.equal(w.v.tabSet.loads, before, 'neither changed the URL in front');
  d.change('r2', { url: 'https://api.test/v2' });
  await w.told('r2');
  assert.equal(w.v.tabSet.loads, before + 1);
});

test('a save, and a rename, give up on a request that keeps changing, and write nothing', async () => {
  for (const write of ['save', 'rename']) {
    const d = daemon();
    d.seed('r1');
    const w = await openWith(d, 'r1');
    if (write === 'save') w.type({ body: 'mine' });
    const patch = d.api.patch;
    let tries = 0;
    d.api.patch = async (url: string, body: any) => {
      d.change('r1', { name: `Renamed ${++tries}` });
      return patch(url, body);
    };
    assert.equal(await (write === 'save' ? w.save() : w.v.patchRequest('r1', { collection_id: 'c9' })), null);
    assert.equal(tries, 5, write);
    assert.equal(d.writes.length, 0);
    assert.equal(w.dialogs.length, 0);
    assert.deepEqual(w.toasts, ['Couldn’t save the request: It keeps changing elsewhere. Try again.']);
    assert.equal(w.v.draft.body, write === 'save' ? 'mine' : '{"v":1}');
  }
});

test('rename and move from the tree apply to the newest version, not the cached one', async () => {
  const d = daemon();
  d.seed('r1');
  const w = await openWith(d, 'r1');
  d.change('r1', { body: 'theirs' });
  const saved = await w.v.patchRequest('r1', { name: 'Renamed' });
  assert.equal(saved.name, 'Renamed');
  assert.equal(d.rows.get('r1').body, 'theirs');
  assert.equal(w.v.draft.body, 'theirs');
  assert.equal(w.v.draft.name, 'Renamed');
});

test('after a dropped socket the open tabs catch up', async () => {
  const d = daemon();
  d.seed('r1');
  const w = await openWith(d, 'r1');
  d.change('r1', { body: 'theirs' });
  w.appLive.resync();
  await settle();
  assert.equal(w.v.draft.body, 'theirs');
});

test('a request deleted elsewhere leaves the tab as an unsaved copy', async () => {
  const d = daemon();
  d.seed('r1');
  const w = await openWith(d, 'r1');
  w.type({ body: 'mine' });
  d.rows.delete('r1');
  w.v.noteClientChanged({ workspace_id: WS, kind: 'request', id: 'r1', deleted: true });
  await w.v.flushClientChanges();
  assert.equal(w.v.draft.requestId, null);
  assert.equal(w.v.draft.body, 'mine');
  assert.equal(w.v.changedElsewhere(w.v.draft), false);
  await w.v.saveDraft('copy', null);
  assert.equal(d.rows.get('new').body, 'mine');
  assert.equal(w.dialogs.length, 0);
});

test('a sign-in finished here is part of the tab, not a change made elsewhere', async () => {
  const d = daemon();
  const auth = { type: 'oauth2', grant: 'authorization_code', access_token: '' };
  d.seed('r1', { auth });
  const w = await openWith(d, 'r1');
  w.type({ body: 'mine' });
  d.change('r1', { auth: { ...auth, access_token: { $secret: 'ref' } } });
  w.v.applySavedAuth(WS, structuredClone(d.rows.get('r1')), auth);
  assert.equal(w.v.draft.body, 'mine');
  assert.equal(w.v.draft.auth.access_token.$secret, 'ref');
  assert.equal(w.v.changedElsewhere(w.v.draft), false);
  assert.equal((await w.save()).body, 'mine');
  assert.equal(w.dialogs.length, 0);
});

test('a large body left out of storage comes back with the version that is saved now', async () => {
  const big = (c: string) => c.repeat(200_001);
  for (const typed of [false, true]) {
    const d = daemon();
    d.seed('r1', { body: big('a') });
    let w = await openWith(d, 'r1');
    if (typed) w.type({ url: 'https://api.test/mine' });
    w.v.tabSet.flush();
    d.change('r1', { body: big('b'), method: 'PUT' });
    w = await reload(d, w);
    assert.equal(w.v.draft.body, big('b'));
    assert.equal(w.v.draft.historyReplay, undefined);
    assert.equal(w.v.isDirty(w.v.draft), typed);
    assert.equal(w.v.changedElsewhere(w.v.draft), typed);
    assert.equal(w.v.draft.url, typed ? 'https://api.test/mine' : 'https://api.test/v1');
  }
});
