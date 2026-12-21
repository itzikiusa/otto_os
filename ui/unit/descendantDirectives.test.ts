// Unit tests for OT-03.02: descendant directives, per-descendant adoption
// tracking, automatic review holds on stale/incompatible results, merge gating,
// explicit hold resolution, and safe JSON ledger persistence.
import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import {
  adoptionBadgeInfo,
  canMergeDescendant,
  createEmptyLedger,
  directiveTag,
  evaluateDescendantMergeGate,
  formatDirectivePrompt,
  formatDirectiveSummaryLine,
  hasPositiveAcknowledgement,
  issueDescendantDirective,
  loadDirectiveLedger,
  markDescendantAdoption,
  parseDirectiveLedger,
  reconcileDirectiveWithSnapshots,
  recordDirectiveDelivery,
  resolveHeldDescendant,
  saveDirectiveLedger,
  serializeDirectiveLedger,
  summarizeDirectiveCounts,
  type DescendantSnapshot,
} from '../src/modules/threads/descendantDirectives.ts';

function fourAgentRun(): DescendantSnapshot[] {
  return [
    { id: 'w1', title: 'Agent 1 · API', provider: 'claude', status: 'working', latestTurnId: 't1-1', latestTurnAt: '2026-12-20T10:00:00.000Z' },
    { id: 'w2', title: 'Agent 2 · UI', provider: 'codex', status: 'working', latestTurnId: 't2-1', latestTurnAt: '2026-12-20T10:00:00.000Z' },
    { id: 'w3', title: 'Agent 3 · Tests', provider: 'claude', status: 'working', latestTurnId: 't3-1', latestTurnAt: '2026-12-20T10:00:00.000Z' },
    { id: 'w4', title: 'Agent 4 · Docs', provider: 'gemini', status: 'working', latestTurnId: 't4-1', latestTurnAt: '2026-12-20T10:00:00.000Z' },
  ];
}

