import { test } from 'node:test';
import assert from 'node:assert/strict';
import { allocateVideoBudget, audioContributors, CAPTURE_LIMIT, CaptureGeometry, CaptureSlot, selectedPath, VIDEO_DIRECT_CEILING } from '../src/modules/rooms/room-media-policy.ts';
import type { RoomMember } from '../src/lib/api/room-types.ts';

function stream() {
  const track = { stopped: false, stop() { this.stopped = true; } };
  return { track, getTracks: () => [track] };
}

test('revocation stops capture that resolves after the permission picker', async () => {
  const slot = new CaptureSlot<ReturnType<typeof stream>>();
  const captured = stream();
  let resolve!: (value: typeof captured) => void;
  const pending = slot.acquire(() => new Promise(r => { resolve = r; }), () => true);
  slot.stop();
  resolve(captured);
  assert.equal(await pending, null);
  assert.equal(captured.track.stopped, true);
  assert.equal(slot.value, null);
});

test('failed source replacement preserves the existing capture', async () => {
  const slot = new CaptureSlot<ReturnType<typeof stream>>(), original = stream();
  assert.equal(await slot.acquire(async () => original, () => true), original);
  await assert.rejects(slot.acquire(async () => { throw new Error('Picker cancelled'); }, () => true));
  assert.equal(slot.value, original);
  assert.equal(original.track.stopped, false);
  slot.stop();
  assert.equal(original.track.stopped, true);
});

test('revoked permission is rechecked at capture commit and concurrent pickers cannot leak', async () => {
  const slot = new CaptureSlot<ReturnType<typeof stream>>();
  const old = stream(), fresh = stream();
  let resolve!: (value: typeof old) => void;
  const pending = slot.acquire(() => new Promise(r => { resolve = r; }), () => true);
  await slot.acquire(async () => fresh, () => true);
  resolve(old);
  assert.equal(await pending, null);
  assert.equal(old.track.stopped, true);
  assert.equal(slot.value, fresh);
  const denied = stream();
  assert.equal(await slot.acquire(async () => denied, () => false), null);
  assert.equal(denied.track.stopped, true);
  slot.stop();
});

test('four-presenter host star stays under aggregate video ceiling with one full pin per viewer', () => {
  const demands = Array.from({ length: 3 }, (_, viewer) =>
    Array.from({ length: 3 }, (_, source) => ({ key: `${viewer}:${source}`, viewerId: `${viewer}`, tier: 'full' as const, width: 1920, height: 1080 }))).flat();
  const budgets = allocateVideoBudget(demands);
  assert.equal(budgets.length, 9);
  assert.ok(budgets.reduce((sum, b) => sum + b.maxBitrate, 0) <= 8_000_000);
  for (let viewer = 0; viewer < 3; viewer++) {
    const outgoing = budgets.filter(b => b.viewerId === `${viewer}`);
    assert.equal(outgoing.filter(b => b.tier === 'full').length, 1);
    assert.ok(outgoing.filter(b => b.tier === 'preview').every(b => b.maxFramerate === 2 && b.maxBitrate <= 100_000));
  }
});

test('only two screens can be side by side, and hidden sources stop encoding', () => {
  const budgets = allocateVideoBudget(Array.from({ length: 4 }, (_, i) => ({ key: `${i}`, viewerId: 'viewer', tier: 'grid' as const, width: 1920, height: 1080 })));
  assert.deepEqual(budgets.map(b => [b.tier, b.maxBitrate]), [['grid', 1_000_000], ['grid', 1_000_000], ['preview', 100_000], ['preview', 100_000]]);
  const mixed = allocateVideoBudget((['full', 'grid'] as const).map(tier => ({ key: tier, viewerId: 'viewer', tier, width: 1920, height: 1080 })));
  assert.deepEqual(mixed.map(b => b.tier), ['full', 'preview'], 'a screen in full leaves nothing to share');
  const hidden = allocateVideoBudget([{ key: 'hidden', viewerId: 'viewer', tier: 'hidden', width: 1920, height: 1080 }])[0];
  assert.equal(hidden.active, false);
  assert.equal(hidden.maxBitrate, 0);
});

