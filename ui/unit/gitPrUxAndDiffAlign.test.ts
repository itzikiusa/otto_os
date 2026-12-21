import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { DiffResp, FileDiff, Finding, PrChecksResp, PrDetail, Repo, ReviewComment } from '../src/lib/api/types';
import { HUNK_LINE_CAP, buildFileRows, estimateRow, isOverlayRow, lineAnchor } from '../src/lib/diff/diff-model.ts';
import {
  aiOverlayForFile,
  aiOverlayForLine,
  aiReviewTabIndicator,
  buildAiOverlayIndex,
  createFileAiOverlayMatcher,
  shouldRefreshOverlayForFindingEvent,
} from '../src/modules/git/diffAiOverlay.ts';
import {
  captureNoteAnchor,
  composerDraftKey,
  confirmReanchoredNote,
  findExactDraftBody,
  loadUnpublishedNotes,
  purgeFallbackDraftsForNote,
  reanchorNote,
  reanchorNotes,
  removeUnpublishedNote,
  resolveComposerOpenText,
  saveUnpublishedNotes,
  syncComposerDraftNote,
  type StorageLike,
} from '../src/modules/git/prNoteAnchors.ts';
import {
  PENDING_CHECKS_POLL_MS,
  classifyPrChecks,
  isChecksPending,
  isStaleChecksResponse,
  shouldPollChecks,
} from '../src/modules/git/prChecksState.ts';
import {
  focusPrKeyAction,
  focusPrRowKey,
  groupPrRowsByForge,
  orderedFocusPrRows,
  readFocusNavState,
  resetFocusNavState,
  resolveFocusPrAction,
  saveFocusNavState,
  stepFocusPrSelection,
  type FocusPrRow,
} from '../src/modules/git/focusPrHelpers.ts';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';

const { buildBlockLayout, buildFileBlock, shouldObserveDiffRow } = loadSource(
  new URL('../src/modules/git/diffBlockLayout.ts', import.meta.url),
  { '../../lib/diff/diff-model': { estimateRow, isOverlayRow } },
) as typeof import('../src/modules/git/diffBlockLayout.ts');

function makeFile(path: string, lines: { old: number | null; new: number | null; origin: 'context' | 'add' | 'del'; content: string }[], oldPath: string | null = null): FileDiff {
  return {
    path,
    old_path: oldPath,
    status: oldPath ? 'renamed' : 'modified',
    is_binary: false,
    hunks: [{
      header: '@@ -1,5 +1,5 @@',
      lines: lines.map((l) => ({ old_line: l.old, new_line: l.new, origin: l.origin, content: l.content })),
    }],
  } as unknown as FileDiff;
}

function makeFinding(over: Partial<Finding> & { id: string; path: string; line: number | null }): Finding {
  return {
    review_id: 'rev-1',
    severity: 'high',
    category: 'correctness',
    title: `Title ${over.id}`,
    body: `Body ${over.id}`,
    status: 'open',
    line_end: over.line,
    created_at: '2026-12-20T00:00:00Z',
    updated_at: '2026-12-20T00:00:00Z',
    ...over,
  } as unknown as Finding;
}

function makeDraftComment(over: Partial<ReviewComment> & { id: string; path: string | null; line: number | null }): ReviewComment {
  return {
    review_id: 'rev-1',
    severity: 'warn',
    body: `Draft ${over.id}`,
    state: 'draft',
    posted: false,
    created_at: '2026-12-20T00:00:00Z',
    ...over,
  };
}

// ── OT-14.30: Inline AI review cards promoted to overlay rows & alignment ───

