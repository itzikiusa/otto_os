// Thorough unit tests for:
// - OT-03.30: Keep the previous file search when a turn opens a filtered-out change
//   (changesFilterState.ts)
// - OT-13.26: Preserve the distinction between staged, unstaged and agent-owned
//   edits when opening a PR from Threads (changesOwnership.ts, prScopePreview.ts)
import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import type { DiffResp, FileChange } from '../src/lib/api/types';
import {
  captureFilterAnchor,
  dismissSuspendedFilter,
  filterChangeRows,
  openFocusedFile,
  reconcileSelection,
  restoreSuspendedFilter,
  updateUserFilterQuery,
  type FileFilterState,
} from '../src/modules/threads/changesFilterState.ts';
import {
  analyzeChangesOwnership,
  cleanAgentPathsToStage,
  defaultWorkingDiffSide,
  groupWorkingRows,
  normalizeRepoRelativePath,
  normalizeWorkingChanges,
  ownershipLabel,
  parsePatchLineRanges,
  planDiscardAction,
  planStageAction,
  resolveWorkingDiffTarget,
  type AgentEditSource,
} from '../src/modules/threads/changesOwnership.ts';
import {
  buildPrScopePreview,
  clearPendingPrScopeSelection,
  extractHunkBytes,
  formatBytes,
  peekPendingPrScopeSelection,
  resolvePrComparisonTarget,
  setPendingPrScopeSelection,
  validatePrScopeTransition,
} from '../src/modules/threads/prScopePreview.ts';

