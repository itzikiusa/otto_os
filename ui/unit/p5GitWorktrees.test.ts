import { test } from 'node:test';
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdtempSync, mkdirSync, readFileSync, rmSync, statSync, writeFileSync, readdirSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

import {
  explainSquashLandedBranch,
  parseFollowNameStatus,
  formatRenameStepLabel,
  parseLeftRightCherryLog,
} from '../src/modules/git/gitWorktreeBranchInsights.ts';
import {
  parseSubmodulePointerDiffs,
  assessDirtySubmodulesBeforeCheckout,
  attributeWorktreeBuildDiskUsage,
  correlateLockedWorktreeOwner,
  buildFirstPushTrackingPreview,
} from '../src/modules/git/gitWorktreeSubmoduleWorktree.ts';
import {
  loadPinnedComparisonBase,
  savePinnedComparisonBase,
  clearPinnedComparisonBase,
  resolvePinnedComparisonPair,
  planSwapComparisonSides,
  analyzeVisibleMergeAncestry,
  computeCenteredScrollTopForExpandedHistory,
  groupManifestAndLockfileChanges,
  buildStagedOnlyPatchResult,
  buildEffectiveSigningIdentity,
} from '../src/modules/git/gitWorktreeGraphWipInsights.ts';
import {
  analyzeConflictWhitespace,
  explainConflictAncestor,
  saveLastUnresolvedConflict,
  clearLastUnresolvedConflict,
  pickReopenUnresolvedFile,
  detectStashRemovedPaths,
  buildStashDualComparison,
  estimateBisectRoundsAfterSkips,
  countSkippedInBisectLog,
  classifyBisectEnvironmentChanges,
  annotateReflogReachability,
} from '../src/modules/git/gitWorktreeRecoveryInsights.ts';
import { buildSemanticTree } from '../src/modules/git/wip/wipTree.ts';
import { runPushPreflight } from '../src/modules/git/pushPreflight.ts';
import { assessMergeRevisionChange } from '../src/modules/git/pr-merge-revision.ts';

function git(cwd: string, args: string[], input?: string): string {
  return execFileSync('git', args, {
    cwd,
    input,
    encoding: 'utf8',
    env: {
      ...process.env,
      GIT_TERMINAL_PROMPT: '0',
      GIT_CONFIG_NOSYSTEM: '1',
      GIT_AUTHOR_NAME: 'Otto Tester',
      GIT_AUTHOR_EMAIL: 'tester@otto.local',
      GIT_COMMITTER_NAME: 'Otto Tester',
      GIT_COMMITTER_EMAIL: 'tester@otto.local',
    },
  }).trim();
}

function initTempRepo(): { root: string; repo: string; cleanup: () => void } {
  const root = mkdtempSync(join(tmpdir(), 'otto-p5-git-'));
  const repo = join(root, 'repo');
  mkdirSync(repo, { recursive: true });
  git(repo, ['init', '-q', '-b', 'main']);
  git(repo, ['config', 'user.name', 'Otto Tester']);
  git(repo, ['config', 'user.email', 'tester@otto.local']);
  git(repo, ['config', 'commit.gpgsign', 'false']);
  writeFileSync(join(repo, 'base.txt'), 'base line\n');
  git(repo, ['add', 'base.txt']);
  git(repo, ['commit', '-qm', 'initial commit']);
  return {
    root,
    repo,
    cleanup: () => rmSync(root, { recursive: true, force: true }),
  };
}

function seedUnrelatedStagedAndUnstaged(repo: string): void {
  writeFileSync(join(repo, 'staged_keep.txt'), 'keep staged content\n');
  git(repo, ['add', 'staged_keep.txt']);
  writeFileSync(join(repo, 'base.txt'), 'base line\nkeep unstaged edit\n');
}

function assertUnrelatedEditsIntact(repo: string): void {
  const stagedNames = git(repo, ['diff', '--cached', '--name-only']).split('\n');
  assert.ok(stagedNames.includes('staged_keep.txt'), 'staged_keep.txt must remain staged');
  assert.equal(readFileSync(join(repo, 'base.txt'), 'utf8'), 'base line\nkeep unstaged edit\n');
}

function installMemoryLocalStorage(): () => void {
  const store = new Map<string, string>();
  const prev = (globalThis as Record<string, unknown>).localStorage;
  (globalThis as Record<string, unknown>).localStorage = {
    getItem: (k: string) => (store.has(k) ? store.get(k)! : null),
    setItem: (k: string, v: string) => {
      store.set(k, String(v));
    },
    removeItem: (k: string) => {
      store.delete(k);
    },
    clear: () => store.clear(),
  };
  return () => {
    if (prev === undefined) delete (globalThis as Record<string, unknown>).localStorage;
    else (globalThis as Record<string, unknown>).localStorage = prev;
  };
}

// ── OT-13.04 ────────────────────────────────────────────────────────────────

test('OT-13.04: explains why a branch is marked landed after a squash merge while preserving edits', () => {
  const { repo, cleanup } = initTempRepo();
  try {
    git(repo, ['checkout', '-qb', 'feat/squash-me']);
    writeFileSync(join(repo, 'auth.ts'), 'export const v = 1;\n');
    git(repo, ['add', 'auth.ts']);
    git(repo, ['commit', '-qm', 'wip 1']);
    writeFileSync(join(repo, 'auth.ts'), 'export const v = 2;\n');
    git(repo, ['add', 'auth.ts']);
    git(repo, ['commit', '-qm', 'wip 2']);
    const featTip = git(repo, ['rev-parse', 'feat/squash-me']);

    git(repo, ['checkout', '-q', 'main']);
    git(repo, ['merge', '--squash', 'feat/squash-me']);
    git(repo, ['commit', '-qm', 'feat: add auth (#104)']);
    const landedSha = git(repo, ['rev-parse', 'HEAD']);
    const mergeBase = git(repo, ['merge-base', 'main', 'feat/squash-me']);

    seedUnrelatedStagedAndUnstaged(repo);

    const branchDiff = git(repo, ['diff', '--no-ext-diff', mergeBase, featTip]);
    const branchPid = git(repo, ['patch-id', '--stable'], branchDiff).split(/\s+/)[0];
    const landedDiff = git(repo, ['diff-tree', '-p', '--no-ext-diff', landedSha]);
    const landedPid = git(repo, ['patch-id', '--stable'], landedDiff).split(/\s+/)[0];
    assert.equal(branchPid, landedPid);

    const explanation = explainSquashLandedBranch({
      branch: 'feat/squash-me',
      base: 'main',
      branchTipSha: featTip,
      mergeBaseSha: mergeBase,
      mergedIntoBase: false,
      branchPatchId: branchPid,
      matchingBaseCommit: {
        sha: landedSha,
        subject: 'feat: add auth (#104)',
        patchId: landedPid,
      },
    });
    assert.equal(explanation.landed, true);
    assert.equal(explanation.mechanism, 'squash_merge');
    assert.equal(explanation.matchingCommitSha, landedSha);
    assert.match(explanation.reason, /Squash-merged into main/);
    assert.equal(explanation.safeToDelete, true);

    assertUnrelatedEditsIntact(repo);
  } finally {
    cleanup();
  }
});