test('OT-14.30: inline AI cards become measured overlay rows and stay aligned after expanding findings above viewport in unified & split modes', () => {
  const file = makeFile('src/service.ts', [
    { old: 1, new: 1, origin: 'context', content: 'export function run() {' },
    { old: null, new: 2, origin: 'add', content: '  const a = fetchA();' },
    { old: null, new: 3, origin: 'add', content: '  const b = fetchB();' },
    { old: null, new: 4, origin: 'add', content: '  const c = fetchC();' },
    { old: 5, new: 5, origin: 'context', content: '  return [a, b, c];' },
    { old: 6, new: 6, origin: 'context', content: '}' },
  ]);
  const findings = [
    makeFinding({ id: 'f0', path: 'src/service.ts', line: null }), // file-level
    makeFinding({ id: 'f1', path: 'src/service.ts', line: 2 }),
    makeFinding({ id: 'f2', path: 'src/service.ts', line: 3 }),
    makeFinding({ id: 'f3', path: 'src/service.ts', line: 4 }),
  ];
  const comments = [{
    id: 'c-later', path: 'src/service.ts', line: 6, side: 'new' as const, author: 'alice',
    body: 'Check return value', created_at: '2026-12-20T00:00:00Z', resolved: false, replies: [],
  }] as unknown as import('../src/lib/api/types').PrComment[];

  const aiIdx = buildAiOverlayIndex([], findings);

  for (const split of [false, true]) {
    for (const zoomScale of [1, 1.5]) {
      const rows = buildFileRows({
        file, eff: file, collapsed: false, first: true, split,
        fc: { anchored: new Map([['new:6', comments]]), unanchored: [] },
        uncapped: undefined, composer: null, loadError: undefined, forceFull: false, canLoad: false,
        aiForFile: aiOverlayForFile(aiIdx, file.path),
        aiForLine: (newL, oldL) => aiOverlayForLine(aiIdx, file.path, newL, oldL),
      });

      const measured = new Map<string, number>();
      // Simulate zoom-scaled line heights (e.g. 18px at 1x, 27px at 1.5x).
      for (const r of rows) {
        if (r.kind === 'line' || r.kind === 'split') measured.set(r.key, 18 * zoomScale);
        else if (r.kind === 'file') measured.set(r.key, 32 * zoomScale);
        else if (r.kind === 'hunk') measured.set(r.key, 22 * zoomScale);
      }
      const block = buildFileBlock(file.path, [], rows, false, measured);
      const layout = buildBlockLayout([block]);

      const overlaysBefore = layout.collectOverlays();
      assert.equal(overlaysBefore.length, 5, 'file-level AI + 3 line AI + 1 later comment must all be overlay rows');
      assert.equal(overlaysBefore[0].r.kind, 'fai');
      assert.equal(overlaysBefore[1].r.kind, 'ai');
      assert.equal(overlaysBefore[4].r.kind, 'comment');
      assert.ok(overlaysBefore.every((o) => isOverlayRow(o.r)));

      const laterCommentBefore = overlaysBefore[4];
      const line6Idx = layout.findLineRow(file.path, 6, 'new');
      assert.equal(laterCommentBefore.top, layout.offsetAt(line6Idx) + layout.heightAt(line6Idx));

      // Expand three long findings above the viewport.
      const deltas = [220, 310, 180];
      layout.addHeight(overlaysBefore[1].i, deltas[0]);
      layout.addHeight(overlaysBefore[2].i, deltas[1]);
      layout.addHeight(overlaysBefore[3].i, deltas[2]);

      const overlaysAfter = layout.collectOverlays();
      const laterCommentAfter = overlaysAfter[4];
      const expectedShift = deltas[0] + deltas[1] + deltas[2];
      assert.equal(laterCommentAfter.top, laterCommentBefore.top + expectedShift);
      assert.equal(
        laterCommentAfter.top,
        layout.offsetAt(line6Idx) + layout.heightAt(line6Idx),
        `comment overlay stays anchored directly below line 6 in split=${split} zoom=${zoomScale}`,
      );
    }
  }
});

test('OT-14.30: hunk cap expands when an inline AI finding sits past HUNK_LINE_CAP', () => {
  const bigLines = Array.from({ length: HUNK_LINE_CAP + 20 }, (_, i) => ({
    old: i + 1, new: i + 1, origin: 'context' as const, content: `line ${i + 1}`,
  }));
  const file = makeFile('src/huge.ts', bigLines);
  const aiIdx = buildAiOverlayIndex([], [makeFinding({ id: 'f-deep', path: 'src/huge.ts', line: HUNK_LINE_CAP + 10 })]);
  const rows = buildFileRows({
    file, eff: file, collapsed: false, first: true, split: false,
    fc: undefined, uncapped: undefined, composer: null, loadError: undefined, forceFull: false, canLoad: false,
    aiForFile: aiOverlayForFile(aiIdx, file.path),
    aiForLine: (newL, oldL) => aiOverlayForLine(aiIdx, file.path, newL, oldL),
  });
  assert.ok(rows.some((r) => r.kind === 'ai' && r.line === HUNK_LINE_CAP + 10));
});

test('OT-14.30: shouldObserveDiffRow always keeps overlay rows & overlay-bearing diffs observed even in desktop nowrap mode', () => {
  assert.equal(shouldObserveDiffRow({ wrapLines: false, isMobile: false, isOverlay: true, hasOverlays: false }), true);
  assert.equal(shouldObserveDiffRow({ wrapLines: false, isMobile: false, isOverlay: false, hasOverlays: true }), true);
  assert.equal(shouldObserveDiffRow({ wrapLines: true, isMobile: false, isOverlay: false, hasOverlays: false }), true);
  assert.equal(shouldObserveDiffRow({ wrapLines: false, isMobile: true, isOverlay: false, hasOverlays: false }), true);
  assert.equal(shouldObserveDiffRow({ wrapLines: false, isMobile: false, isOverlay: false, hasOverlays: false }), false);
});

test('OT-14.30: DiffViewer.onMeasure shifts scroller AND view.top synchronously when findings above viewport expand', () => {
  const file = makeFile('src/a.ts', [
    { old: 1, new: 1, origin: 'add', content: 'a' },
    { old: 2, new: 2, origin: 'add', content: 'b' },
  ]);
  const aiIdx = buildAiOverlayIndex([], [makeFinding({ id: 'f1', path: 'src/a.ts', line: 1 })]);
  const rows = buildFileRows({
    file, eff: file, collapsed: false, first: true, split: false,
    fc: undefined, uncapped: undefined, composer: null, loadError: undefined, forceFull: false, canLoad: false,
    aiForLine: (n, o) => aiOverlayForLine(aiIdx, file.path, n, o),
  });
  const block = buildFileBlock(file.path, [], rows, false, new Map());
  const layout = buildBlockLayout([block]);
  const aiOverlay = layout.collectOverlays()[0];
  const node = {} as Element;
  const rowMeta = new WeakMap<Element, { key: string; i: number }>([[node, { key: aiOverlay.r.key, i: aiOverlay.i }]]);
  const scroller = { scrollTop: 300 };
  const measured = new Map<string, number>();

  const st = componentFunctions(new URL('../src/modules/git/DiffViewer.svelte', import.meta.url), ['onMeasure'], {
    layout,
    view: { top: 200, h: 600 }, // anchor is below aiOverlay
    rowMeta,
    measured,
    activeScroller: () => scroller,
    measureFrame: 1, // suppress rAF scheduling in Node
    measureVersion: 0,
    requestAnimationFrame: () => 1,
  });

  const beforeH = layout.heightAt(aiOverlay.i);
  st.onMeasure([{ target: node, borderBoxSize: [{ blockSize: beforeH + 150 }] }]);
  assert.equal(layout.heightAt(aiOverlay.i), beforeH + 150);
  assert.equal(scroller.scrollTop, 450);
  assert.equal(st.view.top, 350);
});

