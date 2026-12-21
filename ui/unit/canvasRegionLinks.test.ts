import test from 'node:test';
import assert from 'node:assert/strict';

import {
  fromServerRegionLink,
  parseRegionDeepLink,
  toCreateRegionLinkPayload,
  type CanvasRegionDiscussionLink,
  type ServerCanvasRegionLink,
} from '../src/modules/canvas/canvasOps.ts';

test('OT-34.25: selection-seeded v2 payload maps to persisted server DTO, reopens target region, and cancel keeps committed link', () => {
  const payload = toCreateRegionLinkPayload({
    versionSeq: 2,
    discussionId: 'disc-204',
    discussionTitle: 'Checkout retry architecture',
    region: { x: 420, y: 260, width: 310, height: 185 },
    nodeIds: ['n-auth', 'n-retry'],
    note: 'Verify exponential backoff branch',
  });

  assert.equal(payload.version_seq, 2);
  assert.equal(payload.discussion_id, 'disc-204');
  assert.deepEqual(payload.region, { x: 420, y: 260, width: 310, height: 185 });
  assert.deepEqual(payload.node_ids, ['n-auth', 'n-retry']);

  // Simulate daemon persistence response returned by POST /canvas/scenes/{id}/region-links
  // and later reloaded via GET /canvas/scenes/{id}/region-links.
  const serverRow: ServerCanvasRegionLink = {
    link_id: 'rl-persisted-1',
    scene_id: 'scene-arch-1',
    version_seq: payload.version_seq,
    discussion_id: payload.discussion_id,
    discussion_title: payload.discussion_title,
    region: payload.region,
    node_ids: payload.node_ids,
    note: payload.note,
    deep_link_uri: 'otto://canvas/scene-arch-1@v2#region=420.0,260.0,310.0,185.0&discussion=disc-204',
  };

  const committed: CanvasRegionDiscussionLink[] = [fromServerRegionLink(serverRow)];
  assert.equal(committed.length, 1);
  assert.equal(committed[0].versionSeq, 2);
  assert.deepEqual(committed[0].region, { x: 420, y: 260, width: 310, height: 185 });
  assert.deepEqual(committed[0].nodeIds, ['n-auth', 'n-retry']);

  // Reopening the deep link resolves exact scene, v2 revision, region bounds, and discussion ID.
  const reopened = parseRegionDeepLink(committed[0].deepLinkUri);
  assert.ok(reopened);
  assert.equal(reopened.sceneId, 'scene-arch-1');
  assert.equal(reopened.versionSeq, 2);
  assert.deepEqual(reopened.region, { x: 420, y: 260, width: 310, height: 185 });
  assert.equal(reopened.discussionId, 'disc-204');

  // Invalid draft (empty discussion ID or non-positive region) fails validation without mutating committed links.
  assert.throws(() =>
    toCreateRegionLinkPayload({
      versionSeq: 2,
      discussionId: '   ',
      discussionTitle: 'Cancelled draft',
      region: { x: 10, y: 20, width: 100, height: 80 },
      nodeIds: [],
      note: '',
    }),
  );
  assert.throws(() =>
    toCreateRegionLinkPayload({
      versionSeq: 2,
      discussionId: 'disc-999',
      discussionTitle: 'Zero area',
      region: { x: 10, y: 20, width: 0, height: 80 },
      nodeIds: [],
      note: '',
    }),
  );
  assert.equal(committed.length, 1);
  assert.equal(committed[0].linkId, 'rl-persisted-1');
});
