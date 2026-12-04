import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { claimNonceFor, clearClaimNonce } from '../src/modules/phone/claimNonce.ts';
import {
  continueUrl,
  loadPairState,
  pairUrl,
  parsePairRoute,
  resetPairMemory,
  savePairState,
  secondsLeft,
  validNext,
  validPairCode,
  type PairStorage,
} from '../src/lib/phonePair.ts';

const CODE = 'a'.repeat(43); // 32 random bytes, base64url

function fakeStorage(): PairStorage & { data: Map<string, string> } {
  const data = new Map<string, string>();
  return {
    data,
    getItem: (k) => data.get(k) ?? null,
    setItem: (k, v) => void data.set(k, v),
    removeItem: (k) => void data.delete(k),
  };
}

test('next allow-list: only the in-app session/thread routes survive', () => {
  for (const ok of ['', 'home', 'agents', 'threads', 'agents/01HXYZABC', 'threads/abc-123_X']) {
    assert.equal(validNext(ok), ok, ok);
  }
  assert.equal(validNext('#/threads/T1'), 'threads/T1', 'a leading #/ is tolerated');
  for (const bad of [
    'settings/phone-access',
    's/S1/token',
    'agents/../settings',
    'agents/a/b',
    'threads/',
    'https://evil.example/',
    '//evil.example',
    'agents/' + 'x'.repeat(65),
    'pair/' + CODE,
    'agents/id with space',
  ]) {
    assert.equal(validNext(bad), null, bad);
  }
  assert.equal(validNext(null), null);
  assert.equal(validNext(undefined), null);
});

test('pair route parsing keeps the code and a validated next', () => {
  assert.deepEqual(parsePairRoute(['pair', CODE]), { code: CODE, next: null });
  assert.deepEqual(parsePairRoute(['pair', CODE, 'threads', 'T1']), { code: CODE, next: 'threads/T1' });
  assert.deepEqual(parsePairRoute(['pair', CODE, 'settings', 'users']), { code: CODE, next: null }, 'bad next dropped');
  assert.equal(parsePairRoute(['pair', 'short']), null, 'a short code is not a pairing code');
  assert.equal(parsePairRoute(['pair']), null);
  assert.equal(parsePairRoute(['s', CODE]), null);
  assert.ok(validPairCode('f'.repeat(64)), 'hex codes are accepted too');
  assert.ok(!validPairCode('a/b'.repeat(20)));
});

test('pairing + continue URLs are built from the served URL', () => {
  const base = 'http://mac.tail0b7b6b.ts.net/';
  assert.equal(pairUrl(base, CODE), `http://mac.tail0b7b6b.ts.net/#/pair/${CODE}`);
  assert.equal(pairUrl(base, CODE, 'agents/S1'), `http://mac.tail0b7b6b.ts.net/#/pair/${CODE}/agents/S1`);
  assert.equal(pairUrl(base, CODE, 'settings'), `http://mac.tail0b7b6b.ts.net/#/pair/${CODE}`);
  assert.equal(continueUrl(base, 'threads/T1'), 'http://mac.tail0b7b6b.ts.net/#/threads/T1');
  assert.equal(continueUrl(base, 'users'), null);
});

test('pairing state round-trips through tab storage and re-validates on load', () => {
  const st = fakeStorage();
  resetPairMemory();
  savePairState({ code: CODE, next: 'agents/S1' }, st);
  resetPairMemory();
  assert.deepEqual(loadPairState(st), {
    code: CODE,
    next: 'agents/S1',
    pairingId: undefined,
    pollSecret: undefined,
    confirmCode: undefined,
    expiresAt: undefined,
  });
  // A tampered stored value is re-validated, never trusted.
  st.setItem('otto_pair', JSON.stringify({ code: 'x', next: 'settings/users' }));
  resetPairMemory();
  const s = loadPairState(st);
  assert.equal(s?.code, null);
  assert.equal(s?.next, null);
  savePairState(null, st);
  resetPairMemory();
  assert.equal(loadPairState(st), null);
  assert.equal(st.data.size, 0);
});

test('secondsLeft counts down and floors at zero', () => {
  const t0 = Date.parse('2026-11-05T10:00:00Z');
  assert.equal(secondsLeft('2026-11-05T10:02:00Z', t0), 120);
  assert.equal(secondsLeft('2026-11-05T09:59:00Z', t0), 0);
  assert.equal(secondsLeft(null, t0), 0);
  assert.equal(secondsLeft('garbage', t0), 0);
});