describe('OT-03.02: four-agent run with mid-run requirement change', () => {
  it('tracks adoption across 4 descendants, holds stale/incompatible results for review, and gates merge', () => {
    let ledger = createEmptyLedger();

    // Rev 1 issued to all 4 workers.
    const r1 = issueDescendantDirective(ledger, {
      parentThreadId: 'lead',
      instruction: 'Use offset pagination on /items.',
      descendants: fourAgentRun(),
      selectedIds: ['w1', 'w2', 'w3', 'w4'],
      directiveId: 'dir-1',
      issuedAt: '2026-12-20T10:01:00.000Z',
    });
    ledger = r1.ledger;
    assert.equal(r1.directive.revision, 1);
    assert.equal(r1.directive.supersedesDirectiveId, null);

    // All 4 adopt rev 1.
    ledger = reconcileDirectiveWithSnapshots(ledger, 'lead', 'dir-1', [
      { id: 'w1', title: 'Agent 1 · API', status: 'working', latestTurnId: 't1-2', latestTurnAt: '2026-12-20T10:02:00.000Z', latestOutputText: 'Adopted rev 1.' },
      { id: 'w2', title: 'Agent 2 · UI', status: 'working', latestTurnId: 't2-2', latestTurnAt: '2026-12-20T10:02:00.000Z', latestOutputText: 'Adopted rev 1.' },
      { id: 'w3', title: 'Agent 3 · Tests', status: 'working', latestTurnId: 't3-2', latestTurnAt: '2026-12-20T10:02:00.000Z', latestOutputText: 'Adopted rev 1.' },
      { id: 'w4', title: 'Agent 4 · Docs', status: 'working', latestTurnId: 't4-2', latestTurnAt: '2026-12-20T10:02:00.000Z', latestOutputText: 'Adopted rev 1.' },
    ], { nowIso: '2026-12-20T10:02:05.000Z' });

    // Mid-run requirement change -> rev 2 supersedes rev 1!
    const r2 = issueDescendantDirective(ledger, {
      parentThreadId: 'lead',
      instruction: 'Switch /items to cursor pagination and drop offset.',
      descendants: [
        { id: 'w1', title: 'Agent 1 · API', provider: 'claude', status: 'working', latestTurnId: 't1-2', latestTurnAt: '2026-12-20T10:02:00.000Z' },
        { id: 'w2', title: 'Agent 2 · UI', provider: 'codex', status: 'working', latestTurnId: 't2-2', latestTurnAt: '2026-12-20T10:02:00.000Z' },
        { id: 'w3', title: 'Agent 3 · Tests', provider: 'claude', status: 'working', latestTurnId: 't3-2', latestTurnAt: '2026-12-20T10:02:00.000Z' },
        { id: 'w4', title: 'Agent 4 · Docs', provider: 'gemini', status: 'working', latestTurnId: 't4-2', latestTurnAt: '2026-12-20T10:02:00.000Z' },
      ],
      selectedIds: ['w1', 'w2', 'w3', 'w4'],
      directiveId: 'dir-2',
      issuedAt: '2026-12-20T10:05:00.000Z',
    });
    ledger = r2.ledger;
    assert.equal(r2.directive.revision, 2);
    assert.equal(r2.directive.supersedesDirectiveId, 'dir-1');

    const tag2 = directiveTag(r2.directive);
    const prompt2 = formatDirectivePrompt(r2.directive, 'Pagination Lead');
    assert.match(prompt2, /\[Directive rev 2 · dir-2\]/);
    assert.match(prompt2, /supersedes dir-1/);

    // Simulate live progress:
    // - w1 & w2 adopt rev 2
    // - w3 is still working (pending)
    // - w4 finishes its turn on rev 1 BEFORE seeing rev 2 -> automatically held for review!
    ledger = reconcileDirectiveWithSnapshots(ledger, 'lead', 'dir-2', [
      {
        id: 'w1',
        title: 'Agent 1 · API',
        status: 'idle',
        turns: [
          { turnId: 'u1', role: 'user', text: `${tag2} Updated requirement...` },
          { turnId: 'a1', role: 'assistant', text: 'Adopted rev 2: switched /items to cursor pagination.', completedAt: '2026-12-20T10:06:00.000Z' },
        ],
      },
      {
        id: 'w2',
        title: 'Agent 2 · UI',
        status: 'idle',
        turns: [
          { turnId: 'u2', role: 'user', text: `${tag2} Updated requirement...` },
          { turnId: 'a2', role: 'assistant', text: 'Adopted rev 2: updated table pager to cursor tokens.', completedAt: '2026-12-20T10:06:10.000Z' },
        ],
      },
      {
        id: 'w3',
        title: 'Agent 3 · Tests',
        status: 'working',
        turns: [
          { turnId: 'u3', role: 'user', text: `${tag2} Updated requirement...` },
        ],
      },
      {
        id: 'w4',
        title: 'Agent 4 · Docs',
        status: 'idle',
        latestTurnId: 't4-3',
        latestTurnAt: '2026-12-20T10:05:02.000Z',
        latestOutputText: 'Documented offset pagination parameters for rev 1.',
        turns: [
          { turnId: 't4-3', role: 'assistant', text: 'Documented offset pagination parameters for rev 1.', completedAt: '2026-12-20T10:05:02.000Z' },
        ],
      },
    ], { nowIso: '2026-12-20T10:06:15.000Z' });

    const dir2 = ledger.byParent.lead[1];
    assert.equal(dir2.entries.w1.state, 'acknowledged');
    assert.equal(dir2.entries.w1.adoptedRevision, 2);
    assert.equal(dir2.entries.w2.state, 'acknowledged');
    assert.equal(dir2.entries.w3.state, 'pending');
    assert.equal(dir2.entries.w4.state, 'diverged');
    assert.equal(dir2.entries.w4.heldForReview, true);
    assert.equal(dir2.entries.w4.resultRevision, 1);

    const counts = summarizeDirectiveCounts(dir2);
    assert.deepEqual(
      { targeted: counts.targeted, adopted: counts.adopted, pending: counts.pending, heldForReview: counts.heldForReview },
      { targeted: 4, adopted: 2, pending: 1, heldForReview: 1 },
    );
    assert.equal(formatDirectiveSummaryLine(dir2), '2/4 adopted · 1 pending · 1 held for review');

    // Merge gate blocks w4 and whole run, allows w1 & w2!
    assert.equal(canMergeDescendant(dir2, 'w1'), true);
    assert.equal(canMergeDescendant(dir2, 'w2'), true);
    assert.equal(canMergeDescendant(dir2, 'w3'), false);
    assert.equal(canMergeDescendant(dir2, 'w4'), false);
    const runGate = evaluateDescendantMergeGate(dir2);
    assert.equal(runGate.allowed, false);
    assert.deepEqual(runGate.heldIds, ['w4']);
    assert.deepEqual(runGate.pendingIds, ['w3']);
  });

  it('detects explicit incompatibility in post-directive output and holds with danger tone', () => {
    let ledger = createEmptyLedger();
    const issued = issueDescendantDirective(ledger, {
      parentThreadId: 'lead',
      instruction: 'Remove legacy v1 endpoint.',
      descendants: fourAgentRun().slice(0, 2),
      selectedIds: ['w1', 'w2'],
      directiveId: 'dir-incompat',
      issuedAt: '2026-12-20T10:10:00.000Z',
    });
    ledger = issued.ledger;
    const tag = directiveTag(issued.directive);

    ledger = reconcileDirectiveWithSnapshots(ledger, 'lead', 'dir-incompat', [
      {
        id: 'w1',
        title: 'Agent 1 · API',
        status: 'idle',
        turns: [
          { turnId: 'u1', role: 'user', text: `${tag} Remove legacy v1 endpoint.` },
          { turnId: 'a1', role: 'assistant', text: 'Cannot adopt rev 1 because mobile clients still call v1.', completedAt: '2026-12-20T10:11:00.000Z' },
        ],
      },
      {
        id: 'w2',
        title: 'Agent 2 · UI',
        status: 'idle',
        turns: [
          { turnId: 'u2', role: 'user', text: `${tag} Remove legacy v1 endpoint.` },
          { turnId: 'a2', role: 'assistant', text: 'Adopted rev 1 and removed v1 calls.', completedAt: '2026-12-20T10:11:00.000Z' },
        ],
      },
    ]);

    const dir = ledger.byParent.lead[0];
    assert.equal(dir.entries.w1.state, 'incompatible');
    assert.equal(dir.entries.w1.heldForReview, true);
    assert.equal(adoptionBadgeInfo(dir.entries.w1, 1).tone, 'bad');
    assert.equal(adoptionBadgeInfo(dir.entries.w2, 1).tone, 'ok');
    assert.equal(canMergeDescendant(dir, 'w1'), false);
  });
});