describe('OT-03.30: preserve previous file search when a turn opens a filtered-out change', () => {
  const rows = [
    { path: 'src/auth.ts' },
    { path: 'src/auth.test.ts' },
    { path: 'src/billing.ts' },
    { path: 'src/billing.test.ts' },
    { path: 'src/router.test.ts' },
  ];

  it('filters to tests, opens a filtered-out source file from a turn, and restores query, selection, and scroll on Back', () => {
    const initial: FileFilterState = {
      query: 'test',
      selectedPath: 'src/billing.test.ts',
      suspended: null,
    };

    const filteredBefore = filterChangeRows(rows, initial.query);
    assert.deepEqual(
      filteredBefore.map((r) => r.path),
      ['src/auth.test.ts', 'src/billing.test.ts', 'src/router.test.ts'],
    );

    // Turn clicks `src/auth.ts`, which is hidden by the active "test" query.
    const opened = openFocusedFile(initial, {
      targetPath: 'src/auth.ts',
      rows,
      filesScrollTop: 72,
      diffScrollTop: 418,
    });
    assert.equal(opened.query, '');
    assert.equal(opened.selectedPath, 'src/auth.ts');
    assert.ok(opened.suspended);
    assert.equal(opened.suspended.query, 'test');
    assert.equal(opened.suspended.selectedPath, 'src/billing.test.ts');
    assert.equal(opened.suspended.filesScrollTop, 72);
    assert.equal(opened.suspended.diffScrollTop, 418);
    assert.equal(opened.suspended.revealedPath, 'src/auth.ts');

    // User clicks Back: original query, selected test file, and both scroll offsets restore.
    const restored = restoreSuspendedFilter(opened, rows);
    assert.equal(restored.state.query, 'test');
    assert.equal(restored.state.selectedPath, 'src/billing.test.ts');
    assert.equal(restored.state.suspended, null);
    assert.deepEqual(restored.scroll, {
      filesScrollTop: 72,
      diffScrollTop: 418,
      targetPath: 'src/billing.test.ts',
    });
  });

  it('preserves the original anchor if a turn opens a second hidden file before going Back', () => {
    const first = openFocusedFile(
      { query: 'test', selectedPath: 'src/router.test.ts', suspended: null },
      { targetPath: 'src/auth.ts', rows, filesScrollTop: 55, diffScrollTop: 290 },
    );
    const second = openFocusedFile(first, {
      targetPath: 'src/billing.ts',
      rows,
      filesScrollTop: 0,
      diffScrollTop: 12,
    });

    assert.equal(second.selectedPath, 'src/billing.ts');
    assert.equal(second.suspended?.query, 'test');
    assert.equal(second.suspended?.selectedPath, 'src/router.test.ts');
    assert.equal(second.suspended?.filesScrollTop, 55);
    assert.equal(second.suspended?.diffScrollTop, 290);
    assert.equal(second.suspended?.revealedPath, 'src/billing.ts');

    const restored = restoreSuspendedFilter(second, rows);
    assert.equal(restored.state.query, 'test');
    assert.equal(restored.state.selectedPath, 'src/router.test.ts');
    assert.equal(restored.scroll?.diffScrollTop, 290);
  });

  it('keeps an active filter untouched when the turn-focused file already matches the query', () => {
    const state: FileFilterState = { query: 'test', selectedPath: 'src/auth.test.ts', suspended: null };
    const next = openFocusedFile(state, {
      targetPath: 'src/router.test.ts',
      rows,
      filesScrollTop: 20,
      diffScrollTop: 100,
    });
    assert.equal(next.query, 'test');
    assert.equal(next.selectedPath, 'src/router.test.ts');
    assert.equal(next.suspended, null);
  });

  it('preserves query, selection, and scroll through ambiguous-path disambiguation via captureFilterAnchor', () => {
    const beforeAsk: FileFilterState = { query: 'test', selectedPath: 'src/auth.test.ts', suspended: null };
    const anchor = captureFilterAnchor(beforeAsk, { filesScrollTop: 34, diffScrollTop: 512 });
    assert.ok(anchor);

    // Picker temporarily clears selectedPath while waiting for the user's pick.
    const duringAsk: FileFilterState = { query: 'test', selectedPath: null, suspended: null };
    const picked = openFocusedFile(duringAsk, {
      targetPath: 'src/billing.ts',
      rows,
      filesScrollTop: 0,
      diffScrollTop: 0,
      preCapturedAnchor: anchor,
    });

    assert.equal(picked.query, '');
    assert.equal(picked.selectedPath, 'src/billing.ts');
    assert.equal(picked.suspended?.selectedPath, 'src/auth.test.ts');
    assert.equal(picked.suspended?.filesScrollTop, 34);
    assert.equal(picked.suspended?.diffScrollTop, 512);
  });

  it('restores query safely when the previously selected file no longer exists without applying stale diff scroll', () => {
    const opened = openFocusedFile(
      { query: 'test', selectedPath: 'src/billing.test.ts', suspended: null },
      { targetPath: 'src/auth.ts', rows, filesScrollTop: 64, diffScrollTop: 300 },
    );
    const shrunkRows = rows.filter((r) => r.path !== 'src/billing.test.ts');
    const restored = restoreSuspendedFilter(opened, shrunkRows);

    assert.equal(restored.state.query, 'test');
    assert.equal(restored.state.selectedPath, 'src/auth.test.ts');
    assert.equal(restored.scroll?.filesScrollTop, 64);
    assert.equal(restored.scroll?.diffScrollTop, null);
    assert.equal(restored.scroll?.targetPath, 'src/auth.test.ts');
  });

  it('clears the suspended search on manual query edit or explicit dismiss, and reconciles selection cleanly', () => {
    const opened = openFocusedFile(
      { query: 'test', selectedPath: 'src/auth.test.ts', suspended: null },
      { targetPath: 'src/auth.ts', rows, filesScrollTop: 10, diffScrollTop: 80 },
    );
    const dismissed = dismissSuspendedFilter(opened);
    assert.equal(dismissed.suspended, null);
    assert.equal(dismissed.selectedPath, 'src/auth.ts');

    const edited = updateUserFilterQuery(opened, 'billing');
    assert.equal(edited.query, 'billing');
    assert.equal(edited.suspended, null);

    assert.equal(reconcileSelection(rows, 'src/billing.ts'), 'src/billing.ts');
    assert.equal(reconcileSelection(rows, 'src/deleted.ts'), 'src/auth.ts');
    assert.equal(reconcileSelection([], 'src/auth.ts'), null);
  });
});

