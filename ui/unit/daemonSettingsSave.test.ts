// Exercise the production async save boundary; DOM rendering is covered by E2E.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createContext, runInContext } from 'node:vm';
import ts from 'typescript';
import { previewIdlePolicyChange } from '../src/lib/idlePolicyPreview.ts';
import { isForeground } from '../src/lib/stores/sessionBuckets.ts';
import { deferred } from './sourceHarness.ts';
import * as sandboxExemptHelpers from '../src/modules/settings/sandboxExempt.ts';
import { machineBody, machineFormFrom } from '../src/modules/settings/machineSettings.ts';

const source = readFileSync(new URL('../src/modules/settings/Daemon.svelte', import.meta.url), 'utf8')
  .split('<script lang="ts">')[1].split('</script>')[0];
const ast = ts.createSourceFile('Daemon.ts', source, ts.ScriptTarget.Latest, true);
const functions = ['save', 'commitSave', 'openIdlePolicyPreview', 'confirmIdlePolicyPreview', 'toTabCandidate'];
const save = functions.map(name => {
  const node = ast.statements.find(s => ts.isFunctionDeclaration(s) && s.name?.text === name);
  assert.ok(node, name);
  return node.getText(ast);
}).join('\n');
const script = ts.transpileModule(save, { compilerOptions: { target: ts.ScriptTarget.ES2022 } }).outputText;
const preview = {
  destroyed: false, confirming: false, idlePreviewOpen: false, idlePreviewLoading: false,
  idlePreviewError: '', idlePreviewCommitAfter: false, idlePreviewTabs: [], loadErrorText: String,
  isForeground, termSessionP5: { stayAwake: () => ({ mode: 'off' }) },
};

test('edits made during a daemon settings save remain unsaved', async () => {
  const response = deferred<Record<string, unknown>>();
  let sent: any;
  let puts = 0;
  let metaReread = false;
  let postureReread = false;
  const context = createContext({
    ...preview,
    dirty: true, portError: '', formError: '', listenerDirty: true, sandboxDirty: true, sessionsDirty: true,
    enabled: true, port: 7701, savedListener: { enabled: true, port: 7700 },
    sandboxEnabled: true, sandboxNetwork: 'loopback', sandboxRest: {}, sandboxStored: {}, sandboxExempt: [],
    ...sandboxExemptHelpers, savedSandbox: { enabled: false, network: 'full' },
    persistEnabled: false, manualGrace: 3600, archiveDays: 14,
    savedSessions: { persist: true, manualGrace: 86400, archiveDays: 0 },
    saving: false, allSettings: {}, auth: { meta: {}, refreshMeta: async () => { metaReread = true; return true; } },
    daemonStatus: { refreshPosture: () => { postureReread = true; } },
    machineDirty: false, machine: machineFormFrom({}), savedMachine: machineFormFrom({}), machineBody,
    machineStatus: { refresh() {} },
    canRestartDaemon: false, restartDaemonNow: async () => false,
    idleSuspend: {}, policyFromSettings: (v: unknown) => v,
    api: { get: async (url: string) => {
      assert.equal(url, '/sessions?archived=false');
      return [
        { id: 'manual', kind: 'agent', status: 'idle', meta: { source: 'personal_agent' } },
        { id: 'task', kind: 'agent', status: 'idle', meta: { work: { origin: 'scheduled' } } },
        { id: 'shell', kind: 'shell' }, { id: 'stopped', kind: 'agent', live: false },
      ];
    }, put: async (_: string, body: unknown) => { puts++; sent = body; return response.promise; } },
    toasts: { success() {} }, toastError: (_: string, error: unknown) => { throw error; },
  });
  runInContext(script, context);
  await runInContext('save()', context);
  assert.equal(puts, 0);
  assert.equal(context.idlePreviewOpen, true);
  assert.equal(context.idlePreviewTabs.length, 2);
  assert.equal(context.idlePreviewTabs[0].userStarted, true);
  assert.equal(context.idlePreviewTabs[1].userStarted, false);
  const pending = runInContext('confirmIdlePolicyPreview({ manualGraceSecs: 3600 })', context);
  assert.equal(puts, 1);
  context.port = 7702;
  context.sandboxNetwork = 'none';
  context.manualGrace = 7200;
  context.archiveDays = 30;
  response.resolve(sent);
  await pending;
  assert.equal(sent.session_auto_archive_days, 14);
  assert.equal(context.savedSessions.archiveDays, 14);
  assert.notEqual(context.archiveDays, context.savedSessions.archiveDays);
  // The status bar must not claim a bound listener on Save: the page
  // re-reads /meta + the posture instead of writing auth.meta optimistically.
  assert.equal(context.auth.meta.network_listener, undefined);
  assert.ok(metaReread && postureReread);
  assert.equal(sent.network_listener.port, 7701);
  assert.equal(context.savedListener.port, 7701);
  assert.equal(context.savedSandbox.network, 'loopback');
  assert.equal(context.savedSessions.manualGrace, 3600);
  assert.notEqual(context.port, context.savedListener.port);
  assert.notEqual(context.sandboxNetwork, context.savedSandbox.network);
  assert.notEqual(context.manualGrace, context.savedSessions.manualGrace);
});

