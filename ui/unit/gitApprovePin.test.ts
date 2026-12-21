// An approval is pinned to the head that was read (G-368) and distinguishes
// unread vs reviewed-head-matched vs stale-head states (OT-14.01).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import { pinQuery } from '../src/modules/git/pr-since-review.ts';
import { approveConfirmText, unseenDetailText, unseenHead, unseenText } from '../src/modules/git/pr-merge-gate.ts';

const mergeModal = new URL('../src/modules/git/PrMergeModal.svelte', import.meta.url);

test('approve sends the read head; no head, no pin', () => {
  assert.equal(pinQuery('abc1234'), '?expected_head_sha=abc1234');
  assert.equal(pinQuery(''), '');
  assert.equal(pinQuery(null), '');
});

test('OT-14.01: three distinct states for unread, reviewed-matched, and pushed-stale PRs', () => {
  // 1. Opened from a list / Conversation without loading the diff
  const unread = unseenHead('aaaa11112222', null, null);
  assert.equal(unread.status, 'unread');
  assert.equal(unread.moved, false);
  assert.equal(unread.reviewedHead, null);
  assert.equal(unread.liveHead, 'aaaa11112222');
  assert.match(unseenText(unread), /not loaded/i);
  assert.match(unseenDetailText(unread), /haven’t loaded/i);
  assert.match(approveConfirmText('aaaa11112222', null), /diff not loaded here.*aaaa111/i);

  // 2. Opened after loading the diff at the matching head revision
  const matched = unseenHead('aaaa11112222', 'aaaa11112222', null);
  assert.equal(matched.status, 'matched');
  assert.equal(matched.moved, false);
  assert.equal(matched.reviewedHead, 'aaaa11112222');
  assert.equal(matched.liveHead, 'aaaa11112222');
  assert.match(unseenText(matched), /matches current head/i);
  assert.match(approveConfirmText('aaaa11112222', 'aaaa11112222'), /reviewed commit aaaa111/i);

  // 3. Opened after another push moved the PR head away from the reviewed revision
  const stale = unseenHead('bbbb99998888', 'aaaa11112222', null);
  assert.equal(stale.status, 'stale');
  assert.equal(stale.moved, true);
  assert.equal(stale.reviewedHead, 'aaaa11112222');
  assert.equal(stale.liveHead, 'bbbb99998888');
  assert.match(unseenText(stale), /count unknown/i);
  assert.match(approveConfirmText('bbbb99998888', 'aaaa11112222'), /pinned to reviewed commit aaaa111.*bbbb999/i);

  // All three states have distinct status tags and distinct headlines
  assert.equal(new Set([unread.status, matched.status, stale.status]).size, 3);
  assert.equal(new Set([unseenText(unread), unseenText(matched), unseenText(stale)]).size, 3);
});

test('OT-14.01: PrMergeModal.probe keeps stale-head protection by resetting ackUnseen and unseenCommits on head change', async () => {
  const heads = ['bbbb99998888', 'bbbb99998888'];
  const st = componentFunctions(mergeModal, ['probe'], {
    mergeAnyway: true,
    ackUnseen: true,
    unseenCommits: [{ sha: 'aaaa11112222', parents: [] }],
    liveDetail: null,
    probeTick: 0,
    headMoves: 0,
    liveHead: 'aaaa11112222',
    liveState: null,
    checks: null,
    readiness: null,
    headLoading: true,
    checksLoading: true,
    readinessLoading: true,
    checksError: false,
    readinessError: false,
    api: {
      get: async (p: string) => {
        if (p.endsWith('/checks')) return { ci: { state: 'success' }, checks: [] };
        if (p.endsWith('/readiness')) return { unpushed: 0 };
        return { head_sha: heads.shift(), state: 'open' };
      },
    },
  });

  await st.probe('repo-1', 42, () => true);
  assert.equal(st.liveHead, 'bbbb99998888');
  assert.equal(st.ackUnseen, false, 'moving head must require fresh unseen acknowledgement');
  assert.equal(st.unseenCommits, null, 'previous commit graph must be cleared for re-verification');
  assert.equal(unseenHead(st.liveHead, 'aaaa11112222', st.unseenCommits).status, 'stale');
  assert.equal(unseenHead(st.liveHead, 'bbbb99998888', st.unseenCommits).status, 'matched');
  assert.equal(unseenHead(st.liveHead, null, st.unseenCommits).status, 'unread');
});
