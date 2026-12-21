import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';

// Fast j/k through pods re-keys the drawer while an exec POST is in flight.
// A session that resolves after its ExecView unmounted must be deleted — else
// the daemon keeps an orphaned `kubectl exec -it` PTY per keypress.
const EXEC = new URL('../src/modules/kubernetes/ExecView.svelte', import.meta.url);

function view() {
  const posted = deferred<{ id: string }>();
  const deleted: string[] = [];
  const state: Record<string, any> = {
    canExec: true, opening: false, isProd: false, error: '', sessionId: null, status: null,
    container: '', clusterId: 'c', ns: 'default', pod: 'p', alive: true,
    ws: { currentId: 'w1' }, execKey: 'user/w1/c', attachedScope: null, NO_WORKSPACE: 'x',
    k8sApi: { exec: () => posted.promise },
    api: { del: async (url: string) => { deleted.push(url); } },
  };
  return { fns: componentFunctions(EXEC, ['open', 'close'], state), posted, deleted };
}

test('an exec session resolved after unmount is deleted, not adopted', async () => {
  const { fns, posted, deleted } = view();
  const opening = fns.open();
  // Unmount: the effect cleanup flips `alive` and runs close() (no id yet).
  fns.alive = false;
  await fns.close();
  assert.deepEqual(deleted, []);
  posted.resolve({ id: 's-late' });
  await opening;
  await new Promise((r) => setTimeout(r, 0));
  assert.deepEqual(deleted, ['/sessions/s-late']);
  assert.equal(fns.sessionId, null);
});

test('a mounted view adopts the session', async () => {
  const { fns, posted, deleted } = view();
  const opening = fns.open();
  posted.resolve({ id: 's1' });
  await opening;
  assert.equal(fns.sessionId, 's1');
  assert.deepEqual(deleted, []);
});

test('autoExec is one-shot: openRow clears it unless the call asks for a shell', () => {
  const src = readFileSync(new URL('../src/modules/kubernetes/ClusterWorkspace.svelte', import.meta.url), 'utf8');
  assert.match(src, /function openRow\(r: K8sRow, tab\?: K8sDrawerTab, exec = false\): void \{\s*autoExec = exec;/);
  // Nothing else turns it on.
  assert.equal(src.match(/autoExec = true/g), null);
});

test('autoExec is consumed once the Terminal acts on it (S16-306)', () => {
  // `s` → shell; Logs → back to Terminal remounts ExecView: the flag must be
  // cleared by then, or a second `kubectl exec` opens without a click.
  const exec = readFileSync(EXEC, 'utf8');
  assert.match(exec, /if \(untrack\(\(\) => autoOpen\)\) \{\s*untrack\(\(\) => \{\s*onautoopened\?\.\(\);\s*void open\(\);/);
  const drawer = readFileSync(new URL('../src/modules/kubernetes/ResourceDrawer.svelte', import.meta.url), 'utf8');
  // The Terminal tab is lazy: the flag travels in its LazyMount props.
  assert.match(drawer, /autoOpen: autoExec, onautoopened: onautoexec/);
  const ws = readFileSync(new URL('../src/modules/kubernetes/ClusterWorkspace.svelte', import.meta.url), 'utf8');
  assert.match(ws, /autoExec,\s*onautoexec:\s*\(\) => \(autoExec = false\)/);
});

test('previous namespace only follows a connected shell in the same account, workspace and cluster', () => {
  const f = componentFunctions(EXEC, ['shellScope', 'rememberNamespace', 'namespaceChange'], {
    auth: { me: { id: 'u1' } }, ws: { currentId: 'w1' }, canExec: true,
    clusterId: 'c', ns: 'dev', execNamespaces: new Map(), sessionId: 'connected',
    execKey: '', attachedScope: '',
  });
  f.execKey = f.shellScope();
  f.attachedScope = JSON.stringify([f.execKey, f.ns]);
  f.rememberNamespace();
  assert.equal(f.namespaceChange(), undefined);
  f.ns = 'prod';
  assert.equal(f.namespaceChange(), 'dev');
  for (const [user, workspace, cluster] of [['u2','w1','c'], ['u1','w2','c'], ['u1','w1','d']]) {
    f.auth.me.id = user;
    f.ws.currentId = workspace;
    f.clusterId = cluster;
    f.execKey = f.shellScope();
    f.rememberNamespace();
    assert.equal(f.namespaceChange(), undefined);
  }
  assert.equal(f.execNamespaces.size, 1);
});