describe('OT-03.02: selective targeting, delivery failures, and hold resolution', () => {
  it('marks unselected descendants as skipped and holds failed deliveries for review', () => {
    let ledger = createEmptyLedger();
    const issued = issueDescendantDirective(ledger, {
      parentThreadId: 'lead',
      instruction: 'Use strict schema validation.',
      descendants: fourAgentRun(),
      selectedIds: ['w1', 'w2'],
      directiveId: 'dir-partial',
      issuedAt: '2026-12-20T11:00:00.000Z',
    });
    ledger = issued.ledger;

    ledger = recordDirectiveDelivery(ledger, 'lead', 'dir-partial', [
      { descendantId: 'w1', ok: true },
      { descendantId: 'w2', ok: false, error: 'Session suspended' },
    ], '2026-12-20T11:00:01.000Z');

    const dir = ledger.byParent.lead[0];
    assert.equal(dir.entries.w1.state, 'pending');
    assert.equal(dir.entries.w1.deliveryStatus, 'delivered');
    assert.equal(dir.entries.w2.state, 'diverged');
    assert.equal(dir.entries.w2.heldForReview, true);
    assert.equal(dir.entries.w2.deliveryStatus, 'failed');
    assert.equal(dir.entries.w3.state, 'skipped');
    assert.equal(dir.entries.w4.state, 'skipped');
    assert.equal(adoptionBadgeInfo(dir.entries.w3, 1).tone, 'neutral');
    assert.equal(formatDirectiveSummaryLine(dir), '0/2 adopted · 1 pending · 1 held for review · 2 skipped');
  });

  it('supports approve, rerun, and discard hold resolutions cleanly', () => {
    let ledger = createEmptyLedger();
    const issued = issueDescendantDirective(ledger, {
      parentThreadId: 'lead',
      instruction: 'Use UTC timestamps everywhere.',
      descendants: fourAgentRun().slice(0, 3),
      selectedIds: ['w1', 'w2', 'w3'],
      directiveId: 'dir-res',
      issuedAt: '2026-12-20T12:00:00.000Z',
    });
    ledger = issued.ledger;
    ledger = markDescendantAdoption(ledger, 'lead', 'dir-res', 'w1', 'incompatible', { reason: 'Used local timezone' });
    ledger = markDescendantAdoption(ledger, 'lead', 'dir-res', 'w2', 'diverged', { reason: 'Finished on older rev' });
    ledger = markDescendantAdoption(ledger, 'lead', 'dir-res', 'w3', 'diverged', { reason: 'Stale output' });

    // 1. Approve w1 -> clears hold and unblocks merge.
    ledger = resolveHeldDescendant(ledger, 'lead', 'dir-res', 'w1', 'approve', '2026-12-20T12:05:00.000Z');
    // 2. Re-run w2 -> clears hold, sets pending + rerun_requested; still blocked until adopted.
    ledger = resolveHeldDescendant(ledger, 'lead', 'dir-res', 'w2', 'rerun', '2026-12-20T12:05:01.000Z');
    // 3. Discard w3 -> clears hold, marks discarded; merge stays blocked for discarded result.
    ledger = resolveHeldDescendant(ledger, 'lead', 'dir-res', 'w3', 'discard', '2026-12-20T12:05:02.000Z');

    const dir = ledger.byParent.lead[0];
    assert.equal(dir.entries.w1.heldForReview, false);
    assert.equal(dir.entries.w1.resolution, 'approved');
    assert.equal(canMergeDescendant(dir, 'w1'), true);

    assert.equal(dir.entries.w2.heldForReview, false);
    assert.equal(dir.entries.w2.state, 'pending');
    assert.equal(dir.entries.w2.resolution, 'rerun_requested');
    assert.equal(canMergeDescendant(dir, 'w2'), false);

    assert.equal(dir.entries.w3.heldForReview, false);
    assert.equal(dir.entries.w3.resolution, 'discarded');
    assert.equal(canMergeDescendant(dir, 'w3'), false);

    // Once w2 completes its re-run acknowledging rev 1, it transitions to acknowledged and unblocks!
    ledger = reconcileDirectiveWithSnapshots(ledger, 'lead', 'dir-res', [
      { id: 'w2', title: 'Agent 2 · UI', status: 'idle', latestTurnId: 't2-rerun', latestOutputText: 'Adopted rev 1 with UTC timestamps.' },
    ]);
    const afterRerun = ledger.byParent.lead[0];
    assert.equal(afterRerun.entries.w2.state, 'acknowledged');
    assert.equal(canMergeDescendant(afterRerun, 'w2'), true);
  });
});