// ── OT-13.05 ────────────────────────────────────────────────────────────────

test('OT-13.05: traces a renamed file through folder moves in history without touching staged/unstaged edits', () => {
  const { repo, cleanup } = initTempRepo();
  try {
    mkdirSync(join(repo, 'src/old'), { recursive: true });
    writeFileSync(join(repo, 'src/old/worker.ts'), 'export function run() {\n  return 1;\n}\n');
    git(repo, ['add', 'src/old/worker.ts']);
    git(repo, ['commit', '-qm', 'add worker']);

    mkdirSync(join(repo, 'packages/core/runtime'), { recursive: true });
    git(repo, ['mv', 'src/old/worker.ts', 'packages/core/runtime/engine.ts']);
    git(repo, ['commit', '-qm', 'move worker into packages/core/runtime']);

    seedUnrelatedStagedAndUnstaged(repo);

    const raw = git(repo, [
      'log',
      '--follow',
      '-M',
      '--name-status',
      '--format=%x1e%H%x1f%h%x1f%at%x1f%an%x1f%s',
      '--',
      'packages/core/runtime/engine.ts',
    ]);
    const trail = parseFollowNameStatus('packages/core/runtime/engine.ts', raw);
    assert.equal(trail.renameCount, 1);
    assert.equal(trail.folderMoveCount, 1);
    assert.deepEqual(trail.chronologicalPaths, [
      'src/old/worker.ts',
      'packages/core/runtime/engine.ts',
    ]);
    const moveStep = trail.steps.find((s) => s.folderMoved);
    assert.ok(moveStep);
    assert.match(formatRenameStepLabel(moveStep!), /Moved.*src\/old\/worker\.ts → packages\/core\/runtime\/engine\.ts/);

    assertUnrelatedEditsIntact(repo);
  } finally {
    cleanup();
  }
});

// ── OT-13.06 ────────────────────────────────────────────────────────────────

test('OT-13.06: compares branch differences excluding patch-equivalent cherry-picks', () => {
  const { repo, cleanup } = initTempRepo();
  try {
    git(repo, ['checkout', '-qb', 'feat/cherry']);
    writeFileSync(join(repo, 'fix.txt'), 'critical fix\n');
    git(repo, ['add', 'fix.txt']);
    git(repo, ['commit', '-qm', 'critical bugfix']);
    const fixSha = git(repo, ['rev-parse', 'HEAD']);

    writeFileSync(join(repo, 'extra.txt'), 'only on feature\n');
    git(repo, ['add', 'extra.txt']);
    git(repo, ['commit', '-qm', 'feature-only change']);
    const uniqueSha = git(repo, ['rev-parse', 'HEAD']);

    git(repo, ['checkout', '-q', 'main']);
    writeFileSync(join(repo, 'main_work.txt'), 'diverged main work\n');
    git(repo, ['add', 'main_work.txt']);
    git(repo, ['commit', '-qm', 'main diverged commit']);
    git(repo, ['cherry-pick', fixSha]);

    seedUnrelatedStagedAndUnstaged(repo);

    const raw = git(repo, [
      'log',
      '--left-right',
      '--cherry-mark',
      '--no-merges',
      '--format=%m%x1f%H%x1f%h%x1f%an%x1f%at%x1f%s',
      'main...feat/cherry',
    ]);
    const cmp = parseLeftRightCherryLog('main', 'feat/cherry', raw);
    assert.equal(cmp.uniqueToHead.length, 1);
    assert.equal(cmp.uniqueToHead[0].sha, uniqueSha);
    assert.ok(cmp.excludedCherryPicks.length >= 1);
    assert.match(cmp.summary, /patch-equivalent cherry-pick/);

    assertUnrelatedEditsIntact(repo);
  } finally {
    cleanup();
  }
});

// ── OT-13.07 & OT-13.08 ─────────────────────────────────────────────────────

