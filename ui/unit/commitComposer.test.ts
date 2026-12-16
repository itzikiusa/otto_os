// The WIP commit composer survives navigation: typed text per repo, and a
// requested agent draft that lands while no panel shows the repo is parked,
// not lost. It ends with Cancel or when the WIP ends (lib/wipEnd.ts).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { loadSource } from './sourceHarness.ts';

const git = (name: string) => new URL(`../src/modules/git/${name}`, import.meta.url);

const mapStorage = (store: Map<string, string>) => ({
  getItem: (k: string) => store.get(k) ?? null,
  setItem: (k: string, v: string) => void store.set(k, v),
  removeItem: (k: string) => void store.delete(k),
});

function composer(client: Record<string, unknown> = {}, wipEnd: ((id: string) => void)[] = [], local = new Map<string, string>()) {
  const localStorage = mapStorage(local);
  const sessionStorage = mapStorage(new Map());
  return loadSource(new URL('../src/modules/git/commitComposer.ts', import.meta.url), {
    '../../lib/api/client': client,
    '../../lib/toast.svelte': { toasts: { info() {}, error() {}, success() {}, push() {} } },
    '../../lib/wipEnd': { onWipEnd: (fn: (id: string) => void) => wipEnd.push(fn) },
  }, { sessionStorage, localStorage });
}

test('typed text is kept per repo and cleared when emptied', () => {
  const c = composer();
  c.writeComposer('r1', { subject: 'fix: x', body: 'why', draftedAt: null });
  assert.equal(c.readComposer('r1').subject, 'fix: x');
  assert.equal(c.readComposer('r2').subject, '', 'other repos untouched');
  c.writeComposer('r1', { subject: '', body: '', draftedAt: null });
  assert.equal(c.readComposer('r1').body, '');
});

test('a successful commit retires only its submitted draft, even after the panel unmounts', () => {
  const ends: ((repo: string, committed?: string) => void)[] = [];
  const local = new Map<string, string>();
  const c = composer({}, ends, local);
  const old = { subject: ' fix: x ', body: ' why\n', draftedAt: 123 };
  c.writeComposer('r1', old);
  c.writeComposer('r2', old);
  ends[0]('r1');
  assert.equal(c.readComposer('r1').body, old.body, 'a tab close does not discard edits');
  ends[0]('r1', 'fix: x\n\nwhy');
  assert.equal(local.has('otto_commit_composer:r1'), false);
  assert.equal(composer({}, [], local).readComposer('r1').subject, '');
  assert.equal(c.readComposer('r2').subject, old.subject);
  c.writeComposer('r1', { ...old, body: 'follow up' });
  ends[0]('r1', 'fix: x\n\nwhy');
  assert.equal(c.readComposer('r1').body, 'follow up', 'edits during commit survive');
});

test('the typed text survives a restart (a fresh module and session) and expires after two weeks (G-137)', () => {
  const local = new Map<string, string>();
  composer({}, [], local).writeComposer('r1', { subject: 'wip: lunch', body: 'half', draftedAt: null });
  assert.equal(composer({}, [], local).readComposer('r1').body, 'half', 'restarted Otto reads it back');
  const k = 'otto_commit_composer:r1';
  local.set(k, JSON.stringify({ ...JSON.parse(local.get(k) ?? '{}'), at: Date.now() - 15 * 24 * 3600_000 }));
  assert.equal(composer({}, [], local).readComposer('r1').subject, '', 'a stale draft is dropped');
});

const tick = () => new Promise((r) => setTimeout(r, 5));
const hang = (seen: AbortSignal[]) => (signal: AbortSignal) => (seen.push(signal), new Promise<never>(() => {}));

test('a draft that lands with no panel watching is parked once', async () => {
  const c = composer();
  const reply = { message: 'feat: y', from_staged: true, session_id: 's' };
  const p = c.startDraft('r1', async () => reply);
  assert.equal(c.draftInFlight('r1'), p, 'a remounted panel can resume it');
  await p;
  await tick();
  assert.equal(c.takePendingDraft('r1')?.message, 'feat: y');
  assert.equal(c.takePendingDraft('r1'), null, 'handed out once');
  assert.equal(c.draftInFlight('r1'), null);
});

test('a watched repo gets the reply directly (nothing parked)', async () => {
  const c = composer();
  const stop = c.watchComposer('r1');
  await c.startDraft('r1', async () => ({ message: 'm', from_staged: false }));
  await tick();
  assert.equal(c.takePendingDraft('r1'), null);
  stop();
});

test('closing every panel (a tab switch) keeps a requested draft running', async () => {
  const c = composer();
  const seen: AbortSignal[] = [];
  c.watchComposer('r1')();
  c.startDraft('r1', hang(seen));
  await tick();
  assert.equal(seen[0].aborted, false);
  assert.ok(c.draftInFlight('r1'));
});

test('the end of the WIP (tab closed / commit / nothing left) cancels the running and the parked draft', async () => {
  const ends: ((id: string) => void)[] = [];
  const c = composer({}, ends);
  assert.equal(ends.length, 1, 'the composer listens to onWipEnd');
  const seen: AbortSignal[] = [];
  c.startDraft('r1', hang(seen));
  c.startDraft('r2', hang(seen));
  ends[0]('r1');
  assert.equal(seen[0].aborted, true, 'the request aborts: the daemon stops the agent');
  assert.equal(seen[1].aborted, false, 'another repo is untouched');
  assert.equal(c.draftInFlight('r1'), null);
  await c.startDraft('r3', async () => ({ message: 'old', from_staged: true }));
  await tick();
  ends[0]('r3');
  assert.equal(c.takePendingDraft('r3'), null, 'a parked reply for an ended WIP is dropped');
});