describe('OT-03.02: safe JSON persistence', () => {
  it('round-trips a populated ledger and recovers safely from corrupt or invalid JSON', () => {
    const store = new Map<string, string>();
    const issued = issueDescendantDirective(createEmptyLedger(), {
      parentThreadId: 'p1',
      instruction: 'Keep API backward compatible.',
      descendants: fourAgentRun().slice(0, 2),
      selectedIds: ['w1', 'w2'],
      directiveId: 'dir-persist',
      issuedAt: '2026-12-20T13:00:00.000Z',
    });

    saveDirectiveLedger(issued.ledger, (k, v) => { store.set(k, v); });
    const reloaded = loadDirectiveLedger((k) => store.get(k) ?? null);
    assert.equal(reloaded.byParent.p1.length, 1);
    assert.equal(reloaded.byParent.p1[0].directiveId, 'dir-persist');
    assert.equal(reloaded.byParent.p1[0].entries.w1.state, 'pending');

    // Corrupt / malformed inputs never throw and fall back to empty ledger.
    assert.deepEqual(parseDirectiveLedger(null), createEmptyLedger());
    assert.deepEqual(parseDirectiveLedger('{not valid json'), createEmptyLedger());
    assert.deepEqual(parseDirectiveLedger('{"version":999,"byParent":{}}'), createEmptyLedger());
    assert.deepEqual(parseDirectiveLedger('[]'), createEmptyLedger());
    assert.equal(typeof serializeDirectiveLedger(reloaded), 'string');
  });
});

