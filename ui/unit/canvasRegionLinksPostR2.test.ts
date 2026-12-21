import test from 'node:test';
import assert from 'node:assert/strict';

import {
  formatRegionDeepLink,
  fromServerRegionLink,
  nextMonotonicRegionVersionSeq,
  openAndFocusRegionLink,
  parseRegionDeepLink,
} from '../src/modules/canvas/canvasOps.ts';

// ---------------------------------------------------------------------------
// OT-34.25 — Stable saved revision bound to Canvas region link, reopened before focus
// ---------------------------------------------------------------------------

test('OT-34.25: reopening v1 region link after moving nodes on v2 restores v1 before focusing', async () => {
  const v1Link = fromServerRegionLink({
    link_id: 'rl-1',
    scene_id: 'scene-1',
    version_seq: 1,
    version_id: 'rev-v1-stable',
    discussion_id: 'disc-42',
    discussion_title: 'Auth region review',
    region: { x: 40, y: 60, width: 200, height: 100 },
    node_ids: ['n1'],
    note: 'Check node layout on v1',
    deep_link_uri: formatRegionDeepLink(
      'scene-1',
      1,
      { x: 40, y: 60, width: 200, height: 100 },
      'disc-42',
      'rev-v1-stable',
    ),
  });

  const parsed = parseRegionDeepLink(v1Link.deepLinkUri);
  assert.equal(parsed?.versionId, 'rev-v1-stable');
  assert.equal(parsed?.versionSeq, 1);

  const actions: string[] = [];
  let activeBoardVersion = 'rev-v2-moved';

  const result = await openAndFocusRegionLink(v1Link, {
    currentVersionId: activeBoardVersion,
    currentVersionSeq: 2,
    async listVersions() {
      actions.push('listVersions');
      return [{ id: 'rev-v2-moved' }, { id: 'rev-v1-stable' }];
    },
    async restoreVersion(_sceneId, vid) {
      actions.push(`restore:${vid}`);
      activeBoardVersion = vid;
    },
    focusRegion(region) {
      actions.push(`focus:${region.x},${region.y}@${activeBoardVersion}`);
    },
  });

  assert.equal(result.status, 'focused');
  if (result.status === 'focused') {
    assert.equal(result.restored, true);
    assert.equal(result.versionId, 'rev-v1-stable');
  }
  assert.deepEqual(actions, [
    'listVersions',
    'restore:rev-v1-stable',
    'focus:40,60@rev-v1-stable',
  ]);
});

test('OT-34.25: reports unavailable instead of focusing moved v2 board when v1 snapshot is gone', async () => {
  const v1Link = fromServerRegionLink({
    link_id: 'rl-old',
    scene_id: 'scene-1',
    version_seq: 1,
    version_id: 'rev-pruned',
    discussion_id: 'disc-42',
    discussion_title: 'Pruned v1 review',
    region: { x: 40, y: 60, width: 200, height: 100 },
    deep_link_uri: formatRegionDeepLink(
      'scene-1',
      1,
      { x: 40, y: 60, width: 200, height: 100 },
      'disc-42',
      'rev-pruned',
    ),
  });

  let focusCalled = false;
  let restoreCalled = false;
  const result = await openAndFocusRegionLink(v1Link, {
    currentVersionId: 'rev-v31',
    currentVersionSeq: 31,
    async listVersions() {
      return [{ id: 'rev-v31' }];
    },
    async restoreVersion() {
      restoreCalled = true;
    },
    focusRegion() {
      focusCalled = true;
    },
  });

  assert.equal(result.status, 'unavailable');
  assert.equal(focusCalled, false, 'must NOT focus old coordinates on wrong revision');
  assert.equal(restoreCalled, false);
});

test('OT-34.25: nextMonotonicRegionVersionSeq never repeats when snapshots are throttled or capped at 30', () => {
  const existing = [{ versionSeq: 1 }, { versionSeq: 30 }, { versionSeq: 31 }];
  // Even if backend snapshot ring is capped at 30 entries:
  const next = nextMonotonicRegionVersionSeq(existing, 30);
  assert.equal(next, 32);
  // Even if user snapshots were throttled (0 snapshots):
  const afterThrottled = nextMonotonicRegionVersionSeq([{ versionSeq: 1 }], 0);
  assert.equal(afterThrottled, 2);
});
