import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { transferTarget, closeSummary } from '../src/modules/connections/sftpReview.ts';
import { deferred } from './sourceHarness.ts';
import { buildCrumbs, getRememberedSftpCwd, joinRemotePath, rememberSftpCwd } from '../src/modules/connections/sftpBrowserHelpers.ts';

function browser(cwd: string) {
  const writes: string[] = [], navigation: string[] = [], messages: string[] = [];
  const prompt = deferred<boolean>();
  const state = componentFunctions(new URL('../src/modules/connections/SftpBrowser.svelte', import.meta.url),
    ['submitPathEdit', 'doUpload', 'submitQueue', 'beforeClose', 'newFolder', 'writeReady'], {
      view: { cwd, entries: [{ name: ' report ' }] }, conn: { id: 'ssh', name: 'Host' },
      pathDraft: cwd, pathEditOpen: true, navigateTo: (p: string) => navigation.push(p),
      uploadOpen: true, isProd: false, canWrite: true, auth: { isRoot: true },
      limit: undefined, closing: undefined, closeSummary, pending: [], transferTarget, queue: [], sending: false, folder: false, review: null,
      confirmProd: () => prompt.promise,
      uploadAbort: new AbortController(), targetCurrent: () => true,
      confirmer: { ask: () => prompt.promise, promptText: async () => 'sub' },
      api: { post: async (_: string, b: { path: string }) => writes.push(b.path) },
      joinRemotePath,
      sftp: { state: () => ({ cwd }), transfer: async (_: string, req: { remote_path: string }) => writes.push(req.remote_path) },
      refreshDir: async () => {}, toastError: assert.fail, toasts: { success: (s: string) => messages.push(s), info() {} },
    });
  async function approve(local: string) {
    state.doUpload(local);
    return state.submitQueue([{ local_path: local, remote_path: joinRemotePath(state.review.remote, local.split('/').pop()!), remote: {} }], false);
  }
  return { state, writes, navigation, prompt, messages, approve };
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
  await h.approve('/local/ report ');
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
    h.state.isProd = true;
    h.state.conn.params = { host: 'fixture' };
    const run = h.approve('/local/ report ');
    if (end === 'switch') h.state.targetCurrent = () => false;
    else h.state.uploadAbort.abort();
    h.prompt.resolve(true);
    await run;
    assert.deepEqual(h.writes, []);
  }
});

test('SFTP closing an overwrite monitor cannot announce a still-running upload as complete', async () => {
  const h = browser('/files');
  h.state.sftp.transfer = async () => { h.state.uploadAbort.abort(); };
  h.prompt.resolve(true);
  await h.approve('/local/ report ');
  assert.deepEqual(h.messages, []);
});

test('SFTP reviewed upload retains its destination on navigation and never auto-retries a conflict', async () => {
  const h = browser('/folder ');
  h.state.doUpload('/local/new ');
  assert.deepEqual(h.writes, []);
  h.state.view.cwd = '/another';
  h.state.sftp.transfer = async (_id: string, req: { remote_path: string }) => {
    h.writes.push(req.remote_path);
    throw { status: 409 };
  };
  h.state.toastError = () => {};
  await h.state.submitQueue([{local_path: '/local/new ', remote_path: h.state.review.remote + '/new '}], false);
  assert.deepEqual(h.writes, ['/folder /new ']);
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

test('closing during a transfer holds queued writes until the person decides', async () => {
  for (const confirmClose of [true, false]) {
    const h = browser('/releases');
    const copy = deferred<void>();
    h.state.sftp.transfer = async (_: string, req: {remote_path: string}) => {
      h.writes.push(req.remote_path);
      await copy.promise;
    };
    h.state.doUpload('/local');
    const run = h.state.submitQueue(['first', 'second'].map(name => ({
      local_path: '/local/' + name, remote_path: '/releases/' + name,
    })), false);
    const close = h.state.beforeClose();
    copy.resolve();
    await new Promise(resolve => setImmediate(resolve));
    assert.deepEqual(h.writes, ['/releases/first']);
    h.prompt.resolve(confirmClose);
    assert.equal(await close, confirmClose);
    await run;
    assert.equal(h.writes.length, confirmClose ? 1 : 2);
  }
});
