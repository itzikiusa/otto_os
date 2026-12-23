import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { selectLiveTiles } from '../src/modules/agents/paneMountQueue.ts';

const pane = new URL('../src/modules/agents/SessionView.svelte', import.meta.url);

test('copy transcript uses the session selected before the exporter loads', async () => {
  const copies: string[] = [];
  const s = componentFunctions(pane, ['sessionMenuItems'], {
    sessionId: 'a', session: { title: 'alpha' }, headEl: null, paneTier: () => '', tierAtMost: () => false,
    viewport: {}, view: 'chat', readOnly: true, isAgent: true, showClose: false, canEnd: false, onunpin: null, quiet: false,
    detailItems: () => [], popoutItems: () => [],
  }, { './conversation/exportMarkdown': {
    copySessionTranscriptMarkdown(id: string, opts: { title: string }) { copies.push(id + '/' + opts.title); },
  } });
  s.sessionMenuItems().find((item: { label: string }) => item.label === 'Copy transcript (Markdown)').action();
  s.sessionId = 'b';
  s.session = { title: 'beta' };
  await new Promise(resolve => setImmediate(resolve));
  assert.deepEqual(copies, ['a/alpha']);
});

test('a lazy share dialog requested for one session cannot open on the next', async () => {
  const s = componentFunctions(pane, ['openShare'], {
    sessionId: 'a', shareOpen: false, ShareModal: null, toastError: assert.fail,
  }, { './ShareModal.svelte': { default: {} } });
  const pending = s.openShare();
  s.sessionId = 'b';
  await pending;
  assert.equal(s.shareOpen, false);
  await s.openShare();
  assert.equal(s.shareOpen, true);
});

test('a later access window cannot claim a new code was already sent', async () => {
  class ApiError extends Error { status = 403; }
  const s = componentFunctions(new URL('../src/modules/share/SharePage.svelte', import.meta.url),
    ['requestExtend', 'recheckAccess', 'isCurrent', 'isOtpPending', 'withDeadline'], {
      RECHECK_TIMEOUT_MS: 100,
      sessionId: 'a', token: 'token', generation: 1, viewState: 'otp',
      extendBusy: false, otpBusy: false, extendSent: false, otpReason: 'first', otpInput: '', otpError: null,
      announce() {}, extendShare: async () => {}, ApiError,
      getSharedSession: async () => { throw new ApiError('email-OTP verification'); },
    });
  await s.requestExtend();
  assert.equal(s.extendSent, true);
  s.viewState = 'ok';
  await s.recheckAccess();
  assert.equal(s.otpReason, 'lapsed');
  assert.equal(s.extendSent, false);
});

test('a stalled initial session read leaves the loading state and can be retried', async () => {
  class ApiError extends Error {}
  const s = componentFunctions(new URL('../src/modules/share/SharePage.svelte', import.meta.url),
    ['isCurrent', 'loadSession', 'withDeadline', 'isOlderDaemonWhoamiError', 'isDeadLink', 'shareErrorCause'], {
      sessionId: 'a', token: 'token', generation: 1, viewState: 'loading', session: null,
      extendBusy: false, otpBusy: false, roleState: 'ok', isViewer: true, liveStatus: null,
      loadError: null, loadCause: '', linkDead: false, ApiError, loadErrorText: String,
      WHOAMI_TIMEOUT_MS: 5, RECHECK_TIMEOUT_MS: 5, getShareWhoami: async () => ({ role: 'viewer' }),
      getSharedSession: () => new Promise(() => {}),
    });
  const first = s.loadSession();
  await new Promise(resolve => setTimeout(resolve, 20));
  assert.equal(s.viewState, 'error');
  await first;
  assert.equal(s.linkDead, false);
  s.getSharedSession = async () => ({ id: 'a' });
  await s.loadSession();
  assert.equal(s.viewState, 'ok');
});

test('pin and unpin confirmations describe the patch after the store updates', async () => {
  const notices: string[] = [];
  const s = componentFunctions(pane, ['toggleKeepAlive'], {
    sessionId: 'a', keepAlive: false,
    ws: { async updateSessionMeta(_id: string, patch: { keep_alive: boolean }) { s.keepAlive = patch.keep_alive; } },
    toasts: { info: (title: string) => notices.push(title) }, toastError: assert.fail,
  });
  await s.toggleKeepAlive();
  await s.toggleKeepAlive();
  assert.deepEqual(notices, ['Keep-alive enabled', 'Keep-alive disabled']);
});

