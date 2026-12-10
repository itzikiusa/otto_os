// The Services list's link from a row to its debug session: a detected (`auto:`) configuration
// is debugged as an ad-hoc launch whose session carries no config id, so the link is kept
// here and must survive a reload.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { loadSource } from './sourceHarness.ts';

function setup(m: Map<string, string>) {
  const ide = {
    debugSessions: [] as { id: string }[],
    debugState: { stopping: [] as string[] },
    debugHub: { items: [] as { id: string; config_id: string | null; state: string }[] },
    startDebug: async () => undefined,
  };
  const mod = loadSource(new URL('../src/modules/ide/services/ideServiceDebug.ts', import.meta.url), {
    '../ideStore.svelte': { ide },
    '../../../lib/storage': { lsGet: (k: string) => m.get(k) ?? null, lsSet: (k: string, v: string) => void m.set(k, v) },
  });
  return { mod, ide };
}

test('a detected configuration being debugged keeps its row after a reload', async () => {
  const storage = new Map<string, string>();
  const first = setup(storage);
  await first.mod.debugService('auto:gateway:go_run:root');
  first.ide.debugHub.items = [{ id: 'dbg_1', config_id: null, state: 'running' }];
  assert.equal(first.mod.serviceDebugSessions()[0].configId, 'auto:gateway:go_run:root');

  // A reload: a fresh module re-attaches the same live session.
  const again = setup(storage);
  again.ide.debugHub.items = [{ id: 'dbg_1', config_id: null, state: 'paused' }];
  assert.equal(again.mod.serviceDebugSessions()[0].configId, 'auto:gateway:go_run:root');
});