// ── OT-14.16: Unpublished PR notes re-anchoring across rebase / move / ambiguity / delete ─

test('OT-14.16: captures reviewed head_sha, LEFT/RIGHT side, old/new lines, and re-anchors across file move', () => {
  const oldFile = makeFile('src/old-auth.ts', [
    { old: 10, new: 10, origin: 'context', content: 'function verify(tok: string) {' },
    { old: 11, new: null, origin: 'del', content: '  return legacyCheck(tok);' },
    { old: null, new: 11, origin: 'add', content: '  return strictCheck(tok);' },
    { old: 12, new: 12, origin: 'context', content: '}' },
  ]);
  const deletedNote = captureNoteAnchor({
    prKey: 'r1#7', headSha: 'aaaa1111', file: oldFile,
    line: oldFile.hunks[0].lines[1], body: 'Why remove legacy fallback?', now: 100,
  });
  assert.equal(deletedNote.head_sha, 'aaaa1111');
  assert.equal(deletedNote.side, 'LEFT');
  assert.equal(deletedNote.old_line, 11);
  assert.equal(deletedNote.new_line, null);
  assert.deepEqual(deletedNote.context_before, ['function verify(tok: string) {']);
  assert.deepEqual(deletedNote.context_after, ['}']);

  // Second head moves the file and shifts the hunk down by 20 lines.
  const movedDiff: DiffResp = {
    files: [makeFile('src/auth/verify.ts', [
      { old: 30, new: 30, origin: 'context', content: 'function verify(tok: string) {' },
      { old: 31, new: null, origin: 'del', content: '  return legacyCheck(tok);' },
      { old: null, new: 31, origin: 'add', content: '  return strictCheck(tok);' },
      { old: 32, new: 32, origin: 'context', content: '}' },
    ], 'src/old-auth.ts')],
  } as unknown as DiffResp;

  const res = reanchorNote(deletedNote, movedDiff, 'bbbb2222');
  assert.equal(res.status, 'moved');
  assert.equal(res.headChanged, true);
  assert.equal(res.target?.path, 'src/auth/verify.ts');
  assert.equal(res.target?.side, 'LEFT');
  assert.equal(res.target?.old_line, 31);
  assert.equal(res.target?.new_line, null);
  assert.equal(res.target?.renamed, true);

  const confirmed = confirmReanchoredNote(deletedNote, res.target!, 'bbbb2222', 200);
  assert.equal(confirmed.head_sha, 'bbbb2222');
  assert.equal(confirmed.path, 'src/auth/verify.ts');
  assert.equal(confirmed.side, 'LEFT');
  assert.equal(confirmed.old_line, 31);
});

test('OT-14.16: repeated identical line requires explicit confirmation when ambiguous, and never attaches to wrong side or deleted line', () => {
  const origFile = makeFile('src/handler.ts', [
    { old: 1, new: 1, origin: 'context', content: 'if (ok) {' },
    { old: null, new: 2, origin: 'add', content: '  retry();' },
    { old: 2, new: 3, origin: 'context', content: '}' },
  ]);
  const note = captureNoteAnchor({
    prKey: 'r1#9', headSha: '1111aaa', file: origFile,
    line: origFile.hunks[0].lines[1], body: 'Bound retry attempts',
  });
  assert.equal(note.side, 'RIGHT');

  // Rebase duplicates the exact same block twice -> ambiguous, must require confirmation!
  const dupDiff: DiffResp = {
    files: [makeFile('src/handler.ts', [
      { old: 1, new: 1, origin: 'context', content: 'if (ok) {' },
      { old: null, new: 2, origin: 'add', content: '  retry();' },
      { old: 2, new: 3, origin: 'context', content: '}' },
      { old: 10, new: 11, origin: 'context', content: 'if (ok) {' },
      { old: null, new: 12, origin: 'add', content: '  retry();' },
      { old: 11, new: 13, origin: 'context', content: '}' },
    ])],
  } as unknown as DiffResp;
  const ambig = reanchorNote(note, dupDiff, '2222bbb');
  assert.equal(ambig.status, 'ambiguous');
  assert.equal(ambig.target, null);
  assert.equal(ambig.candidates.length, 2);
  assert.deepEqual(ambig.candidates.map((c) => c.new_line), [2, 12]);

  // Deleting the line and putting a DIFFERENT statement at line 2 -> outdated (never silently attaches!).
  const replacedDiff: DiffResp = {
    files: [makeFile('src/handler.ts', [
      { old: 1, new: 1, origin: 'context', content: 'if (ok) {' },
      { old: null, new: 2, origin: 'add', content: '  abortRequest();' },
      { old: 2, new: 3, origin: 'context', content: '}' },
    ])],
  } as unknown as DiffResp;
  const outdated = reanchorNote(note, replacedDiff, '3333ccc');
  assert.equal(outdated.status, 'outdated');
  assert.equal(outdated.target, null);
  assert.match(outdated.reason, /different code/i);

  // Moving `retry();` to the LEFT (deleted) side ONLY -> outdated, NEVER crosses sides!
  const wrongSideDiff: DiffResp = {
    files: [makeFile('src/handler.ts', [
      { old: 1, new: 1, origin: 'context', content: 'if (ok) {' },
      { old: 2, new: null, origin: 'del', content: '  retry();' },
      { old: 3, new: 2, origin: 'context', content: '}' },
    ])],
  } as unknown as DiffResp;
  const sideGuard = reanchorNote(note, wrongSideDiff, '4444ddd');
  assert.equal(sideGuard.status, 'outdated');
  assert.equal(sideGuard.target, null);

  // Local storage round-trip + findExactDraftBody never surfaces outdated drafts onto a different line.
  const store = new Map<string, string>();
  const storage: StorageLike = {
    getItem: (k) => store.get(k) ?? null,
    setItem: (k, v) => { store.set(k, v); },
    removeItem: (k) => { store.delete(k); },
  };
  const synced = syncComposerDraftNote({
    notes: [], prKey: 'r1#9', headSha: '1111aaa', file: origFile,
    composer: { path: 'src/handler.ts', side: 'new', oldLine: null, newLine: 2 },
    body: 'Bound retry attempts',
  });
  assert.ok(synced && synced.length === 1);
  saveUnpublishedNotes('r1#9', synced!, storage);
  const loaded = loadUnpublishedNotes('r1#9', storage);
  assert.equal(loaded.length, 1);
  assert.equal(loaded[0].head_sha, '1111aaa');
  assert.equal(findExactDraftBody([outdated], 'src/handler.ts', 'new', null, 2), undefined);
});