test('OT-13.07 & OT-13.08: previews submodule pointer changes with nested commits and flags dirty submodule before checkout', () => {
  const { root, repo, cleanup } = initTempRepo();
  try {
    // Create a local submodule source repository.
    const subOrigin = join(root, 'sub-origin');
    mkdirSync(subOrigin, { recursive: true });
    git(subOrigin, ['init', '-q', '-b', 'main']);
    git(subOrigin, ['config', 'user.name', 'Otto Tester']);
    git(subOrigin, ['config', 'user.email', 'tester@otto.local']);
    writeFileSync(join(subOrigin, 'lib.txt'), 'v1\n');
    git(subOrigin, ['add', 'lib.txt']);
    git(subOrigin, ['commit', '-qm', 'sub init']);
    const subSha1 = git(subOrigin, ['rev-parse', 'HEAD']);

    // Add submodule to parent repo using file transport enabled locally for test.
    git(repo, ['-c', 'protocol.file.allow=always', 'submodule', 'add', '-q', subOrigin, 'deps/sub']);
    git(repo, ['commit', '-qm', 'add deps/sub submodule']);

    // Advance submodule commit inside deps/sub and leave an uncommitted edit inside it.
    const subCheckout = join(repo, 'deps/sub');
    writeFileSync(join(subCheckout, 'lib.txt'), 'v2\n');
    git(subCheckout, ['add', 'lib.txt']);
    git(subCheckout, ['commit', '-qm', 'sub: bump protocol v2']);
    const subSha2 = git(subCheckout, ['rev-parse', 'HEAD']);

    // Stage only unrelated file in parent, leave submodule pointer unstaged + dirty file inside submodule.
    seedUnrelatedStagedAndUnstaged(repo);
    writeFileSync(join(subCheckout, 'dirty_nested.txt'), 'uncommitted nested edit\n');

    // OT-13.07: parse gitlink raw diff + nested log.
    const rawDiff = git(repo, ['diff', '--raw', '--no-abbrev']);
    const nestedRaw = git(subCheckout, ['log', '--format=%H%x1f%h%x1f%an%x1f%s', `${subSha1}..${subSha2}`]);
    const nestedCommits = nestedRaw
      .split('\n')
      .filter(Boolean)
      .map((line) => {
        const [sha, shortSha, author, subject] = line.split('\x1f');
        return { sha, shortSha, author, subject };
      });
    const previews = parseSubmodulePointerDiffs(rawDiff, false, {
      'deps/sub': { direction: 'forward', resolvedNewSha: subSha2, commits: nestedCommits },
    });
    assert.equal(previews.length, 1);
    assert.equal(previews[0].oldSha, subSha1);
    assert.equal(previews[0].newSha, subSha2);
    assert.equal(previews[0].nestedCommits[0].subject, 'sub: bump protocol v2');

    // OT-13.08: assess dirty submodule before switching parent branch.
    const subPorcelain = git(subCheckout, ['status', '--porcelain=v1']).split('\n').filter(Boolean);
    const untrackedCount = subPorcelain.filter((l) => l.startsWith('??')).length;
    const assessment = assessDirtySubmodulesBeforeCheckout('release/v2', [
      {
        path: 'deps/sub',
        recordedSha: subSha1,
        pointerChanged: true,
        stagedCount: 0,
        unstagedCount: 0,
        untrackedCount,
      },
    ]);
    assert.equal(assessment.hasDirtySubmodules, true);
    assert.deepEqual(assessment.blockingPaths, ['deps/sub']);
    assert.match(assessment.warningDetail, /release\/v2/);

    assertUnrelatedEditsIntact(repo);
  } finally {
    cleanup();
  }
});

// ── OT-13.09 & OT-13.10 ─────────────────────────────────────────────────────

test('OT-13.09 & OT-13.10: attributes worktree build-output disk usage and links locked worktree to owning agent', () => {
  const { root, repo, cleanup } = initTempRepo();
  try {
    const wtPath = join(root, 'wt-worker');
    git(repo, ['worktree', 'add', '-b', 'otto/subagent/agent42', wtPath]);
    git(repo, ['worktree', 'lock', '--reason', 'otto-agent:agent42-session', wtPath]);

    // Seed build outputs inside the linked worktree.
    mkdirSync(join(wtPath, 'target'), { recursive: true });
    writeFileSync(join(wtPath, 'target', 'bundle.bin'), Buffer.alloc(8192, 7));
    mkdirSync(join(wtPath, 'dist'), { recursive: true });
    writeFileSync(join(wtPath, 'dist', 'app.js'), Buffer.alloc(2048, 3));

    seedUnrelatedStagedAndUnstaged(repo);

    // Measure build output directories read-only.
    const measureDir = (dir: string): { bytes: number; files: number } => {
      let bytes = 0;
      let files = 0;
      for (const entry of readdirSync(dir)) {
        const st = statSync(join(dir, entry));
        if (st.isFile()) {
          bytes += st.size;
          files += 1;
        }
      }
      return { bytes, files };
    };
    const targetStat = measureDir(join(wtPath, 'target'));
    const distStat = measureDir(join(wtPath, 'dist'));

    const usage = attributeWorktreeBuildDiskUsage([
      { path: repo, branch: 'main', isMain: true, categories: [] },
      {
        path: wtPath,
        branch: 'otto/subagent/agent42',
        isMain: false,
        categories: [
          { name: 'target', relPath: 'target', bytes: targetStat.bytes, fileCount: targetStat.files },
          { name: 'dist', relPath: 'dist', bytes: distStat.bytes, fileCount: distStat.files },
        ],
      },
    ]);
    assert.equal(usage[1].totalBuildBytes, 10240);
    assert.equal(usage[1].sharePct, 100);
    assert.match(usage[1].breakdownLabel, /target 8\.0 KiB/);

    // OT-13.10: link locked worktree to its owning agent session.
    const porcelain = git(repo, ['worktree', 'list', '--porcelain']);
    assert.match(porcelain, /locked otto-agent:agent42-session/);
    const link = correlateLockedWorktreeOwner(
      {
        path: wtPath,
        branch: 'otto/subagent/agent42',
        locked: true,
        lock_reason: 'otto-agent:agent42-session',
      },
      [
        {
          sessionId: 'agent42-session',
          agentName: 'Claude Worker',
          provider: 'claude',
          status: 'running',
          worktreePath: wtPath,
        },
      ],
    );
    assert.ok(link);
    assert.equal(link!.isOrphanedLock, false);
    assert.equal(link!.owner?.agentName, 'Claude Worker');
    assert.match(link!.badgeLabel, /Claude Worker/);

    assertUnrelatedEditsIntact(repo);
  } finally {
    cleanup();
  }
});

// ── OT-13.11 ────────────────────────────────────────────────────────────────

