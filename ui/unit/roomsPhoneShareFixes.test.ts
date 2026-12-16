import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { loadSource } from './sourceHarness.ts';
import { CaptureUploadQueue, changedFrame, encodeMonoWav } from '../src/modules/rooms/recap-capture-policy.ts';
import * as roomMediaPolicy from '../src/modules/rooms/room-media-policy.ts';
import type { RoomSnapshot } from '../src/lib/api/room-types.ts';

const { RoomRecapCapture } = loadSource(
  new URL('../src/modules/rooms/recap-capture.ts', import.meta.url),
  {
    './recap-capture-policy.ts': { CaptureUploadQueue, changedFrame, encodeMonoWav },
    './recap-client': { recapRequest: async () => ({}) },
  },
  { btoa, Blob },
) as { RoomRecapCapture: typeof import('../src/modules/rooms/recap-capture.ts').RoomRecapCapture };

const { RoomMediaClient } = loadSource(
  new URL('../src/modules/rooms/room-media.ts', import.meta.url),
  {
    './room-media-policy': roomMediaPolicy,
    './room-media-policy.ts': roomMediaPolicy,
  },
) as { RoomMediaClient: typeof import('../src/modules/rooms/room-media.ts').RoomMediaClient };

test('RoomRecapCapture serializes concurrent screen samples so canvas pixels cannot cross sources', async () => {
  const capture = new RoomRecapCapture(
    () => new Map(),
    () => new Map(),
    () => {},
  );
  const log: string[] = [];
  let releaseFirstBlob: ((blob: Blob) => void) | null = null;
  let activeSlot = '';

  const makeCanvas = () => ({
    width: 0,
    height: 0,
    getContext: (_kind: string) => ({
      drawImage: () => {
        log.push(`draw:${activeSlot}`);
      },
      getImageData: () => ({ data: new Uint8ClampedArray(32 * 18 * 4).fill(128) }),
    }),
    toBlob: (cb: (b: Blob) => void) => {
      const owner = activeSlot;
      log.push(`toBlob:${owner}`);
      if (owner === 's1' && !releaseFirstBlob) {
        releaseFirstBlob = (b: Blob) => cb(b);
      } else {
        cb(new Blob([new Uint8Array(64)], { type: 'image/jpeg' }));
      }
    },
  });

  const priv = capture as unknown as {
    epoch: number;
    room: RoomSnapshot | null;
    screens: Map<string, { generation: number; video: unknown; fingerprint: Uint8Array | null; sampled: number; busy: boolean; created: number }>;
    sampleCanvas: unknown;
    tinyCanvas: unknown;
    sampleChain: Promise<void>;
    sample: (source: unknown, slot: unknown) => Promise<void>;
    upload: (kind: unknown, body: { source_id: string }) => void;
  };
  priv.epoch = 1;
  priv.room = {
    room_id: 'r1',
    member_id: 'host',
    admission: 'admitted',
    recap: { id: 'rc1', state: 'capturing', epoch: 1, started_at: '2026-01-01T00:00:00Z' },
  } as unknown as RoomSnapshot;
  priv.sampleCanvas = makeCanvas();
  priv.tinyCanvas = makeCanvas();
  priv.upload = (_kind: unknown, body: { source_id: string }) => {
    log.push(`upload:${body.source_id}`);
  };

  const slot1 = { generation: 1, video: { readyState: 2, videoWidth: 640, videoHeight: 360, pause: () => {}, srcObject: null }, fingerprint: null, sampled: 0, busy: true, created: 0 };
  const slot2 = { generation: 1, video: { readyState: 2, videoWidth: 640, videoHeight: 360, pause: () => {}, srcObject: null }, fingerprint: null, sampled: 0, busy: true, created: 0 };
  priv.screens.set('s1', slot1);
  priv.screens.set('s2', slot2);

  const p1 = priv.sampleChain.then(() => {
    activeSlot = 's1';
    return priv.sample({ id: 's1', member_id: 'm1', generation: 1, title: 'One', width: 640, height: 360, clear_epoch: 0 }, slot1);
  });
  const p2 = p1.then(() => {
    activeSlot = 's2';
    return priv.sample({ id: 's2', member_id: 'm2', generation: 1, title: 'Two', width: 640, height: 360, clear_epoch: 0 }, slot2);
  });
  priv.sampleChain = p2;

  await new Promise((r) => setTimeout(r, 15));
  assert.ok(releaseFirstBlob, 'first sample must pause at toBlob');
  assert.ok(!log.includes('draw:s2'), 'second sample must wait until first sample completes');

  (releaseFirstBlob as (b: Blob) => void)(new Blob([new Uint8Array(64)], { type: 'image/jpeg' }));
  await p2;

  const firstUploadIdx = log.indexOf('upload:s1');
  const secondDrawIdx = log.indexOf('draw:s2');
  assert.ok(firstUploadIdx >= 0 && secondDrawIdx > firstUploadIdx, `expected s1 upload before s2 draw, got ${log.join(', ')}`);
  capture.dispose();
});

