import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { deferred } from './sourceHarness.ts';
import { buildCrumbs, getRememberedSftpCwd, isConflictError, joinRemotePath, rememberSftpCwd } from '../src/modules/connections/sftpBrowserHelpers.ts';

function browser(cwd: string) {
  const writes: string[] = [], navigation: string[] = [], messages: string[] = [];
  const prompt = deferred<boolean>();
  const state = componentFunctions(new URL('../src/modules/connections/SftpBrowser.svelte', import.meta.url),
    ['submitPathEdit', 'doUpload', 'newFolder', 'writeReady'], {
      view: { cwd, entries: [{ name: ' report ' }] }, conn: { id: 'ssh', name: 'Host' },
      pathDraft: cwd, pathEditOpen: true, navigateTo: (p: string) => navigation.push(p),
      uploadOpen: true, isProd: false, canWrite: true, auth: { isRoot: true },
      uploadAbort: new AbortController(), targetCurrent: () => true,
      confirmer: { ask: () => prompt.promise, promptText: async () => 'sub' },
      api: { post: async (_: string, b: { path: string }) => writes.push(b.path) },
      joinRemotePath, isConflictError, runOverwriteUpload: async (_: string, path: string) => writes.push(path),
      sftp: { state: () => ({ cwd }), upload: async () => writes.push('implicit'), uploadTo: async (_: string, _p: string, path: string) => writes.push(path) },
      refreshDir: async () => {}, toastError: assert.fail, toasts: { success: (s: string) => messages.push(s), info() {} },
    });
  return { state, writes, navigation, prompt, messages };
}

test('SFTP path bar, breadcrumb and reopened directory address the exact same folder', () => {
  const path = '/files/ folder ';
  const h = browser(path);
  h.state.submitPathEdit();
  rememberSftpCwd('ssh', path);
  assert.deepEqual([h.navigation[0], buildCrumbs(path).at(-1)?.path, getRememberedSftpCwd('ssh')], [path, path, path]);
});

test('SFTP confirmed replacement preserves spaces in both directory and file name', async () => {
  const h = browser('/files ');
  h.prompt.resolve(true);
  await h.state.doUpload('/local/ report ');
  assert.deepEqual(h.writes, ['/files / report ']);
});

test('SFTP folder creation waits for an actual directory and cannot default to root', async () => {
  const h = browser('');
  await h.state.newFolder();
  assert.deepEqual(h.writes, []);
});

test('SFTP overwrite approval expires on a changed profile or browser close', async () => {
  for (const end of ['switch', 'close']) {
    const h = browser('/files');
    const run = h.state.doUpload('/local/ report ');
    if (end === 'switch') h.state.targetCurrent = () => false;
    else h.state.uploadAbort.abort();
    h.prompt.resolve(true);
    await run;
    assert.deepEqual(h.writes, []);
  }
});

test('SFTP closing an overwrite monitor cannot announce a still-running upload as complete', async () => {
  const h = browser('/files');
  h.state.runOverwriteUpload = async () => { h.state.uploadAbort.abort(); };
  h.prompt.resolve(true);
  await h.state.doUpload('/local/ report ');
  assert.deepEqual(h.messages, []);
});

test('SFTP explicit upload and a later conflict retry use the same path', async () => {
  const h = browser('/folder ');
  // The legacy upload branch computes this first target with sftp.childPath.
  h.state.sftp.upload = async (id: string, local: string) =>
    h.state.sftp.uploadTo(id, local, h.state.view.cwd + '/' + local.split('/').at(-1));
  h.state.sftp.uploadTo = async (_id: string, _local: string, path: string) => {
    h.writes.push(path);
    throw { status: 409 };
  };
  h.prompt.resolve(true);
  await h.state.doUpload('/local/new ');
  assert.deepEqual(h.writes, ['/folder /new ', '/folder /new ']);
});

test('SFTP Retry after a failed refresh follows the refreshed cwd', async () => {
  const calls: string[] = [];
  const h = componentFunctions(new URL('../src/modules/connections/SftpBrowser.svelte', import.meta.url),
    ['refreshDir','retryFolder'], {
      view: { cwd: '/current' }, conn: { id: 'ssh' }, lastRequestedPath: '/failed-navigation',
      readGate: { invalidate() {} }, sftp: { refresh: async () => calls.push('/current'), navigate: async (_: string, p: string) => calls.push(p) },
    });
  await h.refreshDir();
  h.retryFolder();
  assert.deepEqual(calls, ['/current','/current']);
});

test('SFTP a download picker cannot transfer from a changed SSH profile', async () => {
  const calls: string[] = [];
  const h = componentFunctions(new URL('../src/modules/connections/SftpBrowser.svelte', import.meta.url),
    ['doDownload'], {
      conn: { id: 'ssh' }, busy: {}, targetCurrent: () => false, uploadAbort: new AbortController(),
      downloadFor: { path: '/home/a', entry: { name: 'a' } }, toasts: { info() {}, success() {} }, humanSize: String,
      sftp: { download: async (id: string) => { calls.push(id); return {}; } },
    });
  await h.doDownload('/local');
  assert.deepEqual(calls, []);
});