test('OT-13.11: previews the upstream tracking relationship created by a first push', () => {
  const { repo, cleanup } = initTempRepo();
  try {
    git(repo, ['checkout', '-qb', 'feat/first-push']);
    writeFileSync(join(repo, 'new.txt'), 'publish me\n');
    git(repo, ['add', 'new.txt']);
    git(repo, ['commit', '-qm', 'add publishable commit']);
    seedUnrelatedStagedAndUnstaged(repo);

    const preview = buildFirstPushTrackingPreview({
      localBranch: 'feat/first-push',
      existingUpstream: null,
      targetRemote: 'origin',
      remoteBranchExists: false,
      commitsAhead: 1,
    });
    assert.equal(preview.isFirstPush, true);
    assert.equal(preview.willSetUpstream, true);
    assert.equal(preview.trackingRef, 'origin/feat/first-push');
    assert.equal(preview.gitCommand, 'git push --set-upstream origin feat/first-push');
    assert.match(preview.summary, /create origin\/feat\/first-push/);

    assertUnrelatedEditsIntact(repo);
  } finally {
    cleanup();
  }
});

// ── OT-13.12 ────────────────────────────────────────────────────────────────

test('OT-13.12: pins a comparison base independently of the current checkout', () => {
  const restoreLs = installMemoryLocalStorage();
  const { repo, cleanup } = initTempRepo();
  try {
    const releaseSha = git(repo, ['rev-parse', 'HEAD']);
    git(repo, ['branch', 'release/1.0']);
    git(repo, ['checkout', '-qb', 'feat/next']);
    writeFileSync(join(repo, 'next.txt'), 'next work\n');
    git(repo, ['add', 'next.txt']);
    git(repo, ['commit', '-qm', 'feat next']);
    seedUnrelatedStagedAndUnstaged(repo);

    savePinnedComparisonBase('repo-1', 'release/1.0', releaseSha);
    const loaded = loadPinnedComparisonBase('repo-1');
    assert.equal(loaded?.baseRef, 'release/1.0');

    const pair = resolvePinnedComparisonPair(loaded, 'main', 'feat/next');
    assert.equal(pair.isPinned, true);
    assert.equal(pair.base, 'release/1.0');
    assert.equal(pair.head, 'feat/next');
    assert.equal(git(repo, ['symbolic-ref', '--short', 'HEAD']), 'feat/next');

    clearPinnedComparisonBase('repo-1');
    assert.equal(loadPinnedComparisonBase('repo-1'), null);
    assertUnrelatedEditsIntact(repo);
  } finally {
    restoreLs();
    cleanup();
  }
});

// ── OT-13.13 & OT-13.14 ─────────────────────────────────────────────────────

test('OT-13.13 & OT-13.14: explains branch-filter merge ancestry impact and keeps selected commit centered on expansion', () => {
  const { repo, cleanup } = initTempRepo();
  try {
    git(repo, ['checkout', '-qb', 'side']);
    writeFileSync(join(repo, 'side.txt'), 'side\n');
    git(repo, ['add', 'side.txt']);
    git(repo, ['commit', '-qm', 'side commit']);
    git(repo, ['checkout', '-q', 'main']);
    git(repo, ['merge', '--no-ff', '-m', 'merge side into main', 'side']);
    seedUnrelatedStagedAndUnstaged(repo);

    // Inspect first-parent slice directly from git.
    const fpRaw = git(repo, ['rev-list', '--first-parent', 'HEAD', '--format=%H%x1f%h%x1f%P%x1f%s']);
    const fpCommits = fpRaw
      .split('\n')
      .filter((l) => l && !l.startsWith('commit '))
      .map((line) => {
        const [sha, short_sha, parentsRaw, subject] = line.split('\x1f');
        return { sha, short_sha, parents: parentsRaw ? parentsRaw.split(' ') : [], subject };
      });
    const ancestry = analyzeVisibleMergeAncestry('first_parent', fpCommits, 3);
    assert.equal(ancestry.hasHiddenParents, true);
    assert.equal(ancestry.flattenedMerges.length, 1);
    assert.match(ancestry.explanation, /hide merged side-branch parents/);

    // OT-13.14: keep selected commit centered when new commits prepend or page in.
    const prevCommits = Array.from({ length: 40 }, (_, i) => ({ sha: `sha-${i}` }));
    const nextCommits = [
      ...Array.from({ length: 10 }, (_, i) => ({ sha: `new-${i}` })),
      ...prevCommits,
    ];
    const adj = computeCenteredScrollTopForExpandedHistory({
      selectedSha: 'sha-15',
      previousCommits: prevCommits,
      nextCommits,
      rowHeight: 40,
      viewportHeight: 400,
      topOffset: 48,
      currentScrollTop: 400,
    });
    assert.equal(adj.shouldAdjust, true);
    assert.equal(adj.nextIndex, 25);
    assert.equal(adj.deltaRows, 10);
    // Expected center: topOffset (48) + 25*40 + 20 - 200 = 868.
    assert.equal(adj.nextScrollTop, 868);

    assertUnrelatedEditsIntact(repo);
  } finally {
    cleanup();
  }
});

// ── OT-13.15 & OT-13.16 ─────────────────────────────────────────────────────

