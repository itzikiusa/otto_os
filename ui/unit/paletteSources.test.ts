// architecture-2-05: the shell's palette sources left App.svelte. The repo
// commands are a pure builder; App keeps no feature palette source of its own.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { repoCommands } from '../src/shell/paletteSources/repos.ts';
import { RIGHT_TABS } from '../src/lib/rightTabs.ts';
import { workspaceLooks } from '../src/lib/workspaceLooks.ts';
import { lookDescriptions } from '../src/lib/workspaceLookDescriptions.ts';
import { loadSource } from './sourceHarness.ts';

test('one "Open repository" command per repo, routed to its git page', () => {
  const went: string[] = [];
  const cmds = repoCommands([{ id: 'r1', name: 'otto', path: '/src/otto' } as never], (r) => went.push(r));
  assert.equal(cmds.length, 1);
  assert.equal(cmds[0].id, 'repo.r1');
  assert.equal(cmds[0].title, 'Open repository otto');
  assert.match(cmds[0].keywords ?? '', /\/src\/otto/);
  cmds[0].run();
  assert.deepEqual(went, ['git/r1']);
});

test('App.svelte installs the sources once from onMount instead of registering them itself', () => {
  const app = readFileSync(new URL('../src/shell/App.svelte', import.meta.url), 'utf8');
  for (const owner of ['core', 'nav', 'favorites', 'settings', 'guides', 'workspaces', 'sessions', 'repos', 'connections']) {
    assert.doesNotMatch(app, new RegExp(`registry\\.register\\(\\s*'${owner}'`), `${owner} belongs in shell/paletteSources.svelte.ts`);
  }
  assert.match(app, /onMount\(\(\) =>\s*installShell\(/);
  const sources = readFileSync(new URL('../src/shell/paletteSources.svelte.ts', import.meta.url), 'utf8');
  assert.match(sources, /loadConnectionCommands\(wsId\)/, 'connections come from modules/connections/paletteCommands.ts');
});

test('the core verbs load after the first paint, keep their place and are tried again on ⌘K', () => {
  const sources = readFileSync(new URL('../src/shell/paletteSources.svelte.ts', import.meta.url), 'utf8');
  assert.doesNotMatch(sources, /from '\.\/paletteSources\/core'/, 'the shell never imports them statically');
  assert.match(sources, /void registry\.wanted;\s*if \(!untrack\(\(\) => coreCommands\)\) void import\('\.\/paletteSources\/core'\)/);
  // An empty query lists rows in registration order: the slot comes first.
  assert.ok(sources.indexOf("registry.register('core', [])") < sources.indexOf("registry.register('keep-awake'"));
});

test('every core verb is in the lazy set, by role and window', () => {
  const ids = (edit: boolean, desktop: boolean): string[] => {
    const none = new Proxy({}, { get: () => () => {} });
    const { coreCommands } = loadSource(new URL('../src/shell/paletteSources/core.ts', import.meta.url), {
      '../../lib/workspaceLookDescriptions': { lookDescriptions },
      '../../lib/workspaceLooks': { workspaceLooks },
      '../../lib/slackSend.svelte': { slackSend: none },
      '../../lib/sidebar': { moduleLabel: (m: string) => m },
      '../../lib/router.svelte': { router: none },
      '../../lib/stores/ui.svelte': { ui: none, isDesktopApp: desktop },
      '../../lib/rightTabs': { RIGHT_TABS, SIDE_PANEL: 'Side panel' },
      '../../lib/stores/rightPanel.svelte': { rightPanel: none },
      '../../lib/desktop': { openPopout: () => {}, currentRoute: () => '' },
      '../../lib/stores/workspace.svelte': { ws: none },
      '../../lib/stores/auth.svelte': { auth: { can: (_f: string, level: string) => level === 'view' || edit, logout: () => {} } },
      '../../lib/toast.svelte': { toasts: none },
      '../../lib/toastError': { toastError: () => {} },
      '../../lib/snip': { startSnip: () => {} },
      '../triage.svelte': { triage: none },
      '../../lib/stores/viewport.svelte': { viewport: {} },
    });
    return coreCommands({ moduleName: () => 'agents', openShortcuts: () => {}, updateAllCLIs: async () => {} }).map((c: { id: string }) => c.id);
  };
  const fixed = [
    'new-session', 'new-session-scratch', 'ask-otto', 'triage', 'broadcast', 'close-tab', 'reopen-tab', 'next-session', 'prev-session',
    'split-v', 'split-h', 'scratch-mockups', 'new-workspace', 'slack-send', 'update-clis', 'go-settings', 'go-back', 'go-forward',
    'toggle-rail', 'toggle-right', 'scheme-auto', 'scheme-light', 'scheme-dark', 'theme-native', 'theme-pro-dark', 'theme-warm', 'shortcuts', 'logout',
  ].map((id) => `core.${id}`);
  const looks = workspaceLooks.map((l) => `look.${l.id}`);
  const all = ids(true, true);
  for (const id of [...fixed, ...looks, 'core.new-scratch', 'core.snip', 'core.open-in-window', 'core.git-panel', 'core.notes']) assert.ok(all.includes(id), id);
  assert.equal(all.length, fixed.length + looks.length + RIGHT_TABS.length + 3);
  assert.equal(new Set(all).size, all.length, 'no id twice');
  assert.equal(all[0], 'core.new-session');
  const viewer = ids(false, false);
  for (const id of ['core.new-scratch', 'core.snip', 'core.open-in-window']) assert.ok(!viewer.includes(id), id);
});

test('the saved-connection names, the Connections page and the workbench each own their commands', () => {
  // One owner is one slot: two screens sharing it replace each other's set.
  const owner = (file: string, register: RegExp): string => {
    const found = register.exec(readFileSync(new URL(file, import.meta.url), 'utf8'))?.[1];
    assert.ok(found, `${file} registers its connection commands`);
    return found;
  };
  const owners = [
    owner('../src/shell/paletteSources.svelte.ts', /loadConnectionCommands\(wsId\)[\s\S]*?registry\.register\('([^']+)'/),
    owner('../src/modules/connections/ConnectionsPage.svelte', /registry\.register\('([^']+)', \[\s*\{ id: 'conn\.new'/),
    owner('../src/modules/database/DatabasePage.svelte', /registry\.register\('([^']+)', \[\s*\{ id: 'conn\.list'/),
  ];
  assert.equal(new Set(owners).size, 3, `shared owner: ${owners.join(', ')}`);
});
