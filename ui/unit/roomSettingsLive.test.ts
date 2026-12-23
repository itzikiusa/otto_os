// The two rooms dialogs that edit daemon-wide settings, while another window
// saves them: an untouched form takes the saved version with no loading state,
// typed text (a secret too) stays with a notice, a failed read changes nothing.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';

const room = (name: string) => new URL(`../src/modules/rooms/${name}.svelte`, import.meta.url);
const offline = async () => { throw new Error('offline'); };
const plain = <T>(v: T): T => JSON.parse(JSON.stringify(v));

const ice = (over: Record<string, unknown> = {}) => ({ public_origin: 'https://a.example', stun_urls: ['stun:a:1'], turn_urls: [], relay_only: false, turn_secret_configured: false, ...over });
function connection(next: unknown, over: Record<string, unknown> = {}) {
  const c = componentFunctions(room('RoomSettingsModal'), ['follow', 'show', 'save'], {
    loading: false, busy: false, loaded: true, error: '', loadError: '', loadSeq: 0, owed: false, newer: null, saved: ice(),
    origin: 'https://a.example', stun: 'stun:a:1', turn: '', relayOnly: false, configured: false, secret: '', clearSecret: false,
    api: { get: async () => next }, onclose() {}, loadErrorText: String, ...over,
  });
  c.sameAs = (s: ReturnType<typeof ice>) => c.origin === s.public_origin && c.stun === s.stun_urls.join('\n') && c.turn === s.turn_urls.join('\n') && c.relayOnly === s.relay_only;
  return c;
}

test('Connection settings: an untouched form takes what was saved elsewhere', async () => {
  const c = connection(ice({ public_origin: 'https://b.example', turn_secret_configured: true }));
  const pending = c.follow();
  assert.equal(c.loading, false);
  await pending;
  assert.deepEqual([c.origin, c.configured, c.newer], ['https://b.example', true, null]);
});

test('Connection settings: a typed address or secret stays, and the saved version is offered', async () => {
  const next = ice({ stun_urls: ['stun:b:1'] });
  const typed = connection(next, { origin: 'https://mine.example' });
  await typed.follow();
  assert.deepEqual([typed.origin, typed.stun], ['https://mine.example', 'stun:a:1']);
  typed.show(typed.newer);
  assert.deepEqual([typed.origin, typed.stun, typed.newer], ['https://a.example', 'stun:b:1', null]);

  const secret = connection(next, { secret: 'typed' });
  await secret.follow();
  assert.equal(secret.secret, 'typed');
  assert.ok(secret.newer);

  const same = connection(ice(), { origin: 'https://mine.example' });
  await same.follow();
  assert.equal(same.newer, null, 'nothing was saved elsewhere');
});

test('Connection settings: a failed read says nothing; under a refused save it is read after', async () => {
  const c = connection(ice());
  c.api.get = offline;
  await c.follow();
  assert.deepEqual([c.origin, c.error, c.loadError], ['https://a.example', '', '']);

  const s = connection(ice({ public_origin: 'https://b.example' }));
  let refuse!: (e: Error) => void;
  s.api.put = () => new Promise((_, no) => { refuse = no; });
  const saving = s.save();
  await s.follow();
  assert.equal(s.origin, 'https://a.example');
  refuse(new Error('refused'));
  await saving;
  await new Promise((r) => setImmediate(r));
  assert.equal(s.origin, 'https://b.example');
  assert.equal(s.error, 'refused');
});

const engine = (over: Record<string, unknown> = {}) => ({ whisper_executable: '/bin/w', whisper_model: '', language: 'auto', threads: 2, ...over });
const engines = (next: unknown, config: unknown = engine()) => componentFunctions(room('RecapSettingsModal'), ['follow', 'showSaved'], {
  loading: false, busy: false, loaded: true, destroyed: false, loadSeq: 0, owed: false, newer: null, saved: JSON.stringify(engine()), config, capability: { speech_ready: false },
  recapRequest: async (path: string) => (path.endsWith('capabilities') ? { speech_ready: true } : next),
});

test('Recap engines: an untouched form and the readiness lines follow; edits stay', async () => {
  const c = engines(engine({ threads: 4 }));
  await c.follow();
  assert.deepEqual([c.config.threads, c.capability.speech_ready, c.newer], [4, true, null]);

  const typed = engines(engine({ threads: 4 }), engine({ language: 'he' }));
  await typed.follow();
  assert.deepEqual([typed.config.language, typed.config.threads, typed.capability.speech_ready], ['he', 2, true]);
  typed.showSaved(typed.newer);
  assert.deepEqual(plain(typed.config), engine({ threads: 4 }));
  assert.equal(typed.newer, null);

  const failed = engines(null);
  failed.recapRequest = offline;
  await failed.follow();
  assert.equal(failed.config.threads, 2);
});

test('Prepare a recap: the open dialog learns that the engines are ready', async () => {
  const c = componentFunctions(room('RoomRecap'), ['followCapability'], {
    prepare: true, busy: false, settings: false, capability: { speech_ready: false }, partial: true, prepareSeq: 1, recapRequest: async () => ({ speech_ready: true }),
  });
  await c.followCapability();
  assert.deepEqual([c.capability.speech_ready, c.partial], [true, true]);
  c.recapRequest = offline;
  await c.followCapability();
  assert.equal(c.capability.speech_ready, true);
});
