// A query tab's Visual mode and builder canvas survive a reload, older
// payloads restore unchanged, and the old Builder view reopens as Visual mode
// (C-491, lib/stores/database/workbenchPersist.svelte.ts).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

function setup() {
  const store = new Map<string, string>();
  const localStorage = { getItem: (k: string) => store.get(k) ?? null, setItem: (k: string, v: string) => void store.set(k, v), removeItem: (k: string) => void store.delete(k) };
  const sessionStorage = { getItem: () => null, setItem() {}, removeItem() {} };
  const { DbWorkbenchPersistStore } = loadSource(new URL('../src/lib/stores/database/workbenchPersist.svelte.ts', import.meta.url), {
    '../auth.svelte': { auth: { isRoot: true, me: null } },
    '../workspace.svelte': { ws: { currentId: null } },
    '../../toast.svelte': { toasts: { warn() {} } },
    '../../editor-history': { hydrateEditorHistory: async () => {} },
    './model': {
      PENDING_SQL_MAX: 32_768,
      blankTab: (statement = '') => ({ uid: 'fresh', name: 'Query', statement, vars: {}, pinned: false }),
      isDbKind: () => true,
      isViewMode: (v: unknown) => v === 'grid' || v === 'vertical' || v === 'json',
      normalizeVars: () => ({}),
      orderPinnedFirst: (tabs: unknown[], activeTab: number) => ({ tabs, activeTab }),
    },
  }, { localStorage, sessionStorage });
  const db = { selectedConnId: 'c1', activeTab: 1, activeDb: null, tabs: [] as Record<string, unknown>[], conn: { snapshots: new Map() } };
  return { persist: new DbWorkbenchPersistStore(db), db, store };
}

const plain = (v: unknown) => JSON.parse(JSON.stringify(v ?? null));
const doc = { v: 1, tables: [{ uid: 't1', alias: 'o', x: 300, y: 40 }], edges: [], clauses: { limit: 100 }, db: 'shop', sql: 'SELECT 1' };

test('Visual mode and the builder doc round-trip; a SQL tab stays plain', () => {
  const { persist, db } = setup();
  db.tabs = [
    { uid: 'a', name: 'A', statement: 'SELECT 2', vars: {} },
    { uid: 'b', name: 'B', statement: 'SELECT 1', vars: {}, mode: 'visual', builder: doc },
  ];
  persist.persistTabsNow();
  const r = persist.restoreTabs('c1');
  assert.equal(r.tabs[0].mode, undefined);
  assert.equal(r.tabs[0].builder, null);
  assert.equal(r.tabs[1].mode, 'visual');
  assert.deepEqual(plain(r.tabs[1].builder), doc);
});

test('older payloads (no mode, no builder) and a malformed builder restore as SQL tabs', () => {
  const { persist, store } = setup();
  store.set('otto_db_tabs:c1', JSON.stringify({ tabs: [{ name: 'Old', statement: 'SELECT 3' }, { name: 'Bad', statement: '', mode: 'canvas', builder: { v: 2 } }], activeTab: 0 }));
  const r = persist.restoreTabs('c1');
  assert.equal(r.tabs[0].statement, 'SELECT 3');
  assert.deepEqual([r.tabs[0].mode, r.tabs[0].builder, r.tabs[1].mode, r.tabs[1].builder], [undefined, null, undefined, null]);
});

test('the old Builder view reopens its connection on the active tab in Visual mode, once', () => {
  const { persist, store } = setup();
  store.set('otto_db_tabs:c1', JSON.stringify({ tabs: [{ name: 'A', statement: '' }, { name: 'B', statement: '' }], activeTab: 1 }));
  store.set('otto_db_view:c1', JSON.stringify({ main: 'builder', side: 'saved' }));
  const r = persist.restoreTabs('c1');
  assert.deepEqual(plain(r.tabs.map((t: { mode?: string }) => t.mode ?? 'sql')), ['sql', 'visual']);
  assert.deepEqual(JSON.parse(store.get('otto_db_view:c1') ?? ''), { main: 'query', side: 'saved' });
  assert.deepEqual(plain(persist.restoreView('c1')), { main: 'query', side: 'saved', view: null });
  assert.equal(persist.restoreTabs('c1').tabs[1].mode, undefined); // migrated: not re-applied
});