test('RoomMediaClient skips reconcile and sender.setParameters on chat-only snapshots', async () => {
  let setParamsCalls = 0;
  const sender = {
    track: { id: 't1', readyState: 'live', getSettings: () => ({ width: 1280, height: 720 }) },
    getParameters: () => ({
      degradationPreference: 'maintain-resolution',
      codecs: [{ mimeType: 'video/VP8' }],
      encodings: [{ active: true, maxBitrate: 1_500_000, maxFramerate: 15, scaleResolutionDownBy: 1 }],
    }),
    setParameters: async () => { setParamsCalls++; },
    replaceTrack: async () => {},
  };
  const fakePc = {
    signalingState: 'stable',
    connectionState: 'connected',
    ontrack: null,
    onicecandidate: null,
    onnegotiationneeded: null,
    onconnectionstatechange: null,
    addTrack: () => sender,
    getReceivers: () => [],
    close: () => {},
  };

  const client = new RoomMediaClient({
    memberId: 'host',
    send: () => true,
    environment: {
      createPeer: () => fakePc as unknown as RTCPeerConnection,
      createStream: (tracks) => ({ getTracks: () => tracks, getVideoTracks: () => tracks, getAudioTracks: () => [] }) as unknown as MediaStream,
      createAudioContext: () => ({ resume: async () => {}, close: async () => {} }) as unknown as AudioContext,
      getUserMedia: async () => ({ getTracks: () => [], getAudioTracks: () => [] }) as unknown as MediaStream,
      getDisplayMedia: async () => ({ getTracks: () => [], getVideoTracks: () => [], getAudioTracks: () => [] }) as unknown as MediaStream,
    },
  });

  const baseSnap: RoomSnapshot = {
    room_id: 'r1',
    member_id: 'host',
    admission: 'admitted',
    host_member_id: 'host',
    members: [
      { id: 'host', name: 'Host', role: 'host', admission: 'admitted', connected: true, generation: 1, control_requested: false, audio_joined: false, muted: true, room_muted: false, presenter_requested: false, presenter_allowed: true },
      { id: 'guest', name: 'Guest', role: 'viewer', admission: 'admitted', connected: true, generation: 1, control_requested: false, audio_joined: false, muted: true, room_muted: false, presenter_requested: false, presenter_allowed: false },
    ],
    presentations: [],
    messages: [],
  };

  client.update(baseSnap);
  await new Promise((r) => setTimeout(r, 15));
  const afterInitial = setParamsCalls;

  for (let i = 1; i <= 5; i++) {
    client.update({
      ...baseSnap,
      messages: [{ seq: i, member_id: 'guest', name: 'Guest', text: `msg ${i}`, nonce: `n${i}`, created_at: '2026-01-01T00:00:00Z' }],
    });
  }
  await new Promise((r) => setTimeout(r, 15));
  assert.equal(setParamsCalls, afterInitial, 'chat snapshots must not call setParameters');
  client.dispose();
});

