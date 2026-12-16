// ⌘K plain-English engine: a session answers only to its WHOLE handle / title
// (or an explicit `@name` / `name:`), never to one word of a multi-word title;
// closes that end several sessions, a working one, or use an ambiguous verb
// ("stop messi") come back as a confirm step instead of archiving at once.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import * as commandParser from '../src/lib/commandParser.ts';
import * as pluralMod from '../src/lib/plural.ts';
import * as sessionBuckets from '../src/lib/stores/sessionBuckets.ts';
import { loadSource } from './sourceHarness.ts';

type Call = { path: string; body: any };
// Values cross a vm realm — compare structurally.
const same = (a: unknown, b: unknown) => assert.deepEqual(JSON.parse(JSON.stringify(a)), b);

function engine() {
  const calls: Call[] = [];
  const api = {
    post: async (path: string, body: any) => {
      calls.push({ path, body });
      if (path.endsWith('/broadcast')) return { session_ids: body.session_ids };
      if (path.endsWith('/orchestrate')) return { plan: [{ action: 'broadcast', text: body.text }], optimized_text: null };
      return { results: [] };
    },
  };
  const mod = loadSource(new URL('../src/lib/orchestrate.ts', import.meta.url), {
    './api/client': { api },
    './commandParser': commandParser,
    './providers': { allProviders: () => [] },
    './plural': pluralMod,
    './stores/sessionBuckets': sessionBuckets,
  });
  return { mod, calls };
}

const sess = (id: string, title: string, handle?: string, status = 'idle') => ({
  id,
  title,
  kind: 'agent',
  provider: 'claude',
  archived: false,
  status,
  meta: handle ? { name_handle: handle, name_full: `${handle[0].toUpperCase()}${handle.slice(1)} Ferreira` } : {},
});

function ctx(sessions: any[], archived: string[] = []) {
  return {
    workspaceId: 'w1',
    focusedSessionId: null,
    sessions,
    nameable: sessions,
    order: sessions.map((s) => s.id),
    archive: async (id: string) => void archived.push(id),
    kill: async () => {},
    optimize: false,
    aiFallback: true,
    confirmDestructive: true,
  };
}

test('one word of a multi-word title never addresses the session', async () => {
  const { mod, calls } = engine();
  const s = [sess('a', 'Fix login tests')];
  const out = await mod.runEnglish('login is broken again', ctx(s));
  assert.equal(out.kind, 'plan', 'falls through to the AI planner (a confirm step)');
  assert.ok(!calls.some((c) => c.path.endsWith('/broadcast')));
});

test('the whole title, the handle, @handle and handle: still address', async () => {
  const { mod, calls } = engine();
  const s = [sess('a', 'Fix login tests'), sess('m', 'messi', 'messi')];
  let out = await mod.runEnglish('fix login tests: rerun please', ctx(s));
  assert.equal(out.kind, 'sent');
  same(calls.at(-1)!.body, { text: 'rerun please', session_ids: ['a'] });
  out = await mod.runEnglish('@messi hi', ctx(s));
  same(calls.at(-1)!.body, { text: 'hi', session_ids: ['m'] });
  out = await mod.runEnglish('messi: hi', ctx(s));
  same(calls.at(-1)!.body, { text: 'hi', session_ids: ['m'] });
  // A surname alone (one word of name_full) is not the session's name.
  out = await mod.runEnglish('ferreira: hi', ctx(s));
  assert.equal(out.kind, 'plan');
});

test('close by a single title word falls through instead of archiving', async () => {
  const { mod } = engine();
  const archived: string[] = [];
  const out = await mod.runEnglish('close login', ctx([sess('a', 'Fix login tests')], archived));
  assert.notEqual(out.kind, 'closed');
  assert.deepEqual(archived, []);
});

test('close <whole name> of one idle session archives at once', async () => {
  const { mod } = engine();
  const archived: string[] = [];
  const out = await mod.runEnglish('close messi', ctx([sess('m', 'messi', 'messi')], archived));
  assert.equal(out.kind, 'closed');
  assert.deepEqual(archived, ['m']);
});

test('close all / several / a working one / "stop <name>" ask first', async () => {
  const { mod } = engine();
  const archived: string[] = [];
  const two = [sess('m', 'messi', 'messi'), sess('r', 'ronaldo', 'ronaldo')];
  let out = await mod.runEnglish('close all claude sessions', ctx(two, archived));
  assert.equal(out.kind, 'confirm-close');
  assert.equal(out.permanent, false);
  same(out.ids, ['m', 'r']);
  out = await mod.runEnglish('close messi and ronaldo', ctx(two, archived));
  assert.equal(out.kind, 'confirm-close');
  out = await mod.runEnglish('close messi', ctx([sess('m', 'messi', 'messi', 'working')], archived));
  assert.equal(out.kind, 'confirm-close');
  assert.equal(out.working, 1);
  out = await mod.runEnglish('stop messi', ctx([sess('m', 'messi', 'messi')], archived));
  assert.equal(out.kind, 'confirm-close');
  assert.deepEqual(archived, [], 'nothing archived without the confirm');
});