// ── OT-14.18: Adaptive pending checks polling & missing required checks ─────

test('OT-14.18: shouldPollChecks polls only pending open PRs and stops on terminal states; stale-head check discards old heads', () => {
  assert.equal(PENDING_CHECKS_POLL_MS, 15_000);
  const openPr: Pick<PrDetail, 'state' | 'ci_status' | 'head_sha'> = { state: 'open', ci_status: 'pending', head_sha: 'abc1234' };
  const pendingChecks: PrChecksResp = {
    ci: { state: 'pending', total: 2, passed: 1, failed: 0, url: null },
    checks: [
      { name: 'unit', state: 'success' },
      { name: 'e2e', state: 'pending' },
    ],
  };
  const passedChecks: PrChecksResp = {
    ci: { state: 'success', total: 2, passed: 2, failed: 0, url: null },
    checks: [
      { name: 'unit', state: 'success' },
      { name: 'e2e', state: 'success' },
    ],
  };

  assert.equal(isChecksPending(pendingChecks), true);
  assert.equal(shouldPollChecks(openPr, pendingChecks), true);
  assert.equal(shouldPollChecks(openPr, passedChecks), false);
  assert.equal(shouldPollChecks({ ...openPr, state: 'merged' }, pendingChecks), false);
  assert.equal(shouldPollChecks({ ...openPr, ci_status: 'none' }, null), false);

  assert.equal(isStaleChecksResponse({ repoId: 'r1', number: 7, headSha: 'oldsha' }, { repoId: 'r1', number: 7, headSha: 'newsha' }), true);
  assert.equal(isStaleChecksResponse({ repoId: 'r1', number: 7, headSha: 'abc1234' }, { repoId: 'r1', number: 7, headSha: 'ABC1234' }), false);
});

test('OT-14.18: classifyPrChecks keeps missing required checks distinct from pending, failing and passing checks', () => {
  const pr = {
    head_sha: 'abc1234',
    merge_checks: [
      { key: 'required_check_security', label: 'Required check: security-scan', passed: false, detail: 'Expected — Waiting for status to be reported' },
      { key: 'ci/e2e', label: 'e2e', passed: false, detail: 'In progress' },
      { key: 'minimum_approvals', label: 'At least 1 approval', passed: false, detail: '0 of 1' },
    ],
  } as unknown as PrDetail;
  const checks: PrChecksResp = {
    ci: { state: 'pending', total: 3, passed: 1, failed: 1, url: null },
    checks: [
      { name: 'lint', state: 'failure', url: 'https://ci/lint' },
      { name: 'e2e', state: 'pending', url: 'https://ci/e2e' },
      { name: 'unit', state: 'success', url: 'https://ci/unit' },
    ],
  };

  const cls = classifyPrChecks(pr, checks);
  assert.deepEqual(cls.failing.map((c) => c.name), ['lint']);
  assert.deepEqual(cls.pending.map((c) => c.name), ['e2e']);
  assert.deepEqual(cls.passing.map((c) => c.name), ['unit']);
  // `e2e` is already in pending; `minimum_approvals` is not a CI check; `security-scan` is missing!
  assert.deepEqual(cls.missingRequired.map((m) => m.key), ['required_check_security']);
  assert.equal(cls.counts.missingRequired, 1);
  assert.equal(cls.counts.pending, 1);
});

