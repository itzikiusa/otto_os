// The menu-bar popover's Running list (TrayPage.svelte), next to an icon and a
// sidebar that count a session waiting on a person as "needs you".
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { anything, flush, initComponent } from './componentInit.ts';

const never = () => new Promise(() => {});

test('a session that waits on you is not listed as running, though its agents work', () => {
  const { c, destroy } = initComponent('modules/desktop/TrayPage.svelte', {
    imports: {
      'lib/stores/workspace.svelte': { SCRATCH_WORKSPACE_ID: 'scratch', visibleOnThisDevice: () => true, isForeground: () => true, hiddenFromAgents: () => false },
      'lib/desktop': { bar: anything(), tray: anything(), shortcuts: { list: () => new Promise(() => {}) }, isDesktopApp: false, onDesktopEvent: async () => () => {}, openInOtto() {}, useGlassWindow() {} },
      'modules/desktop/daemonState': { daemonSupervisor: { onState: never, status: never, get: never }, offlineDetail: () => '', supervisorErrorText: String },
      'lib/api/client': { api: { get: () => new Promise(() => {}) }, isAbortError: () => false },
    },
    globals: { document: anything(), window: anything() },
    expose: ['working', 'running'],
  });
  const row = (id: string, over: Record<string, unknown> = {}) => ({ id, title: id, workspace_id: 'w1', status: 'working', archived: false, ...over });
  c.working = [
    row('works', { waiting: null, prompt_waiting: false }),
    row('older daemon'),
    row('asks', { waiting: { kind: 'question', text: 'Which one?' } }),
    row('approval', { waiting: { kind: 'approval', text: null }, prompt_waiting: true }),
  ];
  flush();
  assert.deepEqual(c.running.map((r: { id: string }) => r.id), ['works', 'older daemon']);
  destroy();
});