test('OT-13.15 & OT-13.16: groups lockfiles with manifests semantically and copies only staged changes as a patch', () => {
  const { repo, cleanup } = initTempRepo();
  try {
    writeFileSync(join(repo, 'Cargo.toml'), '[package]\nname="demo"\n');
    writeFileSync(join(repo, 'Cargo.lock'), '# lock\n');
    mkdirSync(join(repo, 'ui'), { recursive: true });
    writeFileSync(join(repo, 'ui/package-lock.json'), '{}\n');
    writeFileSync(join(repo, 'main.rs'), 'fn main() {}\n');
    git(repo, ['add', 'Cargo.toml', 'Cargo.lock', 'main.rs']);
    seedUnrelatedStagedAndUnstaged(repo);

    const grouping = groupManifestAndLockfileChanges([
      { path: 'Cargo.toml', orig_path: null, kind: 'added', staged: true, unstaged: false },
      { path: 'Cargo.lock', orig_path: null, kind: 'added', staged: true, unstaged: false },
      { path: 'ui/package-lock.json', orig_path: null, kind: 'untracked', staged: false, unstaged: true },
      { path: 'main.rs', orig_path: null, kind: 'added', staged: true, unstaged: false },
    ]);
    assert.equal(grouping.dependencyGroups.length, 2);
    const rustGroup = grouping.dependencyGroups.find((g) => g.ecosystem === 'rust');
    assert.ok(rustGroup);
    assert.equal(rustGroup!.manifests.length, 1);
    assert.equal(rustGroup!.lockfiles.length, 1);
    assert.equal(rustGroup!.orphanLockfiles.length, 0);
    const nodeGroup = grouping.dependencyGroups.find((g) => g.ecosystem === 'node');
    assert.equal(nodeGroup?.orphanLockfiles.length, 1);
    assert.deepEqual(grouping.codeChanges.map((c) => c.path), ['main.rs']);

    // OT-13.16: staged-only patch excludes unstaged base.txt and untracked ui/package-lock.json.
    const stagedDiff = git(repo, ['diff', '--cached', '--no-ext-diff']);
    const patchRes = buildStagedOnlyPatchResult(stagedDiff, [
      { path: 'staged_keep.txt', staged: true, kind: 'added' },
      { path: 'Cargo.toml', staged: true, kind: 'added' },
      { path: 'Cargo.lock', staged: true, kind: 'added' },
      { path: 'main.rs', staged: true, kind: 'added' },
      { path: 'base.txt', staged: false, kind: 'modified' },
      { path: 'ui/package-lock.json', staged: false, kind: 'untracked' },
    ]);
    assert.ok(patchRes.patch.includes('staged_keep.txt'));
    assert.ok(!patchRes.patch.includes('keep unstaged edit'));
    assert.deepEqual(patchRes.excludedUnstagedPaths, ['base.txt']);
    assert.deepEqual(patchRes.excludedUntrackedPaths, ['ui/package-lock.json']);

    assertUnrelatedEditsIntact(repo);
  } finally {
    cleanup();
  }
});

// ── OT-13.17, OT-13.18, OT-13.19 ────────────────────────────────────────────

test('OT-13.17, OT-13.18 & OT-13.19: marks whitespace-only conflicts, explains common ancestor, and reopens last unresolved file after restart', () => {
  const restoreLs = installMemoryLocalStorage();
  const { repo, cleanup } = initTempRepo();
  try {
    seedUnrelatedStagedAndUnstaged(repo);

    // OT-13.17: whitespace-only vs substantive.
    const wsOnly = analyzeConflictWhitespace(['  const a = 1;  '], ['    const a = 1;']);
    assert.equal(wsOnly.whitespaceOnly, true);
    assert.ok(wsOnly.kinds.includes('indentation'));
    assert.ok(wsOnly.kinds.includes('trailing_spaces'));
    const substantive = analyzeConflictWhitespace(['const a = 1;'], ['const a = 2;']);
    assert.equal(substantive.whitespaceOnly, false);

    // OT-13.18: explain common ancestor.
    const baseSha = git(repo, ['rev-parse', 'HEAD']);
    const anc = explainConflictAncestor({
      operation: 'merge',
      oursLabel: 'main',
      theirsLabel: 'feat/x',
      baseLines: ['base line'],
      ancestorSha: baseSha,
      ancestorSubject: 'initial commit',
    });
    assert.equal(anc.hasCommonAncestor, true);
    assert.match(anc.explanation, /initial commit/);
    const addAdd = explainConflictAncestor({
      operation: 'merge',
      oursLabel: 'main',
      theirsLabel: 'feat/x',
      baseLines: [],
      hasBaseStage: false,
    });
    assert.equal(addAdd.hasCommonAncestor, false);
    assert.match(addAdd.explanation, /add\/add/i);

    // OT-13.19: reopen last unresolved file after restart.
    saveLastUnresolvedConflict('repo-c', 'merge\0feat/x\0', 'src/second.ts');
    const reopened = pickReopenUnresolvedFile('repo-c', 'merge\0feat/x\0', [
      'src/first.ts',
      'src/second.ts',
    ]);
    assert.equal(reopened.path, 'src/second.ts');
    assert.equal(reopened.restoredFromRestart, true);
    clearLastUnresolvedConflict('repo-c');

    assertUnrelatedEditsIntact(repo);
  } finally {
    restoreLs();
    cleanup();
  }
});

// ── OT-13.20 & OT-13.21 ─────────────────────────────────────────────────────

test('OT-13.20 & OT-13.21: flags stash entries referencing removed paths and compares stash against original base and current branch', () => {
  const { repo, cleanup } = initTempRepo();
  try {
    writeFileSync(join(repo, 'legacy.txt'), 'v1\n');
    git(repo, ['add', 'legacy.txt']);
    git(repo, ['commit', '-qm', 'add legacy']);
    const stashBaseSha = git(repo, ['rev-parse', 'HEAD']);

    writeFileSync(join(repo, 'legacy.txt'), 'stashed change\n');
    git(repo, ['stash', 'push', '-m', 'wip on legacy']);
    const stashSha = git(repo, ['rev-parse', 'stash@{0}']);

    git(repo, ['rm', '-q', 'legacy.txt']);
    git(repo, ['commit', '-qm', 'remove legacy.txt']);
    const headSha = git(repo, ['rev-parse', 'HEAD']);

    seedUnrelatedStagedAndUnstaged(repo);

    const headFiles = new Set(git(repo, ['ls-tree', '-r', '--name-only', 'HEAD']).split('\n'));
    const removed = detectStashRemovedPaths(
      stashSha,
      [{ path: 'legacy.txt', status: 'modified' }],
      headFiles,
    );
    assert.equal(removed.hasRemovedPaths, true);
    assert.deepEqual(removed.removedPaths, ['legacy.txt']);

    const changedBetweenBaseAndHead = git(repo, ['diff', '--name-only', stashBaseSha, headSha]).split('\n');
    const dual = buildStashDualComparison({
      stash: { sha: stashSha, parents: [stashBaseSha], branch: 'main' },
      stashFiles: [{ path: 'legacy.txt' }],
      currentHeadSha: headSha,
      currentBranch: 'main',
      changedSinceBasePaths: changedBetweenBaseAndHead,
    });
    assert.equal(dual.sameBase, false);
    assert.deepEqual(dual.driftingPaths, ['legacy.txt']);
    assert.equal(dual.cleanApplyLikely, false);

    assertUnrelatedEditsIntact(repo);
  } finally {
    cleanup();
  }
});