test('dimensions preserve aspect ratio, never upscale and invalid metadata disables transmission', () => {
  const budgets = allocateVideoBudget([
    { key: 'small', viewerId: 'a', tier: 'full', width: 800, height: 600 },
    { key: 'portrait', viewerId: 'b', tier: 'preview', width: 1080, height: 1920 },
    { key: 'bad', viewerId: 'c', tier: 'full', width: NaN, height: 0 },
  ]);
  assert.equal(budgets[0].scaleResolutionDownBy, 1);
  assert.equal(budgets[1].scaleResolutionDownBy, 1920 / 180);
  assert.equal(budgets[2].active, false);
});

test('host mixes exclude the recipient, room-muted, departed and locally muted senders', () => {
  const member = (id: string, overrides: Partial<RoomMember> = {}): RoomMember => ({ id, name: id,
    role: 'viewer', admission: 'admitted', connected: true, generation: 1, control_requested: false,
    audio_joined: true, muted: false, room_muted: false, presenter_requested: false, presenter_allowed: false, ...overrides });
  const members = [member('host', { role: 'host' }), member('viewer'), member('rogue', { room_muted: true }), member('muted', { muted: true })];
  assert.deepEqual(audioContributors(members, 'viewer'), ['host']);
  assert.deepEqual(audioContributors(members, 'host'), ['viewer']);
  members[1].connected = false;
  assert.deepEqual(audioContributors(members, 'host'), []);
});

test('source geometry invalidates on resize but not intentional quality downscale', () => {
  const geometry = new CaptureGeometry(1920, 1080);
  geometry.qualityChanged(320, 180);
  assert.equal(geometry.observe(320, 180), null);
  assert.deepEqual(geometry.observe(320, 160), { width: 1920, height: 960 });
  assert.equal(geometry.observe(320, 160), null);
  geometry.qualityChanged(1920, 960);
  assert.equal(geometry.observe(1920, 960), null);
  assert.deepEqual(geometry.observe(1280, 720), { width: 1280, height: 720 });
  assert.equal(geometry.observe(NaN, 0), null);
});

const pinned = (viewerId: string, path?: 'direct' | 'relayed') => ({ key: `${viewerId}:s`, viewerId, tier: 'full' as const, width: 5120, height: 2880, path });

test('a direct viewer gets the whole captured picture, smooth; a relayed or unknown one keeps the old limits', () => {
  const [direct] = allocateVideoBudget([pinned('a', 'direct')]);
  assert.deepEqual([direct.maxFramerate, direct.maxBitrate, direct.scaleResolutionDownBy, direct.degradation], [60, 12_000_000, 2, 'maintain-framerate']);
  assert.deepEqual([5120 / direct.scaleResolutionDownBy, 2880 / direct.scaleResolutionDownBy], [CAPTURE_LIMIT.width, CAPTURE_LIMIT.height]);
  for (const path of ['relayed', undefined] as const) {
    const [b] = allocateVideoBudget([pinned('a', path)]);
    assert.deepEqual([b.maxFramerate, b.maxBitrate, 5120 / b.scaleResolutionDownBy, b.degradation], [15, 2_000_000, 1920, 'maintain-resolution'], String(path));
  }
});