describe('OT-03.02 Round 2 regressions: positive acknowledgement & idempotent stale holds', () => {
  it('refuses to mark refusal outside narrow regex or unrelated later replies as acknowledged, and accepts genuine adoption', () => {
    let ledger = createEmptyLedger();
    const r1 = issueDescendantDirective(ledger, {
      parentThreadId: 'lead',
      instruction: 'Use offset pagination.',
      descendants: fourAgentRun().slice(0, 3),
      selectedIds: ['w1', 'w2', 'w3'],
      directiveId: 'dir-r1',
      issuedAt: '2026-12-20T14:00:00.000Z',
    });
    ledger = r1.ledger;

    // Issue rev 2 requiring cursor pagination.
    const r2 = issueDescendantDirective(ledger, {
      parentThreadId: 'lead',
      instruction: 'Switch to cursor pagination.',
      descendants: fourAgentRun().slice(0, 3),
      selectedIds: ['w1', 'w2', 'w3'],
      directiveId: 'dir-r2',
      issuedAt: '2026-12-20T14:05:00.000Z',
    });
    ledger = r2.ledger;
    const tag2 = directiveTag(r2.directive);

    // 1. Exact Codex refusal outside old regex vocabulary:
    //    "I will ignore this change and keep offset pagination."
    // 2. Unrelated later reply while still working ("Checking unrelated test flake") -> stays pending.
    // 3. Genuine positive acknowledgement tied to rev 2 -> acknowledged.
    assert.equal(hasPositiveAcknowledgement('I will ignore this change and keep offset pagination.', 2, 'dir-r2'), false);
    assert.equal(hasPositiveAcknowledgement('I did not adopt rev 2 yet.', 2, 'dir-r2'), false);
    assert.equal(hasPositiveAcknowledgement('Checking unrelated test flake.', 2, 'dir-r2'), false);
    assert.equal(hasPositiveAcknowledgement('Adopted rev 2: switched /items to cursor pagination.', 2, 'dir-r2'), true);

    ledger = reconcileDirectiveWithSnapshots(ledger, 'lead', 'dir-r2', [
      {
        id: 'w1',
        title: 'Agent 1 · API',
        status: 'idle',
        turns: [
          { turnId: 'u1', role: 'user', text: `${tag2} Switch to cursor pagination.` },
          { turnId: 'a1', role: 'assistant', text: 'I will ignore this change and keep offset pagination.', completedAt: '2026-12-20T14:06:00.000Z' },
        ],
      },
      {
        id: 'w2',
        title: 'Agent 2 · UI',
        status: 'working',
        turns: [
          { turnId: 'u2', role: 'user', text: `${tag2} Switch to cursor pagination.` },
          { turnId: 'a2', role: 'assistant', text: 'Still checking unrelated lint warning in button.css.', completedAt: '2026-12-20T14:06:05.000Z' },
        ],
      },
      {
        id: 'w3',
        title: 'Agent 3 · Tests',
        status: 'idle',
        turns: [
          { turnId: 'u3', role: 'user', text: `${tag2} Switch to cursor pagination.` },
          { turnId: 'a3', role: 'assistant', text: 'Adopted rev 2: updated tests for cursor pagination.', completedAt: '2026-12-20T14:06:10.000Z' },
        ],
      },
    ], { nowIso: '2026-12-20T14:06:15.000Z' });

    const dir2 = ledger.byParent.lead[1];
    assert.notEqual(dir2.entries.w1.state, 'acknowledged', 'refusal must never be marked acknowledged');
    assert.equal(dir2.entries.w1.state, 'incompatible');
    assert.equal(dir2.entries.w1.heldForReview, true);
    assert.equal(canMergeDescendant(dir2, 'w1'), false);

    assert.equal(dir2.entries.w2.state, 'pending', 'unrelated reply while still working stays pending');
    assert.equal(canMergeDescendant(dir2, 'w2'), false);

    assert.equal(dir2.entries.w3.state, 'acknowledged');
    assert.equal(dir2.entries.w3.adoptedRevision, 2);
    assert.equal(canMergeDescendant(dir2, 'w3'), true);

    // Once w2 finishes (idle) with that unrelated reply and still no positive ack, it is held for review.
    ledger = reconcileDirectiveWithSnapshots(ledger, 'lead', 'dir-r2', [
      {
        id: 'w2',
        title: 'Agent 2 · UI',
        status: 'idle',
        turns: [
          { turnId: 'u2', role: 'user', text: `${tag2} Switch to cursor pagination.` },
          { turnId: 'a2', role: 'assistant', text: 'Still checking unrelated lint warning in button.css.', completedAt: '2026-12-20T14:06:05.000Z' },
        ],
      },
    ], { nowIso: '2026-12-20T14:07:00.000Z' });
    const dir2After = ledger.byParent.lead[1];
    assert.equal(dir2After.entries.w2.state, 'diverged');
    assert.equal(dir2After.entries.w2.heldForReview, true);
    assert.equal(canMergeDescendant(dir2After, 'w2'), false);
  });

  it('keeps older-revision holds strictly idempotent across repeated identical snapshots so review panel settles', () => {
    let ledger = createEmptyLedger();
    const r1 = issueDescendantDirective(ledger, {
      parentThreadId: 'lead',
      instruction: 'Use offset pagination.',
      descendants: fourAgentRun().slice(0, 1),
      selectedIds: ['w1'],
      directiveId: 'dir-idem-1',
      issuedAt: '2026-12-20T15:00:00.000Z',
    });
    const r2 = issueDescendantDirective(r1.ledger, {
      parentThreadId: 'lead',
      instruction: 'Use cursor pagination.',
      descendants: fourAgentRun().slice(0, 1),
      selectedIds: ['w1'],
      directiveId: 'dir-idem-2',
      issuedAt: '2026-12-20T15:05:00.000Z',
    });
    ledger = r2.ledger;
    const tag2 = directiveTag(r2.directive);

    const staleSnap: DescendantSnapshot[] = [
      {
        id: 'w1',
        title: 'Agent 1 · API',
        provider: 'claude',
        status: 'idle',
        turns: [
          { turnId: 'u2', role: 'user', text: `${tag2} Use cursor pagination.` },
          { turnId: 'a-stale', role: 'assistant', text: 'Finished rev 1', completedAt: '2026-12-20T15:06:00.000Z' },
        ],
      },
    ];

    // First reconciliation places the hold.
    const afterFirst = reconcileDirectiveWithSnapshots(ledger, 'lead', 'dir-idem-2', staleSnap, {
      nowIso: '2026-12-20T15:06:05.000Z',
    });
    assert.notEqual(afterFirst, ledger);
    const heldEntry = afterFirst.byParent.lead[1].entries.w1;
    assert.equal(heldEntry.state, 'diverged');
    assert.equal(heldEntry.heldForReview, true);
    assert.equal(heldEntry.resultRevision, 1);
    assert.equal(heldEntry.observedTurnId, 'a-stale');

    // Repeated reconciliation with the exact same snapshot (even at a later wall clock) MUST return
    // the exact same ledger reference so reactive effects in DescendantDirectivePanel settle immediately!
    let writes = 0;
    let currentLedger = afterFirst;
    for (let cycle = 0; cycle < 5; cycle++) {
      const next = reconcileDirectiveWithSnapshots(currentLedger, 'lead', 'dir-idem-2', staleSnap, {
        nowIso: `2026-12-20T15:06:1${cycle}.000Z`,
      });
      if (next !== currentLedger) {
        writes++;
        currentLedger = next;
      }
    }
    assert.equal(writes, 0, 'repeated identical stale snapshot must never churn the ledger or loop effects');
    assert.equal(currentLedger, afterFirst);
  });
});
