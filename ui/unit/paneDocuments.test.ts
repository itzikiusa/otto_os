import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';
import { matchesPane, paneTarget } from '../src/lib/navigationIntent.ts';
import { SIDE_NS, readGuestMsg } from '../src/lib/sidePane.ts';
import type { Command } from '../src/lib/commands.svelte.ts';

test('paneCommands publishes active document titles and scopes Locate to the live guest', () => {
  const globals = {
    $effect: (f: () => unknown) => f(),
    BroadcastChannel,
    window: { addEventListener() {} },
  };
  const titles = loadSource(new URL('../src/lib/openDocument.svelte.ts', import.meta.url), {
    './pageActive.svelte': { usePageActive: () => () => true },
  }, globals);
  const router = { module: 'vault', parts: ['vault', 'note'] };
  const sidePane = {
    supported: true, active: true, detached: true, status: 'ready', commands: [], visible: true, route: 'ide/project', documentTitle: 'index.test.ts',
    commandTarget: paneTarget('pane', 'me', 'dev', 'ide/project'),
  };
  const cmds = new Map<string, Command[]>();
  let advertised = '';
  const { paneCommands } = loadSource(new URL('../src/shell/paneCommands.svelte.ts', import.meta.url), {
    '../lib/commands.svelte': { registry: { all: [], register: (id: string, list: Command[]) => cmds.set(id, list) } },
    '../lib/sidebar': {}, '../lib/stores/sidePane.svelte': { sidePane }, '../lib/nativePaneMenu': {}, '../lib/nativePane': {},
    '../lib/win': { windowId: 'main' }, '../lib/router.svelte': { router }, '../lib/stores/ui.svelte': { ui: {} },
    '../lib/stores/bar.svelte': { barStore: {} }, '../lib/desktop': { isDesktopApp: true },
    '../lib/navigationIntent': { matchesPane }, '../lib/stores/auth.svelte': { auth: { me: { id: 'me' } } },
    '../lib/stores/workspace.svelte': { ws: { currentId: 'dev', activeSession: { title: 'Repair job' } } },
    '../lib/toast.svelte': {}, '../lib/openDocument.svelte': titles,
    '../modules/ide/store/ideWindowTitle.svelte': { ideWindowTitle: { project: 'My project' } },
    './windowLocations': { windowLocations: ({ title }: { title: string }) => { advertised = title; return { refresh() {} }; } },
  }, globals);
  function register() {
    paneCommands(() => ({ mainMeta: { label: 'Module' }, sideMeta: { label: 'IDE' }, splitModules: [] }));
    return cmds.get('split')?.find(cmd => cmd.id === 'split.locate');
  }
  for (const [module, title] of Object.entries({vault:'Release notes', threads:'Weekly summary', product:'Order search', ide:'panel.ts'})) {
    titles.trackDocument(module, () => title);
    router.module = module;
    assert.equal(register()?.title, 'Locate index.test.ts');
    assert.equal(advertised, title);
  }
  router.module = 'agents';
  sidePane.commandTarget = paneTarget('pane', 'somebody-else', 'dev', 'ide/project');
  assert.equal(register()?.title, 'Locate IDE');
  assert.equal(advertised, 'Repair job');
  const message = {ns:SIDE_NS, type:'commands', list:[], title: 'x'.repeat(257)};
  assert.deepEqual(readGuestMsg(message), {ns:SIDE_NS, type:'commands', list:[]});
});
