import { test } from 'node:test';
import assert from 'node:assert/strict';
import { loadSource } from './sourceHarness.ts';

test('only the latest activation in the current thread can open the panel', async () => {
  const paths: string[] = [];
  const ws = { activeSessionId: null, activeThreadId: 'thread-1', currentId: 'a' };
  const location = { hash: '#/threads/thread-1' };
  const { activatePathLink } = loadSource(new URL('../src/lib/pathLinks/open.ts', import.meta.url), {
    '../api/client': { baseUrl: () => 'https://otto.test' },
    '../clipboard': {}, '../contextmenu.svelte': {}, '../desktop': {}, '../folderCheck': {}, '../prefetchPlan': {},
    '../stores/openfile.svelte': { openFile: { open: (path: string) => paths.push(path) } },
    '../stores/workspace.svelte': { ws }, '../toast.svelte': {}, '../toastError': {},
    './resolve': loadSource(new URL('../src/lib/pathLinks/resolve.ts', import.meta.url), {}),
  }, { location });
  const open = (path: string) => activatePathLink({ resolvedPath: path }, {});
  await Promise.all([open('/first.ts'), open('/second.ts')]);
  assert.deepEqual(paths, ['/second.ts']);
  const switched = open('/old-workspace.ts');
  ws.activeThreadId = 'thread-2';
  await switched;
  const left = open('/old-route.ts');
  location.hash = '#/usage';
  await left;
  assert.deepEqual(paths, ['/second.ts']);
});