test('PairPage poll preserves pollSecret across transient errors past deadline and clears only on terminal responses (I3 Medium)', async () => {
  class FakeApiError extends Error {
    status: number;
    constructor(status: number, msg: string) { super(msg); this.status = status; }
  }
  const persisted: unknown[] = [];
  let savedToken: string | null = null;
  let pollImpl: () => Promise<unknown> = async () => { throw new Error('network down'); };
  const initial = {
    code: null,
    next: 'threads/T1',
    pairingId: 'pair-1',
    pollSecret: 'secret-1',
    confirmCode: '123456',
    expiresAt: '2020-01-01T00:00:00Z', // past displayed local deadline
  };
  const ctx = componentFunctions(new URL('../src/modules/phone/PairPage.svelte', import.meta.url), ['poll'], {
    stopped: false,
    pollInFlight: false,
    pollAgain: false,
    pollAbort: null,
    AbortController,
    pollFailures: 0,
    reconnecting: false,
    phase: 'waiting',
    pairState: initial,
    ApiError: FakeApiError,
    phoneApi: { poll: async () => pollImpl() },
    validNext,
    setToken: (t: string) => { savedToken = t; },
    history: { replaceState() {} },
    location: { reload() {} },
    clearPollTimer: () => {},
    schedulePoll: () => {},
    persist: (next: unknown) => { persisted.push(next); ctx.pairState = next; },
  });

  // 1. Transient network error past local deadline keeps pollSecret intact and enters reconnecting.
  await ctx.poll({ force: true });
  assert.equal(ctx.phase, 'waiting');
  assert.equal(ctx.reconnecting, true);
  assert.equal(ctx.pairState?.pollSecret, 'secret-1');
  assert.equal(persisted.length, 0);

  // 2. Temporary 403 off-tailnet also preserves pollSecret so Try again can resume polling.
  pollImpl = async () => { throw new FakeApiError(403, 'not tailnet'); };
  await ctx.poll({ force: true });
  assert.equal(ctx.phase, 'not-tailnet');
  assert.equal(ctx.pairState?.pollSecret, 'secret-1');
  assert.equal(persisted.length, 0);

  // 3. Once reconnected, authoritative approved reply signs the phone in and clears pollSecret.
  ctx.phase = 'waiting';
  pollImpl = async () => ({ status: 'approved', token: 'otto_dev_abc', next: 'threads/T1' });
  await ctx.poll({ force: true });
  assert.equal(ctx.phase, 'approved');
  assert.equal(savedToken, 'otto_dev_abc');
  assert.equal(ctx.pairState, null);
  assert.deepEqual(persisted, [null]);
});

function pollHarness(phoneApi: unknown, over: Record<string, unknown> = {}) {
  const persisted: unknown[] = [];
  let savedToken: string | null = null;
  let scheduled = 0;
  const ctx = componentFunctions(new URL('../src/modules/phone/PairPage.svelte', import.meta.url), ['poll'], {
    stopped: false,
    pollInFlight: false,
    pollAgain: false,
    pollAbort: null,
    AbortController,
    pollFailures: 0,
    reconnecting: false,
    phase: 'waiting',
    pairState: { code: null, next: null, pairingId: 'pair-1', pollSecret: 'secret-1' },
    ApiError: class extends Error {},
    phoneApi,
    validNext,
    setToken: (t: string) => { savedToken = t; },
    history: { replaceState() {} },
    location: { reload() {} },
    clearPollTimer: () => {},
    schedulePoll: () => { scheduled++; },
    persist: (next: unknown) => { persisted.push(next); ctx.pairState = next; },
    ...over,
  });
  return { ctx, persisted, token: () => savedToken, scheduled: () => scheduled };
}

test('PairPage: a forced poll during an in-flight poll does not drop the first (approved) result', async () => {
  let calls = 0;
  let release!: (v: unknown) => void;
  const phoneApi = {
    poll: () => {
      calls++;
      if (calls === 1) return new Promise((r) => { release = r; });
      return Promise.resolve({ status: 'pending' });
    },
  };
  const h = pollHarness(phoneApi);
  const first = h.ctx.poll({ force: true });
  const second = h.ctx.poll({ force: true }); // e.g. deadline effect / "Reconnect now"
  assert.equal(calls, 1, 'single in-flight poll');
  release({ status: 'approved', token: 'otto_dev_ok', next: null });
  await Promise.all([first, second]);
  assert.equal(h.token(), 'otto_dev_ok');
  assert.equal(h.ctx.phase, 'approved');
  assert.equal(calls, 1, 'no re-run after a terminal result');
});

test('PairPage: a forced poll during an in-flight poll re-runs once after it settles', async () => {
  let calls = 0;
  let release!: (v: unknown) => void;
  const phoneApi = {
    poll: () => {
      calls++;
      if (calls === 1) return new Promise((r) => { release = r; });
      return Promise.resolve({ status: 'pending' });
    },
  };
  const h = pollHarness(phoneApi);
  const first = h.ctx.poll({ force: true });
  void h.ctx.poll({ force: true });
  release({ status: 'pending' });
  await first;
  await new Promise((r) => setTimeout(r, 0));
  assert.equal(calls, 2);
});

test('PairPage: poll timeout aborts the underlying request', async () => {
  let seen: AbortSignal | undefined;
  const phoneApi = {
    poll: (_a: string, _b: string, signal?: AbortSignal) => {
      seen = signal;
      return new Promise((_, reject) => signal?.addEventListener('abort', () => reject(new Error('aborted'))));
    },
  };
  const h = pollHarness(phoneApi, { POLL_TIMEOUT_MS: 5 });
  await h.ctx.poll({ force: true });
  assert.ok(seen, 'poll receives an AbortSignal');
  assert.equal(seen!.aborted, true);
  assert.equal(h.ctx.reconnecting, true);
  assert.equal(h.ctx.pollInFlight, false);
  assert.equal(h.ctx.pairState.pollSecret, 'secret-1');
});

test('claim nonce persists per code across reloads and clears', () => {
  const st = fakeStorage();
  let n = 0;
  const make = () => `nonce-${String(++n).padStart(16, '0')}`;
  const a = claimNonceFor(CODE, st, make);
  assert.equal(claimNonceFor(CODE, st, make), a, 'same nonce after reload');
  const other = claimNonceFor('b'.repeat(43), st, make);
  assert.notEqual(other, a, 'a different code gets a fresh nonce');
  assert.equal(claimNonceFor('b'.repeat(43), st, make), other);
  clearClaimNonce(st);
  assert.notEqual(claimNonceFor('b'.repeat(43), st, make), other);
  assert.equal(claimNonceFor(CODE, null, make).length >= 16, true, 'no storage still yields a nonce');
});
