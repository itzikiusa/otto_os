import test from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { fileURLToPath } from 'node:url';
import { commandPageIds, indexBuiltinPages, type BuiltinPlugin } from '../src/plugins/registry.ts';
import { BUILTIN_PAGES } from '../src/plugins/builtins.ts';
import { TELEMETRY_COMPONENTS } from '../src/plugins/telemetry.ts';
import { paneKey } from '../src/lib/sidePane.ts';
import { runtimePluginEntries } from '../src/lib/pluginNavigation.ts';
import {
  availableModules, builtinEnabled, goToEntries, loadReconciledSidebarStorage,
  moduleHome, navIdForModule, routeAllowed, SIDEBAR_LS_KEYS,
} from '../src/lib/sidebar.ts';
import { parseResumePoints, renamedRoute } from '../src/lib/routeKeys.ts';
import { loadSource } from './sourceHarness.ts';

test('registry indexes lazy sibling routes and rejects ambiguous or broken plugins before mount', () => {
  let loaded = 0;
  const load = async () => { loaded++; throw new Error('unexpected load'); };
  const plugin: BuiltinPlugin = {
    id: 'editor', label: 'Editor', icon: 'ide', group: 'build', home: 'files/new', load,
    routes: { files: { label: 'Files', load }, review: { label: 'Review', ownPane: true, load } },
  };
  const pages = indexBuiltinPages([plugin], {});
  assert.equal(loaded, 0);
  assert.equal(pages.get('files')?.owner, plugin);
  assert.equal(pages.get('files')?.pane, 'editor');
  assert.equal(pages.get('review')?.pane, 'review');
  assert.deepEqual([...commandPageIds(pages, new Set(['editor']))], []);
  assert.ok([...pages.values()].every((p) => !p.telemetry && !p.commandPane));
  assert.throws(() => indexBuiltinPages([plugin], { files: plugin }), /Duplicate built-in route/);
  assert.throws(() => indexBuiltinPages([plugin, { ...plugin, id: 'another' }], {}), /Duplicate built-in icon/);
  assert.throws(() => indexBuiltinPages([{ ...plugin, home: 'other' }], {}), /Invalid home/);
  assert.throws(() => indexBuiltinPages([{ ...plugin, id: 'plugin\/outside' }], {}), /Invalid built-in page/);
  assert.throws(() => indexBuiltinPages([{ ...plugin, featureAny: [] }], {}), /Invalid access gate/);
  assert.throws(() => indexBuiltinPages([{ ...plugin, renamedFrom: ['files'] }], {}), /shadows page/);
  assert.throws(() => indexBuiltinPages([{ ...plugin, renamedFrom: ['old', 'old'] }], {}), /Invalid legacy route/);
});

test('Rust consumers match the actual registry with explicit, reviewed allowed ids', () => {
  execFileSync(process.execPath, [fileURLToPath(new URL('../scripts/sync-builtin-pages.mjs', import.meta.url))]);
  // Independently pin the previous public sets. Adding a page to either
  // surface requires an intentional review, even after regenerating Rust.
  const components = `agents api assistant aws brokers browser canvas ci connections containers
    database design factory git history home ide insights kubernetes loops mcp mission-control other
    personal-agents plugin product proof rooms run-with-otto scheduled-tasks settings shell
    skills-eval snip swarm threads usage vault walkthroughs workbench workflows`.split(/\s+/);
  assert.deepEqual([...TELEMETRY_COMPONENTS].sort(), components.sort());
  const panes = `agents api aws browser connections factory git home ide insights kubernetes loops mcp
    product rooms scheduled-tasks settings skills-eval threads usage vault workbench workflows`.split(/\s+/);
  const actual = [...BUILTIN_PAGES].flatMap(([id, page]) => page.commandPane ? [id] : []);
  assert.deepEqual(actual.sort(), panes.sort());
  const allowed = commandPageIds(BUILTIN_PAGES, new Set(availableModules(() => true, []).map((m) => m.id)));
  assert.deepEqual([...allowed].sort(), `agents api aws brokers browser canvas ci connections containers
    database design factory git home ide insights kubernetes mcp personal-agents rooms scheduled-tasks settings
    skills-eval threads usage vault workbench workflows`.split(/\s+/).sort());
  assert.deepEqual([...commandPageIds(BUILTIN_PAGES, new Set())], ['settings']);
});