// ── OT-13.22 & OT-13.23 ─────────────────────────────────────────────────────

test('OT-13.22 & OT-13.23: estimates remaining bisect rounds after skipped commits and tracks test environment drift between candidates', () => {
  const { repo, cleanup } = initTempRepo();
  try {
    writeFileSync(join(repo, 'Cargo.lock'), '# lock v1\n');
    git(repo, ['add', 'Cargo.lock']);
    git(repo, ['commit', '-qm', 'lock v1']);
    const sha1 = git(repo, ['rev-parse', 'HEAD']);

    writeFileSync(join(repo, 'Cargo.lock'), '# lock v2\n');
    writeFileSync(join(repo, 'rust-toolchain.toml'), 'channel = "1.85"\n');
    git(repo, ['add', 'Cargo.lock', 'rust-toolchain.toml']);
    git(repo, ['commit', '-qm', 'bump toolchain and lock']);
    const sha2 = git(repo, ['rev-parse', 'HEAD']);

    seedUnrelatedStagedAndUnstaged(repo);

    const skips = countSkippedInBisectLog(
      'git bisect start\ngit bisect skip abc123\ngit bisect skip def456\n',
    );
    assert.equal(skips, 2);

    const est = estimateBisectRoundsAfterSkips(16, 4);
    assert.equal(est.testableCandidates, 12);
    assert.equal(est.minRounds, 4);
    assert.equal(est.worstCaseRounds, 5);
    assert.equal(est.ambiguousCulpritRange, false);

    const amb = estimateBisectRoundsAfterSkips(3, 2);
    assert.equal(amb.ambiguousCulpritRange, true);

    const changed = git(repo, ['diff', '--name-only', sha1, sha2]).split('\n').filter(Boolean);
    const alert = classifyBisectEnvironmentChanges(sha1, sha2, changed);
    assert.equal(alert.requiresAttention, true);
    assert.ok(alert.categories.includes('dependencies'));
    assert.ok(alert.categories.includes('toolchain'));

    assertUnrelatedEditsIntact(repo);
  } finally {
    cleanup();
  }
});

// ── OT-13.24 ────────────────────────────────────────────────────────────────

test('OT-13.24: exposes effective author identity and signing configuration before signing a commit', () => {
  const { repo, cleanup } = initTempRepo();
  try {
    git(repo, ['config', 'commit.gpgsign', 'true']);
    git(repo, ['config', 'gpg.format', 'ssh']);
    git(repo, ['config', 'user.signingkey', '~/.ssh/otto_ed25519.pub']);
    seedUnrelatedStagedAndUnstaged(repo);

    const name = git(repo, ['config', '--get', 'user.name']);
    const email = git(repo, ['config', '--get', 'user.email']);
    const key = git(repo, ['config', '--get', 'user.signingkey']);
    const summary = buildEffectiveSigningIdentity(
      {
        gpgsign: true,
        format: 'ssh',
        signing_key: key,
        user_name: name,
        user_email: email,
      },
      true,
      'local .git/config',
    );
    assert.equal(summary.readyToSign, true);
    assert.equal(summary.displayIdentity, 'Otto Tester <tester@otto.local>');
    assert.equal(summary.warnings.length, 0);
    assert.match(summary.detailLine, /Signing as Otto Tester <tester@otto\.local>/);
    assert.match(summary.detailLine, /ssh key ~\/\.ssh\/otto_ed25519\.pub/);

    assertUnrelatedEditsIntact(repo);
  } finally {
    cleanup();
  }
});

// ── OT-13.25 ────────────────────────────────────────────────────────────────

test('OT-13.25: finds unreachable local work through a read-only reflog scan without disturbing edits', () => {
  const { repo, cleanup } = initTempRepo();
  try {
    const keepSha = git(repo, ['rev-parse', 'HEAD']);
    writeFileSync(join(repo, 'abandoned.txt'), 'important lost idea\n');
    git(repo, ['add', 'abandoned.txt']);
    git(repo, ['commit', '-qm', 'lost local work']);
    const lostSha = git(repo, ['rev-parse', 'HEAD']);
    git(repo, ['reset', '--hard', keepSha]);

    seedUnrelatedStagedAndUnstaged(repo);

    const reflogRaw = git(repo, ['reflog', 'show', '-n', '20', '--format=%H%x1f%gd%x1f%gs']);
    const entries = reflogRaw
      .split('\n')
      .filter(Boolean)
      .map((line) => {
        const [sha, selector, subject] = line.split('\x1f');
        return { sha, selector, subject };
      });
    const reachable = new Set(git(repo, ['rev-list', '--branches', '--tags']).split('\n').filter(Boolean));
    const scanned = annotateReflogReachability(entries, reachable);
    const lost = scanned.items.find((item) => item.sha === lostSha);
    assert.ok(lost, 'lost commit must appear in read-only reflog scan');
    assert.equal(lost!.reachable, false);
    assert.equal(lost!.recoveryCommand, `git branch recovery/${lostSha.slice(0, 8)} ${lostSha}`);
    assert.ok(scanned.unreachableCount >= 1);

    assertUnrelatedEditsIntact(repo);
  } finally {
    cleanup();
  }
});

// ── Round 2 Regression Suite (OT-13.08, .10, .11, .12, .15, .17, .18, .19, .22, .23, .24, .25, .27) ──

test('OT-13.08 R2: flags untracked file inside submodule even with unchanged gitlink and separates unavailable status', () => {
  const dirtyUnchangedPointer = assessDirtySubmodulesBeforeCheckout('feature', [
    {
      path: 'deps/sub',
      recordedSha: '1111111111111111111111111111111111111111',
      pointerChanged: false,
      stagedCount: 0,
      unstagedCount: 0,
      untrackedCount: 1,
    },
  ]);
  assert.equal(dirtyUnchangedPointer.hasDirtySubmodules, true);
  assert.deepEqual(dirtyUnchangedPointer.blockingPaths, ['deps/sub']);
  assert.equal(dirtyUnchangedPointer.hasUnavailableSubmodules, false);

  const unavailable = assessDirtySubmodulesBeforeCheckout('feature', [
    {
      path: 'deps/offline',
      recordedSha: '1111111111111111111111111111111111111111',
      pointerChanged: false,
      stagedCount: 0,
      unstagedCount: 0,
      untrackedCount: 0,
      statusUnavailable: true,
    },
  ]);
  assert.equal(unavailable.hasDirtySubmodules, false);
  assert.equal(unavailable.hasUnavailableSubmodules, true);
  assert.deepEqual(unavailable.unavailablePaths, ['deps/offline']);
  assert.match(unavailable.warningTitle, /status unavailable/i);
});