function renamePane() {
  const writes: string[] = [];
  let reject!: (e: Error) => void;
  const s = componentFunctions(pane, ['commitRename', 'startRename', 'resetPaneActions'], {
    sessionId: 'a', session: { title: 'alpha' }, readOnly: false, renaming: false, draftTitle: '', renameVersion: 0,
    ws: { renameSession(id: string, title: string) {
      writes.push(id + '/' + title);
      return new Promise<void>((_, no) => { reject = no; });
    } },
    shareOpen: true, roomOpen: false, attachIssueOpen: false, attachProductOpen: false, handoverOpen: false,
    dirsOpen: false, mcpOpen: false, netOpen: false, paneMenuSeq: 3,
    ctxMenu: { seq: 3, open: true, close() { this.open = false; } }, toastError() {},
  });
  s.startRename();
  s.draftTitle = 'first';
  return { s, writes, fail: () => reject(new Error('stale')) };
}

test('a rename failure cannot overwrite a subsequent edit of the same session', async () => {
  const { s, fail } = renamePane();
  const first = s.commitRename();
  s.startRename();
  s.draftTitle = 'second';
  fail();
  await first;
  assert.equal(s.draftTitle, 'second');
});

test('reused pane cancels title edit and open actions before blur can rename the replacement', () => {
  const { s, writes } = renamePane();
  s.sessionId = 'b';
  s.session = { title: 'beta' };
  s.resetPaneActions();
  void s.commitRename();
  assert.deepEqual(writes, []);
  assert.equal(s.shareOpen, false);
  assert.equal(s.ctxMenu.open, false);
  s.ctxMenu.seq++;
  s.ctxMenu.open = true;
  s.resetPaneActions();
  assert.equal(s.ctxMenu.open, true);
});

const sharePage = new URL('../src/modules/share/SharePage.svelte', import.meta.url);
test('a late failed check cannot replace a newer successful access recheck', async () => {
  class ApiError extends Error { status = 403; }
  let reject!: (e: Error) => void;
  const s = componentFunctions(sharePage, ['recheckAccess', 'isCurrent', 'isOtpPending', 'isDeadLink', 'withDeadline'], {
    sessionId: 'a', token: 't', generation: 1, viewState: 'ok', ApiError, termView: null,
    otpReason: 'first', otpInput: '', otpError: null, extendSent: false, RECHECK_TIMEOUT_MS: 5,
    getSharedSession: () => new Promise((_, no) => { reject = no; }),
  });
  const old = s.recheckAccess();
  await new Promise(resolve => setTimeout(resolve, 25));
  s.getSharedSession = async () => ({});
  await s.recheckAccess();
  reject(new ApiError('email-OTP verification'));
  await old;
  assert.equal(s.viewState, 'ok');
});

test('stalled verification and re-send release the OTP controls for manual recovery', async () => {
  const stall = () => new Promise(() => {});
  const s = componentFunctions(sharePage, ['submitOtp', 'requestExtend', 'isCurrent', 'withDeadline'], {
    sessionId: 'a', token: 't', generation: 1, viewState: 'otp', ApiError: class extends Error {},
    otpBusy: false, extendBusy: false, extendSent: false, otpInput: '123456', otpError: null, RECHECK_TIMEOUT_MS: 5,
    verifyShareOtp: stall, extendShare: stall, announce() {},
  });
  for (const request of [s.submitOtp, s.requestExtend]) {
    const pending = request();
    await new Promise(resolve => setTimeout(resolve, 25));
    assert.equal(s.otpBusy || s.extendBusy, false);
    await pending;
    assert.ok(s.otpError);
    assert.equal(s.viewState, 'otp');
  }
  s.extendShare = async () => {};
  await s.requestExtend();
  assert.equal(s.extendSent, true);
});

test('a restored tiled Chat pane forwards passive attach while a direct open remains active', () => {
  const [sessionId] = selectLiveTiles([{ id: 'tile' }], {
    activeId: null, pinned: new Set(['tile']), visible: new Set(), maxLive: 1,
    isThread: () => false, isInactive: () => true,
  });
  assert.equal(sessionId, 'tile');
  const s = componentFunctions(pane, ['chatProps'], {
    sessionId, readOnly: false, resumeOnOpen: false,
  });
  const {resumeOnOpen = true} = s.chatProps('workspace');
  assert.equal(resumeOnOpen, false);
  s.resumeOnOpen = true;
  assert.equal(s.chatProps('workspace').resumeOnOpen, true);
});
