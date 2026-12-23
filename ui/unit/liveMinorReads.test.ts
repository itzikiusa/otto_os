// Background re-reads that must not disturb what is on screen: design signals
// and memory, the sounds in Create, and a skill file with CRLF line endings.
import assert from 'node:assert/strict';
import test from 'node:test';
import { flush, initComponent, loadRunes, reactive, settle } from './componentInit.ts';
import { deferred } from './sourceHarness.ts';

const ids = (rows: { id: string }[]) => rows.map((r) => r.id);
const signals = (from: number, n: number) => Array.from({ length: n }, (_v, i) => ({ id: `s${from - i}` }));

function log(get: (url: string) => unknown) {
  const { SignalLog } = loadRunes('modules/design-hall/signalLog.svelte', {
    imports: { 'lib/api/client': { api: { get: async (url: string) => get(url) } }, 'lib/loadError': { loadErrorText: String }, 'lib/api/design': { qs: (p: { offset?: number }) => `?offset=${p.offset ?? 0}` } },
    real: ['lib/heldRow', 'lib/quietRead'],
  });
  return new SignalLog(() => 'ws');
}

test('new design signals join the log without dropping the older pages', async () => {
  let newest = 250;
  const l = log((url) => signals(newest - Number(url.split('=')[1]), 100));
  await l.load();
  await l.load(true);
  assert.equal(l.rows.length, 200);
  newest = 252;
  const reading = l.reread();
  assert.equal(l.loading, false, 'a background read shows no loading state');
  await reading;
  assert.equal(l.rows.length, 202);
  assert.deepEqual(ids(l.rows).slice(0, 3), ['s252', 's251', 's250']);
  assert.equal(new Set(ids(l.rows)).size, 202);
  assert.equal(l.hasMore, true);
});

test('a short log is replaced whole, so a removed signal goes', async () => {
  let rows = signals(5, 5);
  const l = log(() => rows);
  await l.load();
  rows = signals(6, 6).filter((s) => s.id !== 's3');
  await l.reread();
  assert.deepEqual(ids(l.rows), ['s6', 's5', 's4', 's2', 's1']);
  assert.equal(l.hasMore, false);
});

test('a failed background read of the signals keeps them and raises no error', async () => {
  let fail = false;
  const l = log(() => { if (fail) throw new Error('offline'); return signals(5, 5); });
  await l.load();
  fail = true;
  await l.reread();
  assert.equal(l.error, null);
  assert.equal(l.rows.length, 5);
});

test('"Load older" finishes while a background read waits for it', async () => {
  const older = deferred<unknown>();
  const l = log((url) => (url.endsWith('=0') ? signals(200, 100) : older.promise));
  await l.load();
  const more = l.load(true);
  const quiet = l.reread();
  older.resolve(signals(100, 100));
  await more; await quiet;
  assert.equal(l.rows.length, 200);
  assert.equal(l.loading, false);
});

test('the team rules page: a failed background read keeps rules and memory, without an error', async () => {
  let fail = false;
  const answer = (v: unknown) => async () => { if (fail) throw new Error('offline'); return v; };
  const { c, destroy } = initComponent('modules/design-hall/LearnedPage.svelte', {
    props: { tab: 'memory' },
    imports: {
      'lib/stores/workspace.svelte': { ws: { currentId: 'ws' } },
      'lib/api/client': { api: {}, ApiError: class extends Error {} },
      'lib/loadError': { loadErrorText: String },
      'lib/events.svelte': { designBus: { seq: 0, since: () => [] } },
      'modules/design-hall/assist/api': { getLearned: answer({ rules: [] }), listDesignMemories: answer([{ id: 'm1' }]) },
      'modules/design-hall/learnedHelpers': { LEARNED_PAGES: {}, LEARNED_TABS: [], SIGNAL_KINDS: [], filterMemories: (m: unknown) => m ?? [], resolveLearnedSelection: () => null },
    },
    expose: ['reread', 'memories', 'memError', 'error', 'phase'],
  });
  await settle();
  assert.deepEqual(ids(c.memories), ['m1']);
  fail = true;
  await c.reread();
  await settle();
  assert.deepEqual([c.memError, c.error, c.phase], [null, null, 'ready']);
  assert.deepEqual(ids(c.memories), ['m1']);
  destroy();
});

async function sounds() {
  const lists: Record<string, { id: string; created_at: string }[] | null> = { sound: [{ id: 'rain', created_at: '1' }], music: null };
  let refetch!: () => Promise<void>;
  const { c, destroy } = initComponent('modules/design-hall/create/SoundCreate.svelte', {
    imports: {
      'lib/stores/workspace.svelte': { ws: { currentId: 'ws' } },
      'lib/resourceSync.svelte': { useResourceSync: (o: { refetch: () => Promise<void> }) => { refetch = o.refetch; } },
      'lib/api/media': { listTtsClips: async ({ kind }: { kind: string }) => { if (!lists[kind]) throw new Error('offline'); return lists[kind]; } },
    },
    expose: ['clips'],
  });
  await settle();
  return { c, destroy, lists, refetch: async () => { await refetch(); await settle(); } };
}

test('sounds show even when the music could not be read', async () => {
  const s = await sounds();
  assert.deepEqual(ids(s.c.clips), ['rain']);
  s.lists.music = [{ id: 'flute', created_at: '2' }];
  s.lists.sound = null;
  await s.refetch();
  assert.deepEqual(ids(s.c.clips), ['flute', 'rain'], 'the failed half keeps what it showed');
  s.destroy();
});

test('a skill file with CRLF line endings is not unsaved until someone types', async () => {
  const props = reactive({ name: 'a', source: 'library', files: [{ path: 'notes.md' }], skillMd: '', initialFile: 'notes.md', onsaved() {} });
  const { c, destroy } = initComponent('modules/skills-lab/SkillEditor.svelte', {
    props,
    imports: { 'lib/api/skillLab': { skillLabApi: { getFile: async () => ({ content: 'one\r\ntwo\r\n', hash: 'h', binary: false }) } }, 'lib/loadError': { loadErrorText: String } },
    expose: ['content', 'original', 'dirty', 'open'],
  });
  await settle();
  assert.equal(c.original, 'one\r\ntwo\r\n');
  c.content = 'one\ntwo\n'; // what the editor reports: it holds LF only
  flush();
  assert.equal(c.dirty, false);
  c.content = 'one\ntwo!\n';
  flush();
  assert.equal(c.dirty, true);
  destroy();
});