test('OT-14.18: PrDetail.loadChecks quiet refresh transitions pending -> passed without wiping UI and discards old-head responses', async () => {
  const slowOld = deferred<PrChecksResp>();
  const pendingPayload: PrChecksResp = {
    ci: { state: 'pending', total: 1, passed: 0, failed: 0, url: null },
    checks: [{ name: 'build', state: 'pending' }],
  };
  const passedPayload: PrChecksResp = {
    ci: { state: 'success', total: 1, passed: 1, failed: 0, url: null },
    checks: [{ name: 'build', state: 'success' }],
  };
  const loadedEvents: unknown[] = [];
  let call = 0;
  const st = componentFunctions(new URL('../src/modules/git/PrDetail.svelte', import.meta.url), ['loadChecks'], {
    repoId: 'r1', number: 12, checksSeq: 0, disposed: false, checksLoading: false, checksError: null,
    pr: { number: 12, head_sha: 'sha-1', ci_status: 'pending' },
    checks: pendingPayload,
    forRow: (p: Record<string, unknown>) => ({ ...p, ci_status: st.checks?.ci.state }),
    onloaded: (p: unknown) => loadedEvents.push(p),
    loadErrorText: String,
    getCachedPrChecks: () => null,
    setCachedPrChecks() {},
    api: { bg: { get: () => (call++ === 0 ? Promise.resolve(passedPayload) : slowOld.promise) } },
  });

  // 1. Quiet refresh on fixed head transitions pending -> passed without clearing `checks`.
  const ok = await st.loadChecks('r1', 12, true, true);
  assert.equal(ok, true);
  assert.equal(st.checks.ci.state, 'success');
  assert.equal(loadedEvents.length, 1);

  // 2. Old-head response arriving after `pr.head_sha` advanced is discarded even without bumping checksSeq.
  const staleReq = st.loadChecks('r1', 12, true, true);
  st.pr = { number: 12, head_sha: 'sha-2', ci_status: 'pending' };
  slowOld.resolve({ ci: { state: 'failure', total: 1, passed: 0, failed: 1, url: null }, checks: [] });
  await staleReq;
  assert.equal(st.checks.ci.state, 'success', 'old-head failure must not overwrite current head state');
});

// ── OT-14.29: Persistent AI review tab with live status & unresolved count ─

test('OT-14.29: aiReviewTabIndicator reports running dot, deduplicated open count, blocker tone and accessible label', () => {
  const comments: ReviewComment[] = [
    makeDraftComment({ id: 'c1', path: 'src/a.ts', line: 10, body: 'Null dereference here', severity: 'bug' }),
    makeDraftComment({ id: 'c2', path: null, line: null, body: 'General review note', severity: 'warn' }),
    makeDraftComment({ id: 'c3', path: 'src/b.ts', line: 5, body: 'Already declined', state: 'declined' }),
  ];
  const findings: Finding[] = [
    // Duplicate of c1 on same path+line -> deduplicated!
    makeFinding({ id: 'f1', path: 'src/a.ts', line: 10, title: 'Null dereference', body: 'Null dereference here', severity: 'critical' }),
    makeFinding({ id: 'f2', path: 'src/c.ts', line: 22, title: 'Missing timeout', body: 'Add abort timeout', severity: 'medium' }),
    makeFinding({ id: 'f3', path: 'src/d.ts', line: 8, title: 'Resolved finding', body: 'Fixed', status: 'fixed' }),
  ];

  const completed = aiReviewTabIndicator('done', comments, findings);
  assert.equal(completed.running, false);
  assert.equal(completed.openCount, 3, 'c1 (deduped with f1) + c2 (unpathed) + f2');
  assert.equal(completed.hasBlocker, true);
  assert.equal(completed.tone, 'danger');
  assert.equal(completed.ariaSuffix, '3 open findings');

  const running = aiReviewTabIndicator('running', [], []);
  assert.equal(running.running, true);
  assert.equal(running.openCount, 0);
  assert.equal(running.tone, 'running');
  assert.equal(running.ariaSuffix, 'running');

  const clean = aiReviewTabIndicator('done', [], []);
  assert.equal(clean.openCount, 0);
  assert.equal(clean.tone, 'neutral');
  assert.equal(clean.ariaSuffix, '');
});

test('OT-14.29: PrDetail.selectTab switches directly to review from Files or Timeline without starting a second run', () => {
  const saved: Record<string, string> = {};
  const st = componentFunctions(new URL('../src/modules/git/PrDetail.svelte', import.meta.url), ['selectTab'], {
    activeTab: 'code',
    compactInfoOpen: true,
    tabKey: () => 'otto_pr_tab_r1_7',
    viewport: { isShort: false },
    localStorage: { setItem: (k: string, v: string) => { saved[k] = v; } },
  });
  st.selectTab('review');
  assert.equal(st.activeTab, 'review');
  assert.equal(st.compactInfoOpen, false);
  assert.equal(saved.otto_pr_tab_r1_7, 'review');
});

// ── OT-14.31: Open a known pull request from Focus inside Otto + keyboard nav ─

test('OT-14.31: Focus PR actions open mapped PRs inside Otto, fall back externally for unmapped providers, and preserve nav state', () => {
  resetFocusNavState();
  const repoGh = { id: 'repo-1', name: 'api', forge: 'github', provider: 'github' } as unknown as Repo;
  const repoUnmapped = { id: 'repo-2', name: 'legacy', forge: 'unrecognized', provider: null } as unknown as Repo;
  const rowMapped: FocusPrRow = {
    repo: repoGh,
    pr: { number: 42, title: 'Add retry guard', url: 'https://github.com/org/api/pull/42' } as FocusPrRow['pr'],
  };
  const rowUnmapped: FocusPrRow = {
    repo: repoUnmapped,
    pr: { number: 9, title: 'Legacy patch', url: 'https://custom.git/pr/9' } as FocusPrRow['pr'],
  };

  assert.deepEqual(resolveFocusPrAction(rowMapped, [repoGh, repoUnmapped]), {
    kind: 'otto',
    route: 'git/repo-1/pr/42',
  });
  assert.deepEqual(resolveFocusPrAction(rowUnmapped, [repoGh, repoUnmapped]), {
    kind: 'external',
    url: 'https://custom.git/pr/9',
  });
  assert.deepEqual(resolveFocusPrAction(rowMapped, [repoUnmapped]), {
    kind: 'external',
    url: 'https://github.com/org/api/pull/42',
  });

  // Nav state persistence across leaving and returning to Focus.
  saveFocusNavState({ prFilter: 'mine', activeKey: focusPrRowKey(rowMapped), scrollTop: 240 });
  assert.deepEqual(readFocusNavState(), { prFilter: 'mine', activeKey: 'repo-1#42', scrollTop: 240 });
  resetFocusNavState();
});