// The owner's rule (0.7.1-rc.4): a draft spends tokens, so it starts only from
// the "Draft with agent" press — and never with nothing included to draft.
test('WipPanel.draftMessage asks the agent once, and only with something included', async () => {
  let started = 0;
  const base = {
    drafting: false, committing: false, repoId: 'r1', subject: '', body: '', streamed: null, draftable: true,
    inStaged: [{ path: 'a.txt' }],
    startDraft: () => (started++, new Promise(() => {})),
    streamCommitDraft: () => {}, draftText: () => {}, followDraft: async () => {},
  };
  for (const off of [{ inStaged: [] }, { draftable: false }, { drafting: true }, { committing: true }]) {
    await componentFunctions(git('WipPanel.svelte'), ['draftMessage'], { ...base, ...off }).draftMessage();
  }
  assert.equal(started, 0, 'nothing included / undraftable / busy sends nothing');
  await componentFunctions(git('WipPanel.svelte'), ['draftMessage'], base).draftMessage();
  assert.equal(started, 1);
});

// 0.5.1: the draft streams — the text so far after each piece, then the draft;
// an error line rejects with its words; an older daemon's plain JSON still works.
test('streamCommitDraft reports the text so far, then resolves with the draft', async () => {
  const lines: unknown[][] = [
    [{ delta: 'feat: a' }, { delta: '\n\n- b' }, { done: { message: 'feat: a\n\n- b', from_staged: true } }],
    [{ delta: 'feat' }, { error: 'Claude: Not logged in' }],
    [{ message: 'plain', from_staged: false }],
  ];
  let call = 0;
  const posted: unknown[] = [];
  const c = composer({
    postNdjsonStream: async (path: string, body: unknown, onLine: (l: unknown) => void) => {
      posted.push([path, body]);
      for (const l of lines[call++]) onLine(l);
    },
  });
  const seen: string[] = [];
  const d = await c.streamCommitDraft('r1', (t: string) => seen.push(t), new AbortController().signal);
  assert.deepEqual(seen, ['feat: a', 'feat: a\n\n- b']);
  assert.equal(d.message, 'feat: a\n\n- b');
  assert.equal(JSON.stringify(posted[0]), JSON.stringify(['/repos/r1/draft-commit-message', { stream: true }]));
  await assert.rejects(c.streamCommitDraft('r1', () => {}, new AbortController().signal), /Not logged in/);
  assert.equal((await c.streamCommitDraft('r1', () => {}, new AbortController().signal)).message, 'plain');
});

test('Undo restores the submitted text after leaving Changes without replacing a newer draft', async () => {
  const c = composer({ api: { get: async () => ({ branch: 'main' }), post: async () => ({ status: {} }) } });
  c.activateComposer('r1', 'main');
  const message = { subject: 'feat: previous', body: 'details', draftedAt: null };
  await c.undoCommit('r1', 'sha1', message, 'main');
  assert.equal(c.readComposer('r1').subject, message.subject);
  assert.equal(c.readComposer('r1').body, 'details');
  c.writeComposer('r1', { ...message, subject: 'next' });
  await c.undoCommit('r1', 'sha2', message, 'main');
  assert.equal(c.readComposer('r1').subject, 'next');
});

test('branches keep separate staged context, copies and commit ownership across restarts', () => {
  const ends: ((id: string, committed?: string, branch?: string) => void)[] = [];
  const local = new Map<string, string>();
  const c = composer({}, ends, local);
  const a = { subject: 'common', body: 'same', draftedAt: null };
  c.activateComposer('r', 'a');
  c.writeComposer('r', a, ['a.txt']);
  assert.equal(c.activateComposer('r', 'b').staged[0], 'a.txt');
  assert.equal(c.readComposer('r').subject, '');
  c.writeComposer('r', a, ['b.txt']);
  assert.equal(c.activateComposer('r', 'a').branch, 'b');
  ends[0]('r', 'common\n\nsame', 'b');
  const reopened = composer({}, [], local);
  reopened.activateComposer('r', 'a');
  assert.equal(reopened.readComposer('r').subject, 'common');
  reopened.activateComposer('r', 'b');
  assert.equal(reopened.readComposer('r').subject, '');
});

test('Undo refuses a different branch even at the same commit, using an uncached checkout', async () => {
  const writes: unknown[] = [];
  const c = composer({ api: {
    get: async (url: string, _: unknown, opts: { noDedupe: boolean }) =>
      ({ branch: url.endsWith('/status?fresh=true') && opts?.noDedupe ? 'other' : 'source' }),
    post: async (_: string, body: unknown) => { writes.push(body); return { status: {} }; },
  } });
  c.activateComposer('r', 'source');
  await assert.rejects(c.undoCommit('r', 'same-sha', { subject: 'previous', body: '', draftedAt: null }, 'source'), /branch/i);
  assert.equal(writes.length, 0);
});

test('Undo finishing after a checkout restores only the originating branch draft', async () => {
  const c = composer({ api: {
    get: async () => ({ branch: 'source' }),
    post: async () => { c.activateComposer('r', 'other'); return { status: { branch: 'source' } }; },
  } });
  c.activateComposer('r', 'source');
  await c.undoCommit('r', 'sha', { subject: 'previous', body: '', draftedAt: null }, 'source');
  assert.equal(c.readComposer('r').subject, '');
  c.activateComposer('r', 'source');
  assert.equal(c.readComposer('r').subject, 'previous');
});