test('OT-13.10 R2: distinguishes missing session data (unknown) from confirmed active/stopped/orphaned worktree locks', () => {
  const wt = {
    path: '/tmp/wt-agent',
    branch: 'otto/subagent/s1',
    locked: true,
    lock_reason: 'otto-agent:s1',
  };
  const unknown = correlateLockedWorktreeOwner(wt, [], false);
  assert.equal(unknown?.ownershipStatus, 'unknown');
  assert.equal(unknown?.isOrphanedLock, false);
  assert.match(unknown?.badgeLabel ?? '', /unverified/i);

  const active = correlateLockedWorktreeOwner(
    wt,
    [{ sessionId: 's1', agentName: 'Claude', provider: 'claude', status: 'running', worktreePath: '/tmp/wt-agent' }],
    true,
  );
  assert.equal(active?.ownershipStatus, 'active');
  assert.equal(active?.isOrphanedLock, false);

  const stopped = correlateLockedWorktreeOwner(
    wt,
    [{ sessionId: 's1', agentName: 'Claude', provider: 'claude', status: 'stopped', worktreePath: '/tmp/wt-agent' }],
    true,
  );
  assert.equal(stopped?.ownershipStatus, 'stopped');
  assert.equal(stopped?.isOrphanedLock, true);
});

test('OT-13.11 R2: shows tracking preview before ordinary clean first push and never claims first push on flagged repeat push', async () => {
  let confirmCalls: { message: string; title: string; existingUpstream?: string | null }[] = [];
  const firstRes = await runPushPreflight(
    'repo-1',
    { remote: 'origin', branch: 'feat/new' },
    {
      post: async () => ({ ok: true, commits_ahead: 2 }),
      tracking: {
        localBranch: 'feat/new',
        existingUpstream: null,
        remoteBranchExists: false,
        targetRemoteBranch: 'feat/new',
      },
      confirm: async (message, opts, tracking) => {
        confirmCalls.push({ message, title: opts.title, existingUpstream: tracking?.existingUpstream });
        return true;
      },
    },
  );
  assert.equal(firstRes.ok, true);
  assert.equal(confirmCalls.length, 1);
  assert.match(confirmCalls[0].message, /git push --set-upstream origin feat\/new/);

  confirmCalls = [];
  const repeatClean = await runPushPreflight(
    'repo-1',
    { remote: 'origin', branch: 'feat/new' },
    {
      post: async () => ({ ok: true, commits_ahead: 1 }),
      tracking: {
        localBranch: 'feat/new',
        existingUpstream: 'origin/feat/new',
        remoteBranchExists: true,
        targetRemoteBranch: 'feat/new',
      },
      confirm: async (message, opts, tracking) => {
        confirmCalls.push({ message, title: opts.title, existingUpstream: tracking?.existingUpstream });
        return true;
      },
    },
  );
  assert.equal(repeatClean.ok, true);
  assert.equal(confirmCalls.length, 0);

  const repeatFlagged = await runPushPreflight(
    'repo-1',
    { remote: 'origin', branch: 'feat/new' },
    {
      post: async () => ({
        ok: false,
        commits_ahead: 1,
        control_paths: [{ path: '.github/workflows/ci.yml', detail: 'workflow edit' }],
      }),
      tracking: {
        localBranch: 'feat/new',
        existingUpstream: 'origin/feat/new',
        remoteBranchExists: true,
        targetRemoteBranch: 'feat/new',
      },
      confirm: async (message, opts, tracking) => {
        confirmCalls.push({ message, title: opts.title, existingUpstream: tracking?.existingUpstream });
        return true;
      },
    },
  );
  assert.equal(repeatFlagged.ok, true);
  assert.equal(confirmCalls.length, 1);
  assert.equal(confirmCalls[0].existingUpstream, 'origin/feat/new');
  const repeatPreview = buildFirstPushTrackingPreview({
    localBranch: 'feat/new',
    existingUpstream: 'origin/feat/new',
    targetRemote: 'origin',
    targetRemoteBranch: 'feat/new',
    remoteBranchExists: true,
    commitsAhead: 1,
  });
  assert.equal(repeatPreview.isFirstPush, false);
  assert.match(repeatPreview.summary, /Already tracks origin\/feat\/new/);
});

test('OT-13.12 R2: swapping comparison sides while pinned updates the pin instead of comparing main...main', () => {
  const pinned = { repoId: 'r1', baseRef: 'main', baseSha: null, pinnedAt: 1 };
  const swap = planSwapComparisonSides(pinned, 'main', 'feature');
  assert.equal(swap.nextBase, 'feature');
  assert.equal(swap.nextRev, 'main');
  assert.equal(swap.nextPinnedBase, 'feature');
  const nextPair = resolvePinnedComparisonPair(
    { ...pinned, baseRef: swap.nextPinnedBase! },
    swap.nextBase,
    swap.nextRev,
  );
  assert.equal(nextPair.base, 'feature');
  assert.equal(nextPair.head, 'main');
});

