import assert from 'node:assert/strict';
import { test } from 'node:test';
import { loadSource } from './sourceHarness.ts';

function preferences(blocked = false) {
  const store = new Map<string, string>();
  const refresh: string[] = [];
  function open(desktop = false, embedded = false) {
    return loadSource(new URL('../src/lib/stores/ui.svelte.ts', import.meta.url), {
      './workspace.svelte': { ws: {
        refreshSessions: () => refresh.push('current'),
        refreshOtherSessions: () => refresh.push('others'),
      } },
      '../desktop': { isEmbedded: embedded },
    }, {
      window: desktop ? { __TAURI_INTERNALS__: {} } : undefined,
      localStorage: {
        getItem: (key: string) => store.get(key) ?? null,
        removeItem: (key: string) => store.delete(key),
        setItem: (key: string, value: string) => {
          if (blocked) throw new Error('Storage full');
          store.set(key, value);
        },
      },
    }, { relative: true });
  }
  return { open, store, refresh };
}

test('session isolation recognizes sessions created in the same document when storage is full', () => {
  const { open, store } = preferences(true);
  const { clientId } = open();
  const stamped = clientId();
  assert.ok(stamped);
  assert.equal(clientId(), stamped);
  store.set('otto_client_id', 'persistent-device');
  assert.equal(clientId(), 'persistent-device');
});

test('resetting Always delete in a settings pane restores the prompt in already open windows', () => {
  const { open, store } = preferences();
  const owner = open().ui;
  owner.setCloseTabPref('delete');
  const session = open().ui;
  assert.equal(session.closeTabPref, 'delete');
  owner.setCloseTabPref('');
  session.reloadAppearance('otto_close_tab_pref');
  assert.equal(session.closeTabPref, '');
  owner.setCloseTabPref('archive');
  session.reloadAppearance('otto_close_tab_pref');
  assert.equal(session.closeTabPref, 'archive');
  store.clear();
  session.reloadAppearance(null);
  assert.equal(session.closeTabPref, '');
});

test('terminal controls in split panes follow changes and reset to their startup defaults on storage clear', () => {
  const { open, store } = preferences();
  const owner = open().ui;
  const terminal = open().ui;
  for (const [key, prop, set] of [
    ['rtl_bidi', 'rtlBidi', 'setRtlBidi'],
    ['toolbar', 'termToolbar', 'setTermToolbar'],
    ['option_as_meta', 'termOptionAsMeta', 'setTermOptionAsMeta'],
    ['screen_reader', 'termScreenReader', 'setTermScreenReader'],
    ['copy_on_select', 'termCopyOnSelect', 'setTermCopyOnSelect'],
  ]) {
    const initial = terminal[prop];
    owner[set](!initial);
    assert.equal(terminal.reloadAppearance('otto_term_' + key), true, key);
    assert.equal(terminal[prop], !initial);
    store.clear();
    terminal.reloadAppearance(null);
    assert.equal(terminal[prop], initial);
  }
});

test('session isolation changes refilter both session lists in other windows without rewriting storage', async () => {
  const { open, store, refresh } = preferences();
  const session = open().ui;
  store.set('otto_session_isolation', '1');
  session.reloadAppearance('otto_session_isolation');
  await new Promise<void>(resolve => setImmediate(resolve));
  assert.equal(session.sessionIsolation, true);
  assert.deepEqual(refresh, ['current', 'others']);
  store.clear();
  session.reloadAppearance(null);
  await new Promise<void>(resolve => setImmediate(resolve));
  assert.equal(session.sessionIsolation, false);
  assert.equal(store.has('otto_session_isolation'), false);
  assert.equal(refresh.length, 4);
});

test('sidebar edits and reset in a second pane cannot be undone by the first pane’s next edit', () => {
  const { open } = preferences();
  const a = open().ui;
  const b = open().ui;
  const changes = ['order', 'hidden', 'favorites', 'groups_collapsed', 'group_order'];
  const reload = () => changes.forEach(key => b.reloadAppearance('otto_sidebar_' + key));
  a.setSidebarOrder(['threads', 'home']);
  a.toggleSidebarHidden('agents');
  a.addSidebarFavorite('rooms');
  a.toggleSidebarGroup('work');
  a.setSidebarGroupOrder(['build', 'work']);
  reload();
  for (const prop of ['sidebarOrder', 'sidebarHidden', 'sidebarFavorites', 'sidebarCollapsedGroups', 'sidebarGroupOrder']) {
    assert.deepEqual([...b[prop]], [...a[prop]]);
  }
  a.resetSidebar();
  reload();
  b.addSidebarFavorite('home');
  assert.deepEqual([...open().ui.sidebarFavorites], ['home']);
});

test('a quota failure during auto-Vertical migration preserves the only saved threshold for next launch', () => {
  const { open, store } = preferences(true);
  store.set('otto_db_auto_vertical_cols', '42');
  assert.equal(open().ui.dbAutoVerticalFor('mysql'), 42);
  assert.equal(open().ui.dbAutoVerticalFor('mysql'), 42);
  const writable = preferences();
  writable.store.set('otto_db_auto_vertical_cols', '31');
  assert.equal(writable.open().ui.dbAutoVerticalFor('mysql'), 31);
  assert.equal(writable.store.has('otto_db_auto_vertical_cols'), false);
  assert.equal(writable.open().ui.dbAutoVerticalFor('redis'), 31);
});

test('auto-Vertical choices made in different panes for different engines both persist', () => {
  const { open, store } = preferences();
  const first = open().ui;
  const second = open().ui;
  first.setDbAutoVertical('mysql', 28);
  second.reloadAppearance('otto_db_auto_vertical_by_engine');
  second.setDbAutoVertical('redis', 17);
  const next = open().ui;
  assert.equal(next.dbAutoVerticalFor('mysql'), 28);
  assert.equal(next.dbAutoVerticalFor('redis'), 17);
  store.clear();
  next.reloadAppearance(null);
  assert.equal(next.dbAutoVerticalFor('redis'), 0);
});

test('the per-device browser choice follows desktop changes and never enables native tabs in embedded panes', () => {
  const { open, store } = preferences();
  const owner = open(true).ui;
  const other = open(true).ui;
  const embedded = open(true, true).ui;
  const web = open().ui;
  owner.setBrowserPanelVersion('v1');
  for (const ui of [other, embedded, web]) ui.reloadAppearance('otto_browser_panel_version');
  assert.deepEqual([other.browserPanelVersion, embedded.browserPanelVersion, web.browserPanelVersion], ['v1', 'v2', 'v2']);
  store.clear();
  other.reloadAppearance(null);
  assert.equal(other.browserPanelVersion, 'v2');
});

test('a terminal font change in another pane preserves local appearance choices when storage is full', () => {
  const { open, store } = preferences(true);
  const ui = open().ui;
  ui.setDirection('rtl');
  ui.setTheme('warm');
  store.set('otto_term_font', '17');
  ui.reloadAppearance('otto_term_font');
  assert.equal(ui.termFontSize, 17);
  assert.equal(ui.direction, 'rtl');
  assert.equal(ui.theme, 'warm');
  store.set('otto_scheme', 'light');
  ui.reloadAppearance('otto_scheme');
  assert.equal(ui.direction, 'rtl');
  assert.equal(ui.scheme, 'light');
});