test('OT-14.31: j/k/Enter keyboard navigation traverses grouped Focus PRs in visual order and opens inside Otto', () => {
  const r1 = { id: 'r1', name: 'a', forge: 'github', provider: 'github' } as unknown as Repo;
  const r2 = { id: 'r2', name: 'b', forge: 'gitlab', provider: 'gitlab' } as unknown as Repo;
  const rows: FocusPrRow[] = [
    { repo: r1, pr: { number: 1, title: 'One', url: 'https://gh/1' } as FocusPrRow['pr'] },
    { repo: r2, pr: { number: 2, title: 'Two', url: 'https://gl/2' } as FocusPrRow['pr'] },
    { repo: r1, pr: { number: 3, title: 'Three', url: 'https://gh/3' } as FocusPrRow['pr'] },
  ];
  const groups = groupPrRowsByForge(rows);
  const ordered = orderedFocusPrRows(groups);
  const keys = ordered.map(focusPrRowKey);
  assert.deepEqual(keys, ['r1#1', 'r1#3', 'r2#2']);

  assert.equal(stepFocusPrSelection(keys, null, 1), 'r1#1');
  assert.equal(stepFocusPrSelection(keys, 'r1#1', 1), 'r1#3');
  assert.equal(stepFocusPrSelection(keys, 'r1#3', 1), 'r2#2');
  assert.equal(stepFocusPrSelection(keys, 'r2#2', 1), 'r2#2', 'clamps at bottom');
  assert.equal(stepFocusPrSelection(keys, 'r2#2', -1), 'r1#3');

  assert.equal(focusPrKeyAction({ key: 'j' }), 'next');
  assert.equal(focusPrKeyAction({ key: 'k' }), 'prev');
  assert.equal(focusPrKeyAction({ key: 'Enter' }), 'open');
  assert.equal(focusPrKeyAction({ key: 'j', metaKey: true }), null);
  assert.equal(focusPrKeyAction({ key: 'j', target: { tagName: 'INPUT' } as unknown as EventTarget }), null);
  assert.equal(
    focusPrKeyAction({
      key: 'Enter',
      target: { tagName: 'BUTTON', closest: (s: string) => (s.includes('not(.fx-pr-title)') ? {} : null) } as unknown as EventTarget,
    }),
    null,
    'Enter on external-link or secondary button is not hijacked',
  );

  // Verify FocusView.openFocusPr & onFocusKeydown wiring directly via componentFunctions.
  const routes: string[] = [];
  const externals: string[] = [];
  let prevented = 0;
  const fv = componentFunctions(new URL('../src/modules/git/FocusView.svelte', import.meta.url), ['openFocusPr', 'onFocusKeydown'], {
    prFilter: 'mine',
    focusedPrKey: null,
    focusMainEl: { scrollTop: 120, querySelector: () => null },
    orderedPrRows: ordered,
    orderedPrKeys: keys,
    git: { allRepos: [r1, r2] },
    router: { go: (p: string) => routes.push(p) },
    openExternal: (u: string) => externals.push(u),
    focusPrRowKey,
    saveFocusNavState,
    resolveFocusPrAction,
    focusPrKeyAction,
    stepFocusPrSelection,
    requestAnimationFrame: () => 0,
  });

  fv.onFocusKeydown({ key: 'j', preventDefault: () => { prevented++; } });
  assert.equal(fv.focusedPrKey, 'r1#1');
  fv.onFocusKeydown({ key: 'j', preventDefault: () => { prevented++; } });
  assert.equal(fv.focusedPrKey, 'r1#3');
  fv.onFocusKeydown({ key: 'Enter', preventDefault: () => { prevented++; } });
  assert.deepEqual(routes, ['git/r1/pr/3']);
  assert.deepEqual(externals, []);
  assert.equal(prevented, 3);
  assert.equal(readFocusNavState().activeKey, 'r1#3');
  assert.equal(readFocusNavState().scrollTop, 120);
  resetFocusNavState();
});

// ── Round 2 Regressions (OT-14.30, OT-14.16, OT-14.18, OT-14.29) ───────────