test('three direct guests each keep 60 frames per second in a smaller picture, under the ceiling', () => {
  const guests = ['a', 'b', 'c'].flatMap(viewer => [pinned(viewer, 'direct'),
    ...['x', 'y'].map(other => ({ ...pinned(viewer, 'direct'), key: `${viewer}:${other}`, tier: 'preview' as const }))]);
  const budgets = allocateVideoBudget(guests);
  const pins = budgets.filter(b => b.tier === 'full');
  assert.equal(pins.length, 3);
  for (const b of pins) assert.deepEqual([b.maxFramerate, b.maxBitrate, 5120 / b.scaleResolutionDownBy], [60, 8_000_000, 1920]);
  assert.ok(budgets.reduce((sum, b) => sum + b.maxBitrate, 0) <= VIDEO_DIRECT_CEILING);
  assert.ok(budgets.filter(b => b.tier === 'preview').every(b => b.maxFramerate === 2 && b.active), 'small pictures stay small on a direct path');
  const two = allocateVideoBudget([pinned('a', 'direct'), pinned('b', 'direct')]);
  assert.ok(two.every(b => b.maxBitrate === 12_000_000 && b.scaleResolutionDownBy === 2));
});

const pair = (viewerId: string, path?: 'direct' | 'relayed') => ['s', 't'].map(source => ({ ...pinned(viewerId, path), key: `${viewerId}:${source}`, tier: 'grid' as const }));

test('two screens side by side share the limit of one, and stay smooth on a direct path', () => {
  const cases = [
    [pair('a', 'direct'), 60, 1920, 12_000_000, 'maintain-framerate'],
    [pair('a', 'relayed'), 15, 1280, 2_000_000, 'maintain-resolution'],
    [pair('a'), 15, 1280, 2_000_000, 'maintain-resolution'],
  ] as const;
  for (const [demands, fps, width, together, degradation] of cases) {
    const budgets = allocateVideoBudget(demands);
    assert.equal(budgets.length, 2);
    for (const b of budgets) assert.deepEqual([b.maxFramerate, Math.round(5120 / b.scaleResolutionDownBy), b.maxBitrate, b.degradation], [fps, width, together / 2, degradation]);
    assert.equal(allocateVideoBudget([{ ...demands[0], tier: 'full' }])[0].maxBitrate, together);
  }
});

test('three direct viewers count the same with one screen or two, under the ceiling', () => {
  const budgets = allocateVideoBudget([pinned('a', 'direct'), ...pair('b', 'direct'), ...pair('c', 'direct')]);
  assert.deepEqual(budgets.map(b => [b.maxFramerate, Math.round(5120 / b.scaleResolutionDownBy), b.maxBitrate]),
    [[60, 1920, 8_000_000], ...Array.from({ length: 4 }, () => [60, 1280, 4_000_000])]);
  assert.ok(budgets.reduce((sum, b) => sum + b.maxBitrate, 0) <= VIDEO_DIRECT_CEILING);
});

test('relayed viewers neither slow a direct one down nor share its room', () => {
  const budgets = allocateVideoBudget([pinned('near', 'direct'), pinned('far', 'relayed'), pinned('unknown')]);
  assert.deepEqual(budgets.map(b => [b.maxFramerate, b.maxBitrate]), [[60, 12_000_000], [15, 2_000_000], [15, 2_000_000]]);
});

test('the path is direct only when neither end of the chosen pair is a relay', () => {
  const rows = (local: string, remote: string) => [
    { id: 't', type: 'transport', selectedCandidatePairId: 'p' },
    { id: 'old', type: 'candidate-pair', nominated: true, state: 'succeeded', localCandidateId: 'x', remoteCandidateId: 'x' },
    { id: 'p', type: 'candidate-pair', localCandidateId: 'l', remoteCandidateId: 'r' },
    { id: 'x', type: 'local-candidate', candidateType: 'host' },
    { id: 'l', type: 'local-candidate', candidateType: local }, { id: 'r', type: 'remote-candidate', candidateType: remote }];
  assert.equal(selectedPath(rows('host', 'srflx')), 'direct');
  assert.equal(selectedPath(rows('relay', 'host')), 'relayed');
  assert.equal(selectedPath(rows('host', 'relay')), 'relayed');
  // No transport row: the pair says so itself.
  assert.equal(selectedPath(rows('relay', 'host').slice(1).filter(r => r.id !== 'p')), 'direct');
  assert.equal(selectedPath([]), null);
  assert.equal(selectedPath([{ id: 't', type: 'transport' }]), null);
});