test('RoomConversation loadEarlier prepends older turns and preserves scroll offset', async () => {
  const scroller = { scrollHeight: 400, scrollTop: 10, clientHeight: 200 };
  const s = componentFunctions(new URL('../src/modules/rooms/RoomConversation.svelte', import.meta.url), ['mergeTurns', 'loadEarlier'], {
    origin: 'http://127.0.0.1:7700',
    credential: { room_id: 'r1', member_id: 'm1', token: 'tok' },
    loadingEarlier: false,
    hasEarlier: true,
    earlierCursor: '80',
    earlierError: '',
    earlierTurns: [],
    destroyed: false,
    scroller,
    conv: { turns: [{ id: 't3', blocks: [], system: [] }] },
    items: [],
    itemCache: new Map(),
    TURN_WINDOW: 50,
    followTail: true,
    windowStart: 0,
    stableGroupTurns: (turns: Array<{ id: string }>) => turns,
    tick: async () => { scroller.scrollHeight = 950; },
    loadErrorText: String,
    fetchRoomTranscript: async () => ({
      cursor: '40',
      has_earlier: true,
      turns: [{ id: 't1', blocks: [], system: [] }, { id: 't2', blocks: [], system: [] }],
    }),
  });

  await s.loadEarlier();
  assert.deepEqual(
    JSON.parse(JSON.stringify(s.conv.turns)).map((t: { id: string }) => t.id),
    ['t1', 't2', 't3'],
  );
  assert.equal(s.earlierCursor, '40');
  assert.equal(scroller.scrollTop, 10 + (950 - 400));
});

// A hung poll can no longer stall `pollInFlight`: its timeout aborts the request
// (phonePair.test.ts covers that and the forced re-run after an in-flight poll).
test('PairPage poll handles 429 throttle', async () => {
  class FakeApiError extends Error {
    status: number;
    constructor(status: number, msg: string) { super(msg); this.status = status; }
  }
  const s = componentFunctions(new URL('../src/modules/phone/PairPage.svelte', import.meta.url), ['poll'], {
    stopped: false,
    pollInFlight: false,
    pollAgain: false,
    pollAbort: null,
    AbortController,
    pollFailures: 0,
    reconnecting: true,
    phase: 'waiting',
    errorText: '',
    pairState: { code: null, next: null, pairingId: 'p1', pollSecret: 'sec', confirmCode: '111222', expiresAt: '2026-01-01T00:00:00Z' },
    ApiError: FakeApiError,
    phoneApi: {
      poll: async () => { throw new FakeApiError(429, 'too many attempts — wait about 8 minutes'); },
    },
    clearPollTimer: () => {},
    schedulePoll: () => {},
    persist: () => {},
  });

  await s.poll({ force: true });
  assert.equal(s.phase, 'throttled');
  assert.equal(s.errorText, 'too many attempts — wait about 8 minutes');
  assert.equal(s.pollInFlight, false);
});

test('SharePage loadSession opens terminal view without waiting on stalled whoami', async () => {
  const stalledWhoami = new Promise<never>(() => {});
  class FakeApiError extends Error {
    status: number;
    constructor(status: number, msg: string) { super(msg); this.status = status; }
  }
  const s = componentFunctions(new URL('../src/modules/share/SharePage.svelte', import.meta.url), ['isCurrent', 'withDeadline', 'isOlderDaemonWhoamiError', 'loadSession'], {
    token: 'share-tok',
    sessionId: 'sess-1',
    generation: 0,
    viewState: 'loading',
    isViewer: true,
    roleState: 'ok',
    otpBusy: false,
    extendBusy: false,
    loadError: null,
    loadCause: '',
    linkDead: false,
    session: null,
    liveStatus: null,
    WHOAMI_TIMEOUT_MS: 8000,
    RECHECK_TIMEOUT_MS: 15000,
    ApiError: FakeApiError,
    getSharedSession: async () => ({ id: 'sess-1', title: 'Live session', status: 'running' }),
    getShareWhoami: () => stalledWhoami,
    forgetStoredShareToken: () => {},
    loadErrorText: String,
    shareErrorCause: String,
    isOtpPending: () => false,
  });

  await s.loadSession();
  assert.equal(s.viewState, 'ok');
  assert.equal(s.session?.id, 'sess-1');
  assert.equal(s.roleState, 'verifying');
  assert.equal(s.isViewer, true);
});