test('OT-14.30 regression: replacing old line 5 with new line 5 emits ONE AI card on the new side in both unified & split at both zoom levels', () => {
  const file = makeFile('a.ts', [
    { old: 4, new: 4, origin: 'context', content: 'function calc(x: number) {' },
    { old: 5, new: null, origin: 'del', content: '  return x + 1;' },
    { old: null, new: 5, origin: 'add', content: '  return x * 2;' },
    { old: 6, new: 6, origin: 'context', content: '}' },
    { old: 9, new: null, origin: 'del', content: '// removed helper only on old side' },
  ]);
  const findings = [
    makeFinding({ id: 'f-line5', path: 'a.ts', line: 5 }),
    makeFinding({ id: 'f-old9', path: 'a.ts', line: 9 }),
  ];
  const aiIdx = buildAiOverlayIndex([], findings);
  const matcher = createFileAiOverlayMatcher(aiIdx, file);

  // Direct matcher disambiguates replacement line 5: new side ONLY, never deleted old side.
  assert.deepEqual(matcher(5, null).map((x) => x.id), ['f-line5']);
  assert.deepEqual(matcher(null, 5), [], 'deleted old line 5 must NOT duplicate head finding at new line 5');
  assert.deepEqual(aiOverlayForLine(aiIdx, 'a.ts', null, 5, file), []);
  assert.deepEqual(aiOverlayForLine(aiIdx, 'a.ts', 5, null, file).map((x) => x.id), ['f-line5']);
  // Pure deletion at old line 9 (no new line 9 in file) still falls back to old side.
  assert.deepEqual(matcher(null, 9).map((x) => x.id), ['f-old9']);

  for (const split of [false, true]) {
    for (const zoomScale of [1, 1.5]) {
      const rows = buildFileRows({
        file, eff: file, collapsed: false, first: true, split,
        fc: undefined, uncapped: undefined, composer: null, loadError: undefined, forceFull: false, canLoad: false,
        aiForFile: aiOverlayForFile(aiIdx, file.path),
        aiForLine: matcher,
      });

      const line5AiRows = rows.filter((r): r is Extract<typeof r, { kind: 'ai' }> => r.kind === 'ai' && r.line === 5);
      assert.equal(line5AiRows.length, 1, `exactly ONE AI card for replacement line 5 in split=${split}`);
      assert.equal(line5AiRows[0].side, 'new', `card stays on new side in split=${split}`);

      const old9AiRows = rows.filter((r): r is Extract<typeof r, { kind: 'ai' }> => r.kind === 'ai' && r.line === 9);
      assert.equal(old9AiRows.length, 1, `pure-deleted old line 9 keeps its single fallback card in split=${split}`);
      assert.equal(old9AiRows[0].side, 'old');

      const measured = new Map<string, number>();
      for (const r of rows) {
        if (r.kind === 'line' || r.kind === 'split') measured.set(r.key, 18 * zoomScale);
        else if (r.kind === 'file') measured.set(r.key, 32 * zoomScale);
        else if (r.kind === 'hunk') measured.set(r.key, 22 * zoomScale);
      }
      const layout = buildBlockLayout([buildFileBlock(file.path, [], rows, false, measured)]);
      const overlays = layout.collectOverlays();
      assert.equal(overlays.length, 2, `exactly 2 overlay rows total (no duplicate on del row) in split=${split} zoom=${zoomScale}`);
      const newLine5Idx = layout.findLineRow('a.ts', 5, 'new');
      assert.equal(overlays[0].i, newLine5Idx + 1, `AI card sits directly below new line 5 row in split=${split}`);
      assert.equal(
        overlays[0].top,
        layout.offsetAt(newLine5Idx) + layout.heightAt(newLine5Idx),
        `click target alignment holds at zoom=${zoomScale} split=${split}`,
      );
    }
  }
});

test('OT-14.16 regression: close, push replacing line 5, reopen and discard never leak outdated body from composerDrafts', () => {
  const fileAtA = makeFile('p.ts', [
    { old: 4, new: 4, origin: 'context', content: 'function run() {' },
    { old: null, new: 5, origin: 'add', content: '  const token = rawToken();' },
    { old: 6, new: 6, origin: 'context', content: '}' },
  ]);
  const fileAtB = makeFile('p.ts', [
    { old: 4, new: 4, origin: 'context', content: 'function run() {' },
    { old: null, new: 5, origin: 'add', content: '  return computeTotallyDifferent();' },
    { old: 6, new: 6, origin: 'context', content: '}' },
  ]);
  const diffB: DiffResp = { files: [fileAtB] };
  const prKey = 'r1#7';
  const composerAt5 = { path: 'p.ts', side: 'new' as const, oldLine: null, newLine: 5, line: 5 };

  // 1. Type draft on new-side line 5 at head A, then close composer.
  const notesAtA = syncComposerDraftNote({
    notes: [], prKey, headSha: 'aaaa1111', file: fileAtA, composer: composerAt5, body: 'Validate token before use',
  })!;
  assert.equal(notesAtA.length, 1);
  // Even if a stale entry existed in composerDrafts (e.g. from head A or unversioned key):
  const composerDrafts = new Map<string, string>([
    [composerDraftKey(prKey, composerAt5, 'aaaa1111'), 'Validate token before use'],
    [composerDraftKey(prKey, composerAt5), 'Validate token before use'],
  ]);

  // 2. Push B replaces line 5 with unrelated text -> reanchorNotes classifies it as outdated.
  const reanchoredAtB = reanchorNotes(notesAtA, diffB, 'bbbb2222');
  assert.equal(reanchoredAtB[0].status, 'outdated');
  assert.equal(findExactDraftBody(reanchoredAtB, 'p.ts', 'new', null, 5), undefined);

  // 3. Reopen new line 5 via DiffViewer.gutterClick -> MUST open empty, NOT copy stale draft!
  const dv = componentFunctions(new URL('../src/modules/git/DiffViewer.svelte', import.meta.url), ['gutterClick'], {
    prMode: true,
    stateKey: prKey,
    diffHead: 'bbbb2222',
    onAddComment: async () => {},
    vs: { composer: null },
    composerText: '',
    keepComposerText: false,
    reanchoredNotes: reanchoredAtB,
    composerDrafts,
    lineAnchor,
    composerDraftKey,
    resolveComposerOpenText,
    patchVs: (p: { composer?: unknown }) => { dv.vs = { ...dv.vs, ...p }; },
  });
  dv.gutterClick('p.ts', fileAtB.hunks[0].lines[1]);
  assert.equal(dv.composerText, '', 'reopening replaced line 5 must NOT populate outdated body');

  // 4. Empty composer sync at head B must neither persist old body onto B nor silently delete head-A outdated note.
  const syncedAfterReopen = syncComposerDraftNote({
    notes: notesAtA, prKey, headSha: 'bbbb2222', file: fileAtB, composer: composerAt5, body: dv.composerText,
  });
  assert.equal(syncedAfterReopen, null, 'opening empty composer on new head preserves outdated note in banner without attaching it');

  // 5. Discard removes both the unpublished note AND any fallback composerDrafts cache entries.
  purgeFallbackDraftsForNote(composerDrafts, prKey, notesAtA[0]);
  const afterDiscard = removeUnpublishedNote(notesAtA, notesAtA[0].id);
  assert.equal(afterDiscard.length, 0);
  assert.equal(composerDrafts.size, 0, 'discard must invalidate fallback draft cache');

  // 6. Reopen after discard still produces empty text.
  assert.equal(
    resolveComposerOpenText({
      prMode: true, stateKey: prKey, reanchored: [], fallbackDrafts: composerDrafts,
      fallbackKey: composerDraftKey(prKey, composerAt5, 'bbbb2222'), composer: composerAt5,
    }),
    '',
  );
});

