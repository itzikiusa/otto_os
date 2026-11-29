// The WIP commit composer survives navigation (typed text per repo); an agent
// draft runs only on request, and closing the last panel on its repo cancels it.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { loadSource } from './sourceHarness.ts';

const git = (name: string) => new URL(`../src/modules/git/${name}`, import.meta.url);

function composer(client: Record<string, unknown> = {}) {
  const store = new Map<string, string>();
  const sessionStorage = {
    getItem: (k: string) => store.get(k) ?? null,
    setItem: (k: string, v: string) => void store.set(k, v),
    removeItem: (k: string) => void store.delete(k),
  };
  return loadSource(new URL('../src/modules/git/commitComposer.ts', import.meta.url), { '../../lib/api/client': client }, { sessionStorage });
}

test('typed text is kept per repo and cleared when emptied', () => {
  const c = composer();
  c.writeComposer('r1', { subject: 'fix: x', body: 'why', draftedAt: null });
  assert.equal(c.readComposer('r1').subject, 'fix: x');
  assert.equal(c.readComposer('r2').subject, '', 'other repos untouched');
  c.writeComposer('r1', { subject: '', body: '', draftedAt: null });
  assert.equal(c.readComposer('r1').body, '');
});

const tick = () => new Promise((r) => setTimeout(r, 5));
const hang = (seen: AbortSignal[]) => (signal: AbortSignal) => (seen.push(signal), new Promise<never>(() => {}));

test('closing the last panel on a repo cancels its running draft', async () => {
  const c = composer();
  const seen: AbortSignal[] = [];
  const a = c.watchComposer('r1');
  const b = c.watchComposer('r1');
  c.startDraft('r1', hang(seen));
  a();
  await tick();
  assert.equal(seen[0].aborted, false, 'another panel still shows the repo');
  b();
  await tick();
  assert.equal(seen[0].aborted, true, 'the request aborts: the daemon stops the agent');
  assert.equal(c.draftInFlight('r1'), null);
});

test('a remount in the same turn keeps the draft; another repo is untouched', async () => {
  const c = composer();
  const seen: AbortSignal[] = [];
  const close = c.watchComposer('r1');
  c.watchComposer('r2');
  c.startDraft('r1', hang(seen));
  c.startDraft('r2', hang(seen));
  close();
  const reopened = c.watchComposer('r1');
  await tick();
  assert.equal(seen[0].aborted, false);
  assert.ok(c.draftInFlight('r1'), 'the remounted panel follows it');
  reopened();
  await tick();
  assert.equal(seen[0].aborted, true);
  assert.equal(seen[1].aborted, false, 'r2 still has its panel');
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