test('machine resource settings ride the same Save, only the changed keys', async () => {
  let sent: any;
  let statusReread = false;
  const notes: string[] = [];
  const saved = machineFormFrom({});
  const context = createContext({
    ...preview,
    dirty: true, formError: '', listenerDirty: false, sandboxDirty: false, sessionsDirty: false,
    enabled: false, port: 7700, savedListener: { enabled: false, port: 7700 },
    sandboxEnabled: false, sandboxNetwork: 'full', sandboxStored: {}, sandboxExempt: [], ...sandboxExemptHelpers,
    savedSandbox: { enabled: false, network: 'full', exempt: [] },
    persistEnabled: true, manualGrace: 86400, archiveDays: 0,
    savedSessions: { persist: true, manualGrace: 86400, archiveDays: 0 },
    machineDirty: true, machine: { ...saved, maxLive: 3, buildMode: 'off' }, savedMachine: saved, machineBody,
    machineStatus: { refresh() { statusReread = true; } },
    saving: false, allSettings: {}, auth: { meta: {}, refreshMeta: async () => true },
    daemonStatus: { refreshPosture() {} }, canRestartDaemon: false, restartDaemonNow: async () => false,
    idleSuspend: {}, policyFromSettings: (v: unknown) => v,
    api: { put: async (_: string, body: unknown) => { sent = body; return body; } },
    toasts: { success: (_: string, text: string) => { notes.push(text); } },
  });
  runInContext(script, context);
  await runInContext('save()', context);
  assert.deepEqual(JSON.parse(JSON.stringify(sent)), { agent_background_max_live: 3, agent_build_parallelism: 'off' });
  assert.equal(context.savedMachine.maxLive, 3);
  assert.ok(statusReread, 'the live line re-reads the new limits');
  assert.match(notes[0], /next background agent/);
});

test('an unavailable session list never becomes an empty idle preview or saves the policy', async () => {
  let puts = 0;
  const context = createContext({
    ...preview, dirty: true, formError: '', saving: false, sessionsDirty: true,
    manualGrace: 3600, savedSessions: { manualGrace: 86400 },
    api: { get: async () => { throw Error('Unavailable'); }, put: async () => { puts++; } },
  });
  runInContext(script, context);
  await runInContext('save()', context);
  assert.match(context.idlePreviewError, /Unavailable/);
  assert.equal(context.idlePreviewLoading, false);
  assert.equal(context.idlePreviewOpen, false);
  assert.equal(puts, 0);
});

test('the preview protects watched sessions and leaves unchanged background grace alone', () => {
  const now = 1_000_000;
  const tab = { sessionId: 'manual', status: 'idle' as const, name: 'Session', lastActiveAtMs: 0 };
  const plan = previewIdlePolicyChange(
    [
      { ...tab, userStarted: true, watching: true },
      { ...tab, sessionId: 'background', userStarted: false },
    ],
    { manualGraceSecs: 3600, engineGraceSecs: 300 },
    { manualGraceSecs: 600, engineGraceSecs: 300 },
    now,
  );
  assert.equal(plan.protectedCount, 1);
  assert.equal(plan.unaffectedCount, 1);
  assert.equal(plan.immediateSuspendCount, 0);
});