test('OT-13.15 R2: buildSemanticTree groups Cargo.toml + Cargo.lock separately from main.rs with real file paths', () => {
  const built = buildSemanticTree([
    { path: 'Cargo.toml', orig_path: null, kind: 'modified', staged: false, unstaged: true },
    { path: 'Cargo.lock', orig_path: null, kind: 'modified', staged: false, unstaged: true },
    { path: 'src/main.rs', orig_path: null, kind: 'modified', staged: false, unstaged: true },
  ]);
  const depFolder = built.nodes.find((n) => n.type === 'folder' && n.path.startsWith('__deps__/'));
  assert.ok(depFolder && depFolder.type === 'folder');
  assert.deepEqual(
    depFolder.files.map((f) => f.path).sort(),
    ['Cargo.lock', 'Cargo.toml'],
  );
  const srcFolder = built.nodes.find((n) => n.type === 'folder' && n.path === 'src');
  assert.ok(srcFolder && srcFolder.type === 'folder');
  assert.deepEqual(srcFolder.files.map((f) => f.path), ['src/main.rs']);
});

test('OT-13.17, OT-13.18, OT-13.19 R2: internal spacing detection, 2-way omitted diff3 vs add/add, and reopen persistence', () => {
  const insertedWs = analyzeConflictWhitespace(['x=1'], ['x = 1']);
  assert.equal(insertedWs.whitespaceOnly, true);
  assert.ok(insertedWs.kinds.includes('internal_spacing'));
  assert.ok(!insertedWs.kinds.includes('indentation'));

  const extraWs = analyzeConflictWhitespace(['x  = 1'], ['x = 1']);
  assert.equal(extraWs.whitespaceOnly, true);
  assert.ok(extraWs.kinds.includes('internal_spacing'));
  assert.ok(!extraWs.kinds.includes('indentation'));

  const subst = analyzeConflictWhitespace(['x = 1'], ['x = 2']);
  assert.equal(subst.whitespaceOnly, false);

  const twoWayWithStage1 = explainConflictAncestor({
    operation: 'rebase',
    oursLabel: 'main',
    theirsLabel: 'feat commit',
    baseLines: [],
    hasBaseStage: true,
  });
  assert.equal(twoWayWithStage1.hasCommonAncestor, true);
  assert.equal(twoWayWithStage1.baseTextOmitted, true);
  assert.match(twoWayWithStage1.explanation, /rebase/);
  assert.match(twoWayWithStage1.explanation, /2-way/);

  const restoreLs = installMemoryLocalStorage();
  try {
    const opKey = 'merge\0feat\0';
    saveLastUnresolvedConflict('repo-reopen', opKey, 'A.ts');
    saveLastUnresolvedConflict('repo-reopen', opKey, 'B.ts');
    const reopened = pickReopenUnresolvedFile('repo-reopen', opKey, ['A.ts', 'B.ts']);
    assert.equal(reopened.path, 'B.ts');
    assert.equal(reopened.restoredFromRestart, true);
    clearLastUnresolvedConflict('repo-reopen');
  } finally {
    restoreLs();
  }
});

test('OT-13.22, OT-13.23, OT-13.24, OT-13.25 R2: bisect live-range skip intersection, rename env removal, author!=signer, and kept live reflog', () => {
  const log = 'git bisect start\ngit bisect skip 11111111\n';
  const liveCandidates = ['22222222', '33333333'];
  const activeSkips = countSkippedInBisectLog(log, liveCandidates);
  assert.equal(activeSkips, 0);
  const est = estimateBisectRoundsAfterSkips(liveCandidates.length, activeSkips);
  assert.equal(est.testableCandidates, 2);
  assert.equal(est.ambiguousCulpritRange, false);

  const renamedEnv = classifyBisectEnvironmentChanges('aaaaaaa', 'bbbbbbb', [
    { path: 'archived.txt', old_path: '.nvmrc' },
  ]);
  assert.equal(renamedEnv.status, 'changed');
  assert.equal(renamedEnv.requiresAttention, true);
  assert.ok(renamedEnv.changes.some((c) => c.path === '.nvmrc' && c.category === 'toolchain'));

  const unknownEnv = classifyBisectEnvironmentChanges('aaaaaaa', 'bbbbbbb', null);
  assert.equal(unknownEnv.status, 'unknown');
  assert.equal(unknownEnv.requiresAttention, true);

  const diffSigner = buildEffectiveSigningIdentity(
    { gpgsign: true, format: 'ssh', signing_key: '~/.ssh/id.pub', user_name: 'Alice', user_email: 'alice@example.com' },
    true,
    undefined,
    {
      author_name: 'Bob Original',
      author_email: 'bob@example.com',
      author_source: 'preserved from HEAD (amend)',
      committer_name: 'Alice',
      committer_email: 'alice@example.com',
      signing_enabled: true,
      signing_format: 'ssh',
      signing_key: '~/.ssh/id.pub',
    },
  );
  assert.equal(diffSigner.authorDiffersFromSigner, true);
  assert.match(diffSigner.detailLine, /Author Bob Original <bob@example\.com>/);
  assert.match(diffSigner.detailLine, /Signing as Alice <alice@example\.com>/);

  const reachSet = new Set(['sha-ancestor', 'sha-tip']);
  const annotated = annotateReflogReachability(
    [
      { sha: 'sha-ancestor', selector: 'HEAD@{1}', subject: 'ancestor A' },
      { sha: 'sha-tip', selector: 'refs/otto/keep/tip', subject: 'kept live tip', kept: true },
      { sha: 'sha-lost', selector: 'HEAD@{2}', subject: 'abandoned' },
    ],
    reachSet,
  );
  assert.equal(annotated.items[0].reachable, true);
  assert.equal(annotated.items[1].reachable, true);
  assert.equal(annotated.items[2].reachable, false);
  assert.equal(annotated.unreachableCount, 1);
});

test('OT-13.27 R2: unchanged PR head H with stale local-only target ref requires explicit acknowledgement', () => {
  const assessment = assessMergeRevisionChange({
    reviewedHead: '1111111111111111111111111111111111111111',
    liveHead: '1111111111111111111111111111111111111111',
    reviewedBase: 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
    liveBase: 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
    reviewedBaseSource: 'local_fallback',
    liveBaseSource: 'local_fallback',
    targetBranch: 'main',
  });
  assert.equal(assessment.baseIdentityStatus, 'unverifiable_local_only');
  assert.equal(assessment.requiresAck, true);
  assert.match(assessment.baseIdentityLabel, /unverifiable/i);
  assert.match(assessment.ackLabel, /without verified remote main/i);
});