test('OT-14.18 regression: GitLab not_approved and GitHub mixed branch_protection are never classified as missing CI checks', () => {
  // Exact Codex reproduction: GitLab `not_approved` with zero CI checks reported.
  const gitlabPr = {
    head_sha: 'abc1234',
    merge_checks: [
      { key: 'approvals', label: 'All required approvals given', passed: false, detail: null },
    ],
  } as unknown as PrDetail;
  const noChecks: PrChecksResp = { ci: { state: 'none', total: 0, passed: 0, failed: 0, url: null }, checks: [] };
  const gitlabCls = classifyPrChecks(gitlabPr, noChecks);
  assert.deepEqual(gitlabCls.missingRequired, [], 'GitLab approval rule must NOT appear as missing CI check');

  // GitHub mixed branch_protection blocker + non-required unstable check summary must stay out of missingRequired.
  const githubMixedPr = {
    head_sha: 'abc1234',
    merge_checks: [
      { key: 'branch_protection', label: 'Branch protection rules satisfied', passed: false, detail: 'Required reviews or required checks are missing' },
      { key: 'checks', label: 'All checks have passed', passed: false, detail: 'Some non-required checks are failing or pending' },
    ],
  } as unknown as PrDetail;
  const ghCls = classifyPrChecks(githubMixedPr, noChecks);
  assert.deepEqual(ghCls.missingRequired, [], 'mixed branch-protection & non-required summaries must NOT appear as missing CI checks');

  // Combined payload: GitLab approval + running pipeline/pending build + genuinely missing required CI check.
  const mixedPr = {
    head_sha: 'abc1234',
    merge_checks: [
      { key: 'approvals', label: 'All required approvals given', passed: false, detail: null },
      { key: 'pipeline', label: 'Pipeline succeeded', passed: false, detail: 'Still running' },
      { key: 'required_check:security-scan', label: 'Required check: security-scan', passed: false, detail: 'Expected — Waiting for status to be reported' },
    ],
  } as unknown as PrDetail;
  const withPending: PrChecksResp = {
    ci: { state: 'pending', total: 1, passed: 0, failed: 0, url: null },
    checks: [{ name: 'ci/build', state: 'pending', url: 'https://ci/build' }],
  };
  const combinedCls = classifyPrChecks(mixedPr, withPending);
  assert.deepEqual(combinedCls.pending.map((c) => c.name), ['ci/build']);
  assert.deepEqual(combinedCls.missingRequired.map((m) => m.key), ['required_check:security-scan']);
});

test('OT-14.29 regression: findingBus triage update transitions open finding -> fixed and clears AI review tab indicator without review_changed', () => {
  const openFinding = makeFinding({ id: 'f-1', path: 'src/a.ts', line: 10, severity: 'high', status: 'open' });
  const fixedFinding = { ...openFinding, status: 'fixed' as const };

  // Initial state: 1 open finding -> indicator shows 1 danger badge.
  const before = aiReviewTabIndicator('done', [], [openFinding]);
  assert.equal(before.openCount, 1);
  assert.equal(before.tone, 'danger');
  assert.equal(before.ariaSuffix, '1 open finding');

  // findingBus ticks for matching reviewId (no review_changed event, no second review run).
  assert.equal(shouldRefreshOverlayForFindingEvent('rev-42', 'rev-42', 0), false, 'ignores initial tick 0');
  assert.equal(shouldRefreshOverlayForFindingEvent('rev-42', 'rev-99', 1), false, 'ignores other reviews');
  assert.equal(shouldRefreshOverlayForFindingEvent('rev-42', 'rev-42', 1), true, 'refreshes matching review on findingBus tick');
  assert.equal(shouldRefreshOverlayForFindingEvent(null, 'rev-42', 1), true, 'loads when reviewId was not yet populated');

  // After findings refresh with fixed status, indicator clears to 0 immediately.
  const after = aiReviewTabIndicator('done', [], [fixedFinding]);
  assert.equal(after.openCount, 0);
  assert.equal(after.hasBlocker, false);
  assert.equal(after.tone, 'neutral');
  assert.equal(after.ariaSuffix, '');
});