test('a provider close never includes background workflow / review agents (S13-04)', async () => {
  const { mod } = engine();
  const step = { ...sess('wf', 'workflow step'), meta: { source: 'workflow' } };
  const review = { ...sess('rv', 'review agent'), meta: { source: 'review' } };
  const archived: string[] = [];
  const out = await mod.runEnglish('close all claude sessions', ctx([sess('m', 'messi', 'messi'), step, review], archived));
  assert.equal(out.kind, 'closed', 'one foreground match → no multi-close confirm');
  same(archived, ['m']);
});

test('"delete <name>" resolves by name and asks before a permanent delete', async () => {
  // `delete`/`destroy` are close verbs: they used to be missing from the
  // filler list, so "please delete pirlo" fell through to the AI planner.
  const { mod, calls } = engine();
  const out = await mod.runEnglish('please delete pirlo', ctx([sess('p', 'Pirlo')]));
  assert.equal(out.kind, 'confirm-close');
  assert.equal(out.permanent, true);
  same(out.ids, ['p']);
  assert.ok(!calls.some((c) => c.path.endsWith('/orchestrate')), 'never reaches the planner');
});

test('a "working" plain shell is not mid-turn: close <name> archives at once', async () => {
  // `working` only means recent output — a shell's prompt redraw is not an
  // agent turn, so it must not force the confirm a working agent gets.
  const { mod } = engine();
  const archived: string[] = [];
  const shell = { ...sess('z', 'Zlatan', undefined, 'working'), provider: 'shell' };
  const out = await mod.runEnglish('please close zlatan', ctx([shell], archived));
  assert.equal(out.kind, 'closed');
  assert.deepEqual(archived, ['z']);
});

test('out-of-bounds close requests never archive a provider or execute a spawn', async () => {
  const { mod, calls } = engine();
  const archived: string[] = [];
  const context = { ...ctx([sess('a', 'Example')], archived), aiFallback: false };
  for (const request of ['close claude session 0', 'close 99 claude sessions']) {
    await mod.runEnglish(request, context);
  }
  assert.deepEqual(archived, []);
  assert.deepEqual(calls, []);
});

test('explicit position addresses take precedence over commands in the message', async () => {
  for (const address of ['session 2:', '#2:', 'tell pane 2:']) {
    const { mod, calls } = engine();
    const out = await mod.runEnglish(address + ' open claude', ctx([sess('a', 'first'), sess('b', 'second')]));
    assert.equal(out.kind, 'sent', address);
    same(calls.at(-1)!.body, { text: 'open claude', session_ids: ['b'] });
  }
});

test('a colon after a whole title quotes a message containing a spawn command', async () => {
  const { mod, calls } = engine();
  await mod.runEnglish('fix login: open codex', ctx([sess('a', 'Fix login')]));
  same(calls.at(-1)!.body, { text: 'open codex', session_ids: ['a'] });
});

test('an explicit message retains its leading words after the colon', async () => {
  const { mod, calls } = engine();
  await mod.runEnglish('messi: to be sure', ctx([sess('a', 'Messi')]));
  same(calls.at(-1)!.body, { text: 'to be sure', session_ids: ['a'] });
});

test('unresolved addressees cannot turn private requests into broadcasts or instant spawns', async () => {
  for (const text of ['tell missing to open codex', 'send to missing: check all tests']) {
    const { mod, calls } = engine();
    await mod.runEnglish(text, { ...ctx([sess('a', 'Messi')]), aiFallback: false });
    same(calls, []);
  }
});

test('closing by name ignores the imperative verb even with a session named Close', async () => {
  const { mod } = engine();
  const archived: string[] = [];
  await mod.runEnglish('close messi', ctx([sess('c', 'Close'), sess('a', 'Messi')], archived));
  assert.deepEqual(archived, ['a']);
});

test('a provider-qualified close with an unresolved filter never closes every match', async () => {
  const { mod } = engine();
  const archived: string[] = [];
  const context = { ...ctx([sess('c', 'Important')], archived), aiFallback: false };
  for (const text of ['close claude session eleven', 'close claude session named Missing', 'close idle claude sessions']) {
    await mod.runEnglish(text, context);
  }
  assert.deepEqual(archived, []);
});

test('a compound spawn and message goes intact to the planner for confirmation', async () => {
  const text = 'spawn 3 claude agents and tell them to fix the failing tests';
  const { mod, calls } = engine();
  const out = await mod.runEnglish(text, ctx([]));
  assert.equal(out.kind, 'plan');
  assert.equal(calls.length, 1);
  assert.equal(calls[0].body.text, text);
});