describe('OT-13.26: preserve staged, unstaged, and agent-owned distinction when opening a PR from Threads', () => {
  const repoPath = '/Users/dev/project';

  const makeChange = (
    path: string,
    opts: Partial<FileChange> = {},
  ): FileChange => ({
    path,
    orig_path: null,
    kind: 'modified',
    staged: false,
    unstaged: true,
    ...opts,
  });

  it('one file with a staged human hunk plus two unstaged agent edits: flags ambiguous ownership, previews exact bytes, and keeps unrelated staging unchanged', () => {
    const changes: FileChange[] = [
      // Mixed file: human staged hunk + unstaged edits from two agents
      makeChange('src/payment.ts', { staged: true, unstaged: true, xy: 'MM' }),
      // Unrelated staged local fix in another file
      makeChange('src/config.ts', { staged: true, unstaged: false, xy: 'M ' }),
      // Clean unstaged edit by this thread's agent only
      makeChange('src/receipt.ts', { staged: false, unstaged: true, xy: ' M' }),
    ];

    const agentSources: AgentEditSource[] = [
      {
        sessionId: 'thread-current',
        ownerKey: 'claude:t1',
        title: 'Checkout fix',
        cwd: repoPath,
        isCurrentThread: true,
        edits: [
          {
            filePath: 'src/payment.ts',
            patch: [
              '@@ -20,2 +20,4 @@',
              ' const fee = 0;',
              '+const retry = 3;',
              '+const timeoutMs = 5000;',
              ' return fee;',
            ].join('\n'),
          },
          {
            filePath: 'src/receipt.ts',
            patch: '@@ -1,1 +1,2 @@\n export const ok = true;\n+export const id = 1;',
          },
        ],
      },
      {
        sessionId: 'thread-sibling',
        ownerKey: 'codex:t2',
        title: 'Metrics agent',
        cwd: repoPath,
        isCurrentThread: false,
        edits: [
          {
            filePath: '/Users/dev/project/src/payment.ts',
            patch: [
              '@@ -21,2 +21,3 @@',
              ' const retry = 3;',
              '+trackRetry(retry);',
              ' return fee;',
            ].join('\n'),
          },
        ],
      },
    ];

    const analysis = analyzeChangesOwnership({ changes, repoPath, agentSources });
    assert.equal(analysis.needsDisclosure, true);
    assert.equal(analysis.counts.stagedOnly, 1);
    assert.equal(analysis.counts.mixed, 1);
    assert.equal(analysis.counts.unstagedOnly, 1);
    assert.equal(analysis.counts.thisAgent, 1);
    assert.equal(analysis.counts.localOnly, 1);
    assert.equal(analysis.counts.ambiguous, 1);

    const mixedRow = analysis.byPath.get('src/payment.ts')!;
    assert.equal(mixedRow.stageState, 'mixed');
    assert.equal(mixedRow.ownershipKind, 'mixed-staged-agent');
    assert.equal(mixedRow.ambiguousOwnership, true);
    assert.equal(mixedRow.owners.length, 2);
    assert.deepEqual(mixedRow.overlapRange, { start: 22, end: 22 });
    assert.match(mixedRow.ambiguousReason ?? '', /Staged changes plus unstaged edits from 2 agents/);
    assert.match(mixedRow.ambiguousReason ?? '', /line 22 overlaps/);

    const stagedLocal = analysis.byPath.get('src/config.ts')!;
    assert.equal(stagedLocal.stageState, 'staged');
    assert.equal(stagedLocal.ownershipKind, 'local');
    assert.equal(stagedLocal.ambiguousOwnership, false);

    const cleanAgent = analysis.byPath.get('src/receipt.ts')!;
    assert.equal(cleanAgent.stageState, 'unstaged');
    assert.equal(cleanAgent.ownershipKind, 'this-agent');
    assert.equal(cleanAgent.ambiguousOwnership, false);

    // Grouping separates staged, partially staged, and unstaged clearly
    const grouped = groupWorkingRows(analysis.rows);
    assert.equal(grouped.hasMultipleGroups, true);
    assert.deepEqual(
      grouped.groups.map((g) => [g.id, g.rows.map((r) => r.path)]),
      [
        ['staged', ['src/config.ts']],
        ['mixed', ['src/payment.ts']],
        ['unstaged', ['src/receipt.ts']],
      ],
    );

    // Exact byte-level PR scope preview
    const stagedDiff: DiffResp = {
      files: [
        {
          path: 'src/payment.ts',
          old_path: null,
          is_binary: false,
          hunks: [
            {
              header: '@@ -1,2 +1,3 @@',
              lines: [
                { origin: 'context', content: 'const tax = 0.1;\n', old_line: 1, new_line: 1 },
                { origin: 'add', content: 'const humanFix = true;\n', old_line: null, new_line: 2 },
              ],
            },
          ],
        },
        {
          path: 'src/config.ts',
          old_path: null,
          is_binary: false,
          hunks: [
            {
              header: '@@ -1,1 +1,1 @@',
              lines: [
                { origin: 'del', content: 'export const env = "dev";\n', old_line: 1, new_line: null },
                { origin: 'add', content: 'export const env = "prod";\n', old_line: null, new_line: 1 },
              ],
            },
          ],
        },
      ],
    };

    const worktreeDiff: DiffResp = {
      files: [
        {
          path: 'src/payment.ts',
          old_path: null,
          is_binary: false,
          hunks: [
            {
              header: '@@ -20,2 +20,5 @@',
              lines: [
                { origin: 'add', content: 'const retry = 3;\n', old_line: null, new_line: 21 },
                { origin: 'add', content: 'trackRetry(retry);\n', old_line: null, new_line: 22 },
              ],
            },
          ],
        },
        {
          path: 'src/receipt.ts',
          old_path: null,
          is_binary: false,
          hunks: [
            {
              header: '@@ -1,1 +1,2 @@',
              lines: [
                { origin: 'add', content: 'export const id = 1;\n', old_line: null, new_line: 2 },
              ],
            },
          ],
        },
      ],
    };

    const committedDiff: DiffResp = {
      files: [{ path: 'src/already-committed.ts', old_path: null, is_binary: false, hunks: [], added: 10, deleted: 2, status: 'modified' }],
    };

    const preview = buildPrScopePreview({
      analysis,
      stagedDiff,
      worktreeDiff,
      committedDiff,
      aheadCommits: 1,
      upstream: 'origin/main',
      branch: 'feat/checkout',
    });

    assert.equal(preview.preservesUnrelatedStaging, true);
    assert.equal(preview.aheadCommits, 1);
    assert.deepEqual(preview.committedFiles.map((f) => f.path), ['src/already-committed.ts']);
    assert.equal(preview.mixedFiles.length, 1);
    assert.equal(preview.stagedFiles.length, 1);
    assert.equal(preview.unstagedFiles.length, 1);
    assert.equal(preview.ambiguousFiles.length, 1);

    // Exact byte checks on the mixed file: staged human hunk vs unstaged agent edits
    const paymentPreview = preview.mixedFiles[0];
    assert.equal(paymentPreview.stagedBytes?.changedBytes, new TextEncoder().encode('const humanFix = true;\n').byteLength);
    assert.equal(paymentPreview.stagedBytes?.addedLines, 1);
    assert.equal(paymentPreview.stagedBytes?.deletedLines, 0);
    assert.match(paymentPreview.stagedBytes?.patchPreview ?? '', /\+const humanFix = true;/);
    assert.doesNotMatch(paymentPreview.stagedBytes?.patchPreview ?? '', /trackRetry/);

    const expectedUnstagedBytes =
      new TextEncoder().encode('const retry = 3;\n').byteLength +
      new TextEncoder().encode('trackRetry(retry);\n').byteLength;
    assert.equal(paymentPreview.unstagedBytes?.changedBytes, expectedUnstagedBytes);
    assert.equal(paymentPreview.unstagedBytes?.addedLines, 2);
    assert.match(paymentPreview.unstagedBytes?.patchPreview ?? '', /\+const retry = 3;/);
    assert.match(paymentPreview.unstagedBytes?.patchPreview ?? '', /\+trackRetry\(retry\);/);
    assert.doesNotMatch(paymentPreview.unstagedBytes?.patchPreview ?? '', /humanFix/);

    // Batch-staging clean agent edits ONLY picks `src/receipt.ts` — never touches
    // the mixed file (`src/payment.ts`) or unrelated staged file (`src/config.ts`)!
    assert.deepEqual(cleanAgentPathsToStage(analysis), ['src/receipt.ts']);
  });

  it('preserves staged hunks on discard (keep_staged: true) and guards whole-file stage on mixed/shared files', () => {
    const analysis = analyzeChangesOwnership({
      changes: [
        makeChange('src/mixed.ts', { staged: true, unstaged: true }),
        makeChange('src/staged.ts', { staged: true, unstaged: false }),
        makeChange('src/new.ts', { kind: 'untracked', staged: false, unstaged: false }),
        makeChange('src/other.ts', { staged: false, unstaged: true }),
      ],
      repoPath,
      agentSources: [
        {
          sessionId: 's1',
          ownerKey: 's1',
          title: 'Current',
          cwd: repoPath,
          isCurrentThread: true,
          edits: [{ filePath: 'src/mixed.ts' }],
        },
        {
          sessionId: 's2',
          ownerKey: 's2',
          title: 'Background helper',
          cwd: repoPath,
          isCurrentThread: false,
          edits: [{ filePath: 'src/other.ts' }],
        },
      ],
    });

    // Mixed file discard MUST set keepStaged: true so staged human hunks are preserved!
    const mixedDiscard = planDiscardAction(analysis.byPath.get('src/mixed.ts')!);
    assert.equal(mixedDiscard.keepStaged, true);
    assert.equal(mixedDiscard.preservesStagedHunks, true);
    assert.equal(mixedDiscard.danger, true);
    assert.match(mixedDiscard.message, /staged hunks in this file will be kept untouched/i);

    // Untracked file discard deletes the file cleanly
    const untrackedDiscard = planDiscardAction(analysis.byPath.get('src/new.ts')!);
    assert.equal(untrackedDiscard.keepStaged, false);
    assert.match(untrackedDiscard.confirmLabel, /Delete/);

    // Purely staged file stage action unstages only that file without confirmation
    const stagedPlan = planStageAction(analysis.byPath.get('src/staged.ts')!);
    assert.equal(stagedPlan.stage, false);
    assert.equal(stagedPlan.needsConfirm, false);
    assert.equal(stagedPlan.preservesOtherStaging, true);

    // Mixed file whole-file stage requires explicit confirmation
    const mixedStage = planStageAction(analysis.byPath.get('src/mixed.ts')!);
    assert.equal(mixedStage.stage, true);
    assert.equal(mixedStage.needsConfirm, true);
    assert.match(mixedStage.message, /already has staged hunks/);

    // Other-agent file stage requires explicit confirmation naming the other agent
    const otherStage = planStageAction(analysis.byPath.get('src/other.ts')!);
    assert.equal(otherStage.stage, true);
    assert.equal(otherStage.needsConfirm, true);
    assert.match(otherStage.message, /Background helper/);
  });

  it('normalizes duplicate-path status entries, macOS /private paths, patch ranges, and diff side defaults', () => {
    // Git reports a staged deletion + untracked replacement as two entries on the same path
    const merged = normalizeWorkingChanges([
      makeChange('src/replaced.ts', { kind: 'deleted', staged: true, unstaged: false }),
      makeChange('src/replaced.ts', { kind: 'untracked', staged: false, unstaged: false }),
    ]);
    assert.equal(merged.length, 1);
    assert.equal(merged[0].stageState, 'mixed');
    assert.equal(merged[0].staged, true);
    assert.equal(merged[0].unstaged, true);
    assert.equal(merged[0].kind, 'modified');

    // Path normalization: macOS /private/var alignment & traversal/sibling rejection
    assert.equal(
      normalizeRepoRelativePath('/var/folders/x/repo/ui/a.ts', '/var/folders/x/repo', '/private/var/folders/x/repo'),
      'ui/a.ts',
    );
    assert.equal(normalizeRepoRelativePath('../../escape.ts', '/repo/ui', '/repo'), null);
    assert.equal(normalizeRepoRelativePath('/repo-v2/src/a.ts', '/repo', '/repo'), null);
    assert.equal(normalizeRepoRelativePath('~/secret.txt', '/repo', '/repo'), null);

    // Unified patch line range parsing
    assert.deepEqual(
      parsePatchLineRanges('@@ -10,2 +10,4 @@\n ctx\n+a\n+b\n ctx\n'),
      [{ start: 11, end: 12 }],
    );
    assert.deepEqual(parsePatchLineRanges('@@ -1,2 +1,5 @@\n+truncated'), []);

    // Diff side defaults & resolution
    assert.equal(defaultWorkingDiffSide({ stageState: 'staged', untracked: false, conflicted: false }), 'staged');
    assert.equal(defaultWorkingDiffSide({ stageState: 'mixed', untracked: false, conflicted: false }), 'worktree');
    assert.equal(defaultWorkingDiffSide({ stageState: 'unstaged', untracked: true, conflicted: false }), 'working');
    assert.equal(resolveWorkingDiffTarget({ stageState: 'mixed', untracked: false, conflicted: false }, 'staged'), 'staged');
    assert.equal(resolveWorkingDiffTarget({ stageState: 'mixed', untracked: false, conflicted: false }, 'working'), 'working');
    assert.equal(resolveWorkingDiffTarget({ stageState: 'unstaged', untracked: true, conflicted: false }, 'staged'), 'working');

    // Utilities
    assert.equal(extractHunkBytes(null), null);
    assert.equal(formatBytes(512), '512 B');
    assert.equal(formatBytes(2048), '2.0 KiB');
    assert.equal(ownershipLabel('multi-agent', 2), '2 agents');
  });

  it('OT-13.26 Round 2: already-pushed branch (ahead=0) compares selected PR base against pinned HEAD with full patches separate from human staged hunk and two agent edits, and surfaces errors/truncation', () => {
    // Exact Codex reproduction:
    // Feature branch already pushed to tracking branch (`ahead: 0`, `upstream: origin/feat/auth`),
    // while `main` still differs, PLUS 1 human staged hunk + 2 unstaged agent edits.
    const cmpTarget = resolvePrComparisonTarget({
      selectedBase: null,
      defaultBase: 'main',
      upstream: 'origin/feat/auth',
      branch: 'feat/auth',
      headSha: 'abc123456789',
    });
    assert.equal(cmpTarget.state, 'ready');
    assert.equal(cmpTarget.baseRef, 'main');
    assert.equal(cmpTarget.headRef, 'abc123456789');
    assert.equal(cmpTarget.target, 'range:main...abc123456789');

    // Never confuses same-branch tracking upstream with the PR base when no base is available!
    const noBase = resolvePrComparisonTarget({
      selectedBase: null,
      defaultBase: null,
      upstream: 'origin/feat/auth',
      branch: 'feat/auth',
      headSha: 'abc123456789',
    });
    assert.equal(noBase.state, 'unavailable');
    assert.equal(noBase.target, null);

    const analysis = analyzeChangesOwnership({
      changes: [
        makeChange('src/human-staged.ts', { staged: true, unstaged: false, xy: 'M ' }),
        makeChange('src/agent-one.ts', { staged: false, unstaged: true, xy: ' M' }),
        makeChange('src/agent-two.ts', { staged: false, unstaged: true, xy: ' M' }),
      ],
      repoPath,
      agentSources: [
        {
          sessionId: 't-main',
          ownerKey: 'claude:t-main',
          title: 'Auth thread',
          cwd: repoPath,
          isCurrentThread: true,
          edits: [
            { filePath: 'src/agent-one.ts' },
            { filePath: 'src/agent-two.ts' },
          ],
        },
      ],
    });

    const committedDiff: DiffResp = {
      files: [
        {
          path: 'src/committed-pr.ts',
          old_path: null,
          is_binary: false,
          status: 'modified',
          hunks: [
            {
              header: '@@ -1,1 +1,2 @@',
              lines: [
                { origin: 'context', content: 'export const v = 1;\n', old_line: 1, new_line: 1 },
                { origin: 'add', content: 'export const pushedFeature = true;\n', old_line: null, new_line: 2 },
              ],
            },
          ],
        },
      ],
      truncated: false,
    };

    const stagedDiff: DiffResp = {
      files: [
        {
          path: 'src/human-staged.ts',
          old_path: null,
          is_binary: false,
          hunks: [
            {
              header: '@@ -5,1 +5,2 @@',
              lines: [{ origin: 'add', content: 'const humanStaged = 1;\n', old_line: null, new_line: 6 }],
            },
          ],
        },
      ],
    };

    const worktreeDiff: DiffResp = {
      files: [
        {
          path: 'src/agent-one.ts',
          old_path: null,
          is_binary: false,
          hunks: [
            {
              header: '@@ -1,1 +1,2 @@',
              lines: [{ origin: 'add', content: 'const agentEdit1 = true;\n', old_line: null, new_line: 2 }],
            },
          ],
        },
        {
          path: 'src/agent-two.ts',
          old_path: null,
          is_binary: false,
          hunks: [
            {
              header: '@@ -1,1 +1,2 @@',
              lines: [{ origin: 'add', content: 'const agentEdit2 = true;\n', old_line: null, new_line: 2 }],
            },
          ],
        },
      ],
    };

    const preview = buildPrScopePreview({
      analysis,
      committedDiff,
      stagedDiff,
      worktreeDiff,
      prBase: cmpTarget.baseRef,
      pinnedHead: cmpTarget.headRef,
      aheadCommits: 0,
      upstream: 'origin/feat/auth',
      branch: 'feat/auth',
    });

    // Committed PR diff against main is shown with full patch even when ahead === 0!
    assert.equal(preview.committedComparison.state, 'ready');
    assert.equal(preview.committedComparison.baseRef, 'main');
    assert.equal(preview.committedComparison.headRef, 'abc123456789');
    assert.equal(preview.committedFiles.length, 1);
    assert.match(preview.committedFiles[0].bytes?.patchPreview ?? '', /\+export const pushedFeature = true;/);
    assert.equal(
      preview.totals.committedBytes,
      new TextEncoder().encode('export const pushedFeature = true;\n').byteLength,
    );

    // Index (human staged hunk) and worktree (2 agent edits) remain strictly separated from committed PR patch.
    assert.deepEqual(preview.stagedFiles.map((f) => f.path), ['src/human-staged.ts']);
    assert.match(preview.stagedFiles[0].stagedBytes?.patchPreview ?? '', /\+const humanStaged = 1;/);
    assert.deepEqual(preview.unstagedFiles.map((f) => f.path), ['src/agent-one.ts', 'src/agent-two.ts']);
    assert.match(preview.unstagedFiles[0].unstagedBytes?.patchPreview ?? '', /\+const agentEdit1 = true;/);
    assert.match(preview.unstagedFiles[1].unstagedBytes?.patchPreview ?? '', /\+const agentEdit2 = true;/);

    // Failed comparison is surfaced explicitly (never collapsed to empty!)
    const failedPreview = buildPrScopePreview({
      analysis,
      stagedDiff,
      worktreeDiff,
      committedDiff: null,
      committedError: 'unknown revision main',
      prBase: 'main',
      pinnedHead: 'abc123456789',
      aheadCommits: 0,
      upstream: 'origin/feat/auth',
      branch: 'feat/auth',
    });
    assert.equal(failedPreview.committedComparison.state, 'error');
    assert.equal(failedPreview.committedComparison.error, 'unknown revision main');
    assert.ok(failedPreview.alerts.some((a) => a.id === 'pr-base-comparison-error'));

    // Truncated diff is surfaced explicitly
    const truncatedPreview = buildPrScopePreview({
      analysis,
      stagedDiff,
      worktreeDiff,
      committedDiff: { ...committedDiff, truncated: true },
      prBase: 'main',
      pinnedHead: 'abc123456789',
      aheadCommits: 0,
      upstream: 'origin/feat/auth',
      branch: 'feat/auth',
    });
    assert.equal(truncatedPreview.committedComparison.truncated, true);
    assert.equal(truncatedPreview.truncation.any, true);
    assert.ok(truncatedPreview.alerts.some((a) => a.id === 'pr-scope-truncated'));
  });

  it('OT-13.26 R2: carries chosen non-default target (release) and pinned HEAD into PR creation and requires re-comparison if either drifts', () => {
    const scope = {
      repoId: 'repo-1',
      sourceBranch: 'feat/auth',
      baseBranch: 'release',
      pinnedHead: 'abc1234567890000000000000000000000000000',
      comparisonState: 'ready' as const,
      verifiedAt: Date.now(),
    };
    setPendingPrScopeSelection(scope);
    assert.deepEqual(peekPendingPrScopeSelection('repo-1'), scope);

    // Exact match passes validation.
    const ok = validatePrScopeTransition(peekPendingPrScopeSelection('repo-1'), {
      sourceBranch: 'feat/auth',
      targetBase: 'release',
      liveHeadSha: 'abc1234567890000000000000000000000000000',
    });
    assert.equal(ok.valid, true);
    assert.equal(ok.requiresRecomparison, false);

    // Falling back to default `main` when `release` was reviewed requires updated comparison!
    const baseDrifted = validatePrScopeTransition(peekPendingPrScopeSelection('repo-1'), {
      sourceBranch: 'feat/auth',
      targetBase: 'main',
      liveHeadSha: 'abc1234567890000000000000000000000000000',
    });
    assert.equal(baseDrifted.valid, false);
    assert.equal(baseDrifted.baseChanged, true);
    assert.equal(baseDrifted.requiresRecomparison, true);
    assert.match(baseDrifted.reason ?? '', /release → main/);

    // Head advancing after modal preview also requires updated comparison!
    const headDrifted = validatePrScopeTransition(peekPendingPrScopeSelection('repo-1'), {
      sourceBranch: 'feat/auth',
      targetBase: 'release',
      liveHeadSha: 'def9876543210000000000000000000000000000',
    });
    assert.equal(headDrifted.valid, false);
    assert.equal(headDrifted.headChanged, true);
    assert.equal(headDrifted.requiresRecomparison, true);

    clearPendingPrScopeSelection('repo-1');
    assert.equal(peekPendingPrScopeSelection('repo-1'), null);
  });
});