test('optional Product never shadows Design Hall, canvas or the Voice studio', () => {
  const all = () => true;
  const entries = goToEntries(availableModules(all, []));
  assert.equal(builtinEnabled('product'), false);
  assert.equal(routeAllowed('product/42', all), false);
  assert.equal(entries.some((e) => e.route === 'product'), false);
  assert.equal(entries.find((e) => e.route === 'design')?.title, 'Go to Design Hall');
  assert.equal(moduleHome('design'), 'design/create');
  assert.equal(navIdForModule('canvas'), 'design');
  assert.ok(routeAllowed('design/tts', (f) => f === 'design'));
  assert.equal(routeAllowed('design/tts', (f) => f === 'product'), false);
  assert.equal(renamedRoute('product/design/a/42?version=3'), 'design/a/42?version=3');
  assert.equal(renamedRoute('product/design-plan'), null);
  assert.ok(routeAllowed('product/design/a/42', (f) => f === 'design'));
  assert.equal(paneKey('#/product/design/a/42?version=3'), 'design');
  assert.equal(paneKey('product/design-plan'), 'product');
  assert.equal(paneKey('jenkins/job'), 'ci');
  assert.equal(paneKey('jenkins2/job'), 'jenkins2');
  const old = JSON.stringify({ a: { product: '#/design/a/42' }, b: { product: '#/product/42' } });
  assert.deepEqual([...parseResumePoints(old, 'a')], [['design', '#/design/a/42']]);
  assert.deepEqual([...parseResumePoints(old, 'b')], [['product', '#/product/42']]);
});

test('the old shared sidebar slot migrates once and respects later preference changes', () => {
  const keys = SIDEBAR_LS_KEYS;
  const data = new Map<string, string>([
    [keys.knownModules, '["git","product","ide"]'],
    [keys.order, '["ide","product","git"]'],
    [keys.hidden, '["product"]'],
    [keys.favorites, '["product"]'],
  ]);
  const load = () => loadReconciledSidebarStorage(
    (key) => data.get(key) ?? null, (key) => JSON.parse(data.get(key) ?? '[]'),
    (key, value) => data.set(key, value), [], ['git', 'design', 'ide'],
  );
  assert.deepEqual(load().order, ['ide', 'design', 'product', 'git']);
  assert.deepEqual(load().favorites, ['design', 'product']);
  assert.deepEqual(load().hidden, ['design', 'product']);
  data.set(keys.favorites, '["product"]');
  assert.deepEqual(load().favorites, ['product']);
});

test('preferences cannot grant privileges and cross-window shutdown waits for an active editor', () => {
  const data = new Map<string, string>();
  let storage = (_e: { key: string }) => {};
  const globals = { window: { addEventListener: (_name: string, fn: typeof storage) => { storage = fn; } } };
  const sidebar = loadSource(new URL('../src/lib/sidebar.ts', import.meta.url), {}, {}, { relative: true });
  const store = loadSource(new URL('../src/lib/stores/builtinPlugins.svelte.ts', import.meta.url), {
    'svelte/reactivity': { SvelteMap: Map }, '../sidebar': sidebar,
    '../storage': { lsGet: (k: string) => data.get(k) ?? null, lsSet: (k: string, v: string) => data.set(k, v) },
  }, globals);
  store.installBuiltinPlugins();
  assert.equal(store.setBuiltinEnabled('agents', false), false);
  assert.ok(store.setBuiltinEnabled('product', true));
  assert.ok(sidebar.routeAllowed('product/1', (f: string) => f === 'product'));
  assert.equal(sidebar.routeAllowed('product/1', (f: string) => f === 'design'), false);
  store.trackActivePlugin('product');
  data.set('otto.builtin.product', '0');
  storage({ key: 'otto.builtin.product' });
  assert.ok(sidebar.builtinEnabled('product'));
  store.trackActivePlugin('design');
  assert.equal(sidebar.builtinEnabled('product'), false);
});

test('runtime navigation includes permitted UI plugins only', () => {
  const app = { slug: 'board', name: 'Board', icon: 'box', has_ui: true };
  const entries = runtimePluginEntries([
    app, { ...app, slug: 'blocked' }, { ...app, slug: 'worker', has_ui: false }, { ...app, slug: '../x' },
  ], (slug) => slug !== 'blocked');
  assert.deepEqual(entries, [{ id: 'plugin/board', icon: 'box', label: 'Board' }]);
});
