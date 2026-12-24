// The API page's variables and request keys: what a {{variable}} says about
// itself, where a missing value is saved, and which editor owns ⌘↵ / ⌘S.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { shortValue, sourceLabel, variableHint } from '../src/modules/api/variableText.ts';

const src = (path: string) => new URL('../src/modules/api/' + path, import.meta.url);
const staging = { name: 'Staging' };
const v = (kind: string, value?: string): any => ({ name: 'base_url', kind, value });

test('a variable says its value and where it comes from', () => {
  assert.equal(variableHint(v('env', 'https://staging.example.com'), staging), 'https://staging.example.com, from Staging');
  assert.equal(variableHint(v('session', 'x'), staging), 'x, set for this session');
  assert.equal(variableHint(v('env', ''), staging), '(empty), from Staging');
  assert.match(variableHint(v('missing'), staging), /base_url has no value/);
  assert.equal(shortValue(v('missing')), '(not set)');
  assert.equal(shortValue(v('env', 'a'.repeat(60))), 'a'.repeat(44) + '…');
  assert.match(sourceLabel(v('env', 'x'), staging), /Staging/);
});

test('a secret never shows its value', () => {
  const secret = v('secret', 'hunter2');
  for (const text of [variableHint(secret, staging), variableHint(secret, null), shortValue(secret), sourceLabel(secret, staging)]) {
    assert.doesNotMatch(text, /hunter2/);
  }
});

function actions(saved: unknown = { id: 'e' }) {
  const calls: unknown[] = [];
  const { setMissingValue } = loadSource(src('variableActions.ts'), {
    '../../lib/stores/apiClient.svelte': { apiClient: {
      setRuntimeVar: (name: string, value: string) => calls.push(['session', name, value]),
      saveEnvironment: async (body: unknown, id: string) => { calls.push([id, body]); return saved; },
    } },
    '../../lib/confirm.svelte': {}, '../../lib/toast.svelte': {}, './copyApiText': {}, './variableText': {},
  });
  return { setMissingValue, calls };
}
const env = { id: 'e', name: 'Staging', variables: { base_url: 'https://a.test' } };

test('a missing value goes into the active environment and keeps its other variables', async () => {
  const { setMissingValue, calls } = actions();
  assert.equal(await setMissingValue('invoice_id', '42', env, true), true);
  assert.deepEqual(JSON.parse(JSON.stringify(calls)), [['e', { name: 'Staging', variables: { base_url: 'https://a.test', invoice_id: '42' } }]]);
  assert.deepEqual(env.variables, { base_url: 'https://a.test' });
});

test('without an environment, or as a viewer, a missing value is for this session only', async () => {
  const { setMissingValue, calls } = actions();
  await setMissingValue('invoice_id', '42', null, true);
  await setMissingValue('invoice_id', '43', env, false);
  assert.deepEqual(JSON.parse(JSON.stringify(calls)), [['session', 'invoice_id', '42'], ['session', 'invoice_id', '43']]);
});

test('a failed environment save reports false, so the typed value stays', async () => {
  const { setMissingValue } = actions(null);
  assert.equal(await setMissingValue('invoice_id', '42', env, true), false);
});

function renamer(answer: string | null) {
  let persisted = 0;
  const apiClient: any = { tabs: [{ tabId: 'a', name: 'Get order' }, { tabId: 'b', name: 'Other' }], tabSet: { persist: () => { persisted += 1; } } };
  const { renameOpenRequest } = loadSource(src('requestActions.ts'), {
    '../../lib/stores/apiClient.svelte': { apiClient }, '../../lib/api/apiVars': {}, '../../lib/api/apiSecretShapes': {}, '../../lib/stores/apiClient/savedAccess.svelte': { savedAccess: { whole: async () => null } }, '../../lib/toastError': {},
    '../../lib/confirm.svelte': { confirmer: { promptText: async () => answer } }, '../../lib/toast.svelte': {}, '../../lib/clipboard': {},
  });
  return { renameOpenRequest, names: () => apiClient.tabs.map((t: any) => t.name).join(), persisted: () => persisted };
}

test('renaming an open request changes that tab alone and is remembered', async () => {
  const r = renamer('Get invoice');
  await r.renameOpenRequest('a');
  assert.equal(r.names(), 'Get invoice,Other');
  assert.equal(r.persisted(), 1);
});

test('a cancelled, empty or unchanged rename, or a closed tab, changes nothing', async () => {
  for (const [answer, id] of [[null, 'a'], ['', 'a'], ['Get order', 'a'], ['New', 'gone']] as const) {
    const r = renamer(answer);
    await r.renameOpenRequest(id);
    assert.equal(r.names(), 'Get order,Other');
    assert.equal(r.persisted(), 0);
  }
});

/** A focused element inside `inside`, in an editor whose page is `.api-root`. */
function keys(inside: string | null, overlayOpen = false) {
  const body = { closest: () => null };
  const active = inside === null ? body : { closest: (sel: string) => (sel.split(', ').includes(inside) ? {} : null) };
  const scope = { contains: () => true };
  const { ownsRequestKey } = loadSource(src('requestKeys.ts'), { '../../lib/stores/ui.svelte': { ui: { overlayOpen } } }, { document: { body, activeElement: active } });
  const root = { closest: () => scope };
  return (e: object = {}, compact = false) => ownsRequestKey({ metaKey: true, key: 's', ...e }, 's', root, compact);
}

test('⌘S belongs to the editor: also from Save and ⋯ in the tab strip, not from the list or an overlay', () => {
  assert.equal(keys('.urlbar')(), true);
  assert.equal(keys('.req-end')(), true);
  assert.equal(keys(null)(), true);
  assert.equal(keys(null)({}, true), false); // the docked panel needs focus
  for (const elsewhere of ['.side-pane', '.req-tabs', '.page-header-bar']) assert.equal(keys(elsewhere)(), false, elsewhere);
  assert.equal(keys('.urlbar', true)(), false);
  for (const other of [{ shiftKey: true }, { altKey: true }, { metaKey: false }, { repeat: true }, { key: 'x' }]) assert.equal(keys('.urlbar')(other), false);
});
