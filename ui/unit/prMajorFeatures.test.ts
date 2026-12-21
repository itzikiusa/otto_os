// Comprehensive unit tests for Pass 2 OT-13.27 and Pass 4 Major tasks
// OT-14.02, OT-14.03, and OT-14.26 (pure behavioral verification; zero .svelte source scraping).
import { test } from 'node:test';
import assert from 'node:assert/strict';
import type { DiffResp, FileDiff } from '../src/lib/api/types';
import {
  assessMergeRevisionChange,
  extractPrRevisionMeta,
  findTargetBranchSha,
  mergeAncestryCommits,
  type AncestryCommit,
} from '../src/modules/git/pr-merge-gate.ts';
import {
  computeReviewerCoverage,
  extractCoverageManifest,
  matchOwnershipPattern,
  parseCodeowners,
  solveMinimumHittingSet,
} from '../src/modules/git/prReviewerCoverage.ts';
import {
  emptyDependencyGraph,
  evaluateLandingPlan,
  linkPrerequisite,
  loadDependencyGraph,
  repointSupersededPrerequisite,
  saveDependencyGraph,
  syncProviderPrState,
  unlinkPrerequisite,
  updatePrNodeState,
} from '../src/modules/git/prDependencyGraph.ts';
import {
  buildOmissionLedger,
  createLargePrPatchLoader,
  extractRevisionMismatch,
  filterOmittedLedger,
  isSelectedFileOnlyMode,
  PatchRevisionMismatchError,
  shouldAutoPrefetchNeighbors,
  shouldViewportLoadFile,
  sliceManifestWindow,
  validatePatchRevision,
  wrapDiffFileLoaderWithRevisionCheck,
  type LargePrManifest,
} from '../src/modules/git/prLargeDiffLoader.ts';
import { PrefetchScheduler, neighbours } from '../src/modules/git/diff-prefetch.ts';
import { componentFunctions } from './componentFunctions.ts';
import { loadSource } from './sourceHarness.ts';

const sha = (prefix: string): string => `${prefix}${'0'.repeat(40 - prefix.length)}`;

function installMockStorage(): Map<string, string> {
  const store = new Map<string, string>();
  const storage = {
    getItem: (k: string) => store.get(k) ?? null,
    setItem: (k: string, v: string) => { store.set(k, String(v)); },
    removeItem: (k: string) => { store.delete(k); },
    clear: () => { store.clear(); },
    key: (i: number) => [...store.keys()][i] ?? null,
    get length() { return store.size; },
  };
  Object.defineProperty(globalThis, 'localStorage', { value: storage, configurable: true });
  return store;
}

// ── OT-13.27: Base-branch update distinct from PR head push ─────────────────

test('OT-13.27: advancing main without changing PR head produces base_branch_advanced, surfaces integration deltas, and checks CI combination', () => {
  const head = sha('1111aaa');
  const oldBase = sha('2222bbb');
  const newBase = sha('3333ccc');
  const oldMerge = sha('4444ddd');
  const newMerge = sha('5555eee');

  // Case 1: main advanced, CI ran only against old base -> requires explicit ack
  const staleCi = assessMergeRevisionChange({
    reviewedHead: head,
    liveHead: head,
    reviewedBase: oldBase,
    liveBase: newBase,
    targetBranch: 'main',
    reviewedMergeCommitSha: oldMerge,
    liveMergeCommitSha: newMerge,
    reviewedMergeable: true,
    liveMergeable: true,
    reviewedBehindBy: 0,
    liveBehindBy: 4,
    ci: {
      testedSha: head,
      testedBaseSha: oldBase,
      testedMergeCommitSha: oldMerge,
      ciState: 'success',
      totalChecks: 5,
    },
  });

  assert.equal(staleCi.kind, 'base_branch_advanced');
  assert.equal(staleCi.head.status, 'matched');
  assert.equal(staleCi.head.moved, false);
  assert.equal(staleCi.baseMoved, true);
  assert.equal(staleCi.ciCoverage, 'head_only_stale_base');
  assert.equal(staleCi.requiresAck, true);
  assert.match(staleCi.headline, /main advanced — PR head unchanged/i);
  assert.match(staleCi.detail, /did not change/i);
  assert.match(staleCi.ackLabel, /without fresh combined CI/i);
  assert.equal(staleCi.integration.mergeCommitChanged, true);
  assert.equal(staleCi.integration.behindCountChanged, true);
  assert.ok(staleCi.integration.summary.some((s) => /Merge commit changed/i.test(s)));
  assert.ok(staleCi.integration.summary.some((s) => /Behind main: 0 → 4 commits/i.test(s)));

  // Case 2: main advanced AND CI re-ran against the NEW merge commit -> verified current combination
  const freshCi = assessMergeRevisionChange({
    reviewedHead: head,
    liveHead: head,
    reviewedBase: oldBase,
    liveBase: newBase,
    targetBranch: 'main',
    reviewedMergeCommitSha: oldMerge,
    liveMergeCommitSha: newMerge,
    reviewedMergeable: true,
    liveMergeable: true,
    ci: {
      testedSha: head,
      testedBaseSha: newBase,
      testedMergeCommitSha: newMerge,
      ciState: 'success',
      totalChecks: 5,
    },
  });

  assert.equal(freshCi.kind, 'base_branch_advanced');
  assert.equal(freshCi.ciCoverage, 'current_combination');
  assert.equal(freshCi.requiresAck, false);
  assert.match(freshCi.ciCoverageLabel, /tested current combination/i);

  // Case 3: main advanced and introduced conflicts -> requires ack even if CI matched
  const conflicted = assessMergeRevisionChange({
    reviewedHead: head,
    liveHead: head,
    reviewedBase: oldBase,
    liveBase: newBase,
    targetBranch: 'main',
    reviewedMergeable: true,
    liveMergeable: false,
    ci: { testedSha: head, testedBaseSha: newBase, ciState: 'success', totalChecks: 2 },
  });
  assert.equal(conflicted.kind, 'base_branch_advanced');
  assert.equal(conflicted.integration.mergeableChanged, true);
  assert.equal(conflicted.requiresAck, true);
  assert.ok(conflicted.integration.summary.some((s) => /conflicts introduced/i.test(s)));
});

test('OT-13.27: distinguishes pr_head_pushed and both_advanced from base_branch_advanced', () => {
  const head1 = sha('aaaa111');
  const head2 = sha('bbbb222');
  const base1 = sha('cccc333');
  const base2 = sha('dddd444');
  const commits: AncestryCommit[] = [
    { sha: head2, parents: [head1] },
    { sha: head1, parents: [] },
  ];

  const pushedOnly = assessMergeRevisionChange({
    reviewedHead: head1,
    liveHead: head2,
    reviewedBase: base1,
    liveBase: base1,
    targetBranch: 'main',
    commits,
    ci: { testedSha: head1, testedBaseSha: base1, ciState: 'success', totalChecks: 3 },
  });
  assert.equal(pushedOnly.kind, 'pr_head_pushed');
  assert.equal(pushedOnly.head.moved, true);
  assert.equal(pushedOnly.head.count, 1);
  assert.equal(pushedOnly.baseMoved, false);
  assert.equal(pushedOnly.ciCoverage, 'stale_head');
  assert.equal(pushedOnly.requiresAck, true);
  assert.equal(pushedOnly.ackLabel, 'Merge including changes I have not reviewed');

  const both = assessMergeRevisionChange({
    reviewedHead: head1,
    liveHead: head2,
    reviewedBase: base1,
    liveBase: base2,
    targetBranch: 'main',
    commits,
    ci: { testedSha: head2, ciState: 'success', totalChecks: 3 },
  });
  assert.equal(both.kind, 'both_advanced');
  assert.equal(both.head.moved, true);
  assert.equal(both.baseMoved, true);
  assert.equal(both.requiresAck, true);
  assert.match(both.headline, /Both PR head and main changed/i);
  assert.match(both.ackLabel, /unreviewed PR commits and updated main/i);
});

test('OT-13.27: extracts optional provider metadata and locates target branch SHA from local log refs', () => {
  const meta = extractPrRevisionMeta(
    { head_sha: sha('1111111'), base_sha: sha('2222222'), merge_commit_sha: sha('3333333'), mergeable: true },
    { behind_by: 3, branch_freshness: 'behind', mergeable: false },
    { head_sha: sha('1111111'), tested_base_sha: sha('9999999'), ci: { state: 'success' }, checks: [{ name: 'test', state: 'success' }] },
  );
  assert.equal(meta.baseSha, sha('2222222'));
  assert.equal(meta.mergeCommitSha, sha('3333333'));
  assert.equal(meta.mergeable, false);
  assert.equal(meta.behindBy, 3);
  assert.equal(meta.freshness, 'behind');
  assert.equal(meta.ci.testedBaseSha, sha('9999999'));
  assert.equal(meta.ci.totalChecks, 1);

  const tip = findTargetBranchSha(
    [
      { sha: sha('aaaaaaa'), refs: ['HEAD -> feat/x'] },
      { sha: sha('bbbbbbb'), refs: ['main'] },
      { sha: sha('ccccccc'), refs: ['origin/main'] },
    ],
    'main',
  );
  assert.equal(tip, sha('ccccccc'));
});

// ── OT-14.02: Reviewer coverage from CODEOWNERS + exact smallest set ────────

test('OT-14.02: CODEOWNERS glob matching honors last-matching-rule-wins, root anchoring, **, and clearing rules', () => {
  assert.equal(matchOwnershipPattern('*.rs', 'crates/otto-git/src/lib.rs'), true);
  assert.equal(matchOwnershipPattern('/docs/', 'docs/arch/overview.md'), true);
  assert.equal(matchOwnershipPattern('/docs/', 'sub/docs/overview.md'), false);
  assert.equal(matchOwnershipPattern('docs/', 'sub/docs/overview.md'), true);
  assert.equal(matchOwnershipPattern('crates/**/tests/*.rs', 'crates/otto-git/tests/merge.rs'), true);

  const rules = parseCodeowners(`
    # Global fallback
    * @org/fallback
    # Specific areas
    /api/ @alice @bob
    /ui/ @bob @carol
    /infra/ @carol @dave
    # Clear ownership for scratch fixtures
    /scratch/
  `);
  assert.equal(rules.length, 5);
  assert.deepEqual(rules[4].owners, []);
});

test('OT-14.02: three owned areas compute exact smallest eligible reviewer set, exclude author, respect approvals, and list uncovered files', () => {
  const codeowners = `
    # Area 1: API
    /api/ @alice @bob
    # Area 2: UI
    /ui/ @bob @carol
    # Area 3: Billing
    /billing/ @alice @carol @dave
    # Area 4: Docs owned only by PR author
    /docs/ @author-dev
    # Explicitly unowned scratch dir
    /scratch/
  `;

  // Change 3 owned areas (api, ui, billing) + 2 uncovered files (docs owned only by author, unowned file, cleared scratch)
  // Notice: @bob covers api + ui, @alice covers api + billing, @carol covers ui + billing.
  // Smallest set covering all 3 areas has size 2 (NOT 3):
  //   - {@alice, @bob} -> covers 3 files (api + billing + ui) — wait: @bob covers 2 files (api+ui), @carol covers 2 files (ui+billing)
  // Let's make api have 2 files, ui 2 files, billing 1 file so tie-breaking by file coverage is tested!
  const result = computeReviewerCoverage({
    codeownersText: codeowners,
    changedPaths: [
      'api/routes.ts',
      'api/schema.ts',
      'ui/Panel.svelte',
      'ui/Card.svelte',
      'billing/ledger.ts',
      'docs/guide.md',
      'scratch/notes.txt',
      'README.md',
    ],
    author: '@author-dev',
  });

  // 5 covered files across 3 owned areas; 3 uncovered files with distinct reasons
  assert.equal(result.coveredFiles.length, 5);
  assert.equal(result.areas.length, 3);
  assert.equal(result.exactSolution, true);

  // Smallest eligible set must have size 2 (e.g. @bob covers 4 files [api+ui], plus @alice or @carol covering billing [3 files each] -> tie-break alphabetical picks @alice!)
  assert.equal(result.minimalReviewerSet.length, 2);
  const handles = result.minimalReviewerSet.map((r) => r.handle);
  assert.deepEqual(handles, ['@bob', '@alice']);

  // Verify every owned path is covered by at least one chosen reviewer
  const coveredByMinimal = new Set(result.minimalReviewerSet.flatMap((r) => r.coveredPaths));
  for (const p of result.coveredFiles) {
    assert.ok(coveredByMinimal.has(p), `expected minimal set to cover ${p}`);
  }

  // Remaining uncovered files identified with exact reasons
  const byPath = new Map(result.uncoveredFiles.map((u) => [u.path, u.reason]));
  assert.equal(result.uncoveredFiles.length, 3);
  assert.equal(byPath.get('docs/guide.md'), 'only_author_owned');
  assert.equal(byPath.get('scratch/notes.txt'), 'rule_has_no_owners');
  assert.equal(byPath.get('README.md'), 'no_matching_rule');

  // Now @bob approves: only billing remains unapproved, so minimal set shrinks to 1 reviewer!
  const afterApproval = computeReviewerCoverage({
    codeownersText: codeowners,
    changedPaths: [
      'api/routes.ts',
      'api/schema.ts',
      'ui/Panel.svelte',
      'ui/Card.svelte',
      'billing/ledger.ts',
      'README.md',
    ],
    author: '@author-dev',
    approvedReviewers: ['@bob'],
  });
  assert.equal(afterApproval.alreadyApprovedOwners.length, 1);
  assert.equal(afterApproval.alreadyApprovedOwners[0].handle, '@bob');
  assert.equal(afterApproval.approvedFiles.length, 4);
  assert.equal(afterApproval.minimalReviewerSet.length, 1);
  assert.equal(afterApproval.minimalReviewerSet[0].handle, '@alice');
  assert.deepEqual(afterApproval.minimalReviewerSet[0].coveredPaths, ['billing/ledger.ts']);
  assert.equal(afterApproval.overallMinimalSet.length, 2);
});

test('OT-14.02: exact branch-and-bound solver beats naive greedy on classic set-cover trap', () => {
  // Classic greedy trap:
  // Requirements: R0={g, a}, R1={g, a}, R2={g, b}, R3={a, c}, R4={b, d}, R5={a},? no keep degree >= 2:
  //   R0={g, a}, R1={g, b}, R2={g, c}, R3={a, d}, R4={b, e}, R5={c, f} -> wait optimal is {a,b,c} (3) vs {g,d,e,f} (4)!
  // Greedy picks `g` first (degree 3 vs 2 for a,b,c), forcing 4 reviewers {g, d, e, f}; exact B&B finds {a, b, c} (size 3)!
  const cov = new Map([
    ['g', 3],
    ['a', 2],
    ['b', 2],
    ['c', 2],
    ['d', 1],
    ['e', 1],
    ['f', 1],
  ]);
  const sol = solveMinimumHittingSet({
    owners: ['g', 'a', 'b', 'c', 'd', 'e', 'f'],
    fileCoverage: cov,
    requirements: [
      ['g', 'a'],
      ['g', 'b'],
      ['g', 'c'],
      ['a', 'd'],
      ['b', 'e'],
      ['c', 'f'],
    ],
  });
  assert.equal(sol.exact, true);
  assert.equal(sol.picked.length, 3);
  assert.deepEqual([...sol.picked].sort(), ['a', 'b', 'c']);
});

// ── OT-14.03: Cross-repo dependent PRs & superseding re-evaluation ──────────

test('OT-14.03: links cross-repo API and consumer PRs, computes landing order, and reevaluates after API PR is superseded', () => {
  installMockStorage();
  const apiPr = { repoId: 'repo-api', repoLabel: 'payments-api', prNumber: 101 };
  const consumerPr = { repoId: 'repo-web', repoLabel: 'checkout-web', prNumber: 204 };
  const apiReplacement = { repoId: 'repo-api', repoLabel: 'payments-api', prNumber: 142 };

  // 1. Link consumer -> API across repositories
  let g = emptyDependencyGraph();
  const linked = linkPrerequisite(g, consumerPr, apiPr, {
    reason: 'Requires /v2/checkout response fields',
    dependentMeta: { title: 'Adopt v2 checkout API', state: 'open' },
    prerequisiteMeta: { title: 'Add /v2/checkout endpoint', state: 'open' },
  });
  assert.equal(linked.added, true);
  assert.equal(linked.selfLoop, false);
  g = linked.graph;

  // Verify persistence roundtrip via safeJsonParse
  saveDependencyGraph(g);
  const reloaded = loadDependencyGraph();

  // 2. Verify required topological landing order: API #101 MUST land before Consumer #204
  const initialPlan = evaluateLandingPlan(reloaded, consumerPr);
  assert.equal(initialPlan.status, 'blocked');
  assert.equal(initialPlan.hasCycle, false);
  assert.deepEqual(
    initialPlan.landingOrder.map((s) => `${s.order}:${s.node.repoId}#${s.node.prNumber}`),
    ['1:repo-api#101', '2:repo-web#204'],
  );
  assert.equal(initialPlan.directPrerequisites[0].status, 'waiting_open');
  assert.ok(initialPlan.blockingReasons.some((r) => /payments-api #101/.test(r)));

  // 3. API PR #101 is superseded by #142 -> re-evaluate immediately!
  g = updatePrNodeState(
    reloaded,
    apiPr,
    { state: 'superseded', supersededBy: apiReplacement },
    { title: 'Add /v2/checkout endpoint (rebased)', state: 'open' },
  );
  const afterSuperseded = evaluateLandingPlan(g, consumerPr);
  assert.equal(afterSuperseded.status, 'blocked');
  assert.equal(afterSuperseded.directPrerequisites[0].status, 'blocked_superseded');
  assert.equal(afterSuperseded.directPrerequisites[0].needsRepoint, true);
  assert.equal(afterSuperseded.directPrerequisites[0].replacement?.prNumber, 142);
  assert.equal(afterSuperseded.supersededActions.length, 1);
  assert.equal(afterSuperseded.supersededActions[0].replacement.prNumber, 142);
  assert.ok(afterSuperseded.blockingReasons.some((r) => /superseded by payments-api #142/i.test(r)));

  // 4. One-click re-point to superseding PR #142 (still open -> still waiting on #142)
  const repointed = repointSupersededPrerequisite(g, consumerPr, apiPr);
  assert.equal(repointed.repointedTo?.prNumber, 142);
  g = repointed.graph;
  const afterRepointOpen = evaluateLandingPlan(g, consumerPr);
  assert.equal(afterRepointOpen.status, 'blocked');
  assert.deepEqual(
    afterRepointOpen.landingOrder.map((s) => `${s.order}:${s.node.repoId}#${s.node.prNumber}`),
    ['1:repo-api#142', '2:repo-web#204'],
  );
  assert.equal(afterRepointOpen.directPrerequisites[0].status, 'waiting_open');

  // 5. Once superseding PR #142 merges -> consumer PR #204 becomes READY!
  g = updatePrNodeState(g, apiReplacement, { state: 'merged' });
  const afterMerged = evaluateLandingPlan(g, consumerPr);
  assert.equal(afterMerged.status, 'ready');
  assert.deepEqual(afterMerged.blockingReasons, []);
  assert.equal(afterMerged.directPrerequisites[0].status, 'satisfied');
});

test('OT-14.03: detects cross-repo circular dependencies and handles malformed persisted JSON safely', () => {
  const store = installMockStorage();
  store.set('otto_pr_dependency_graph_v1', '{broken-json');
  assert.deepEqual(loadDependencyGraph(), emptyDependencyGraph());

  const a = { repoId: 'svc-a', prNumber: 1 };
  const b = { repoId: 'svc-b', prNumber: 2 };
  let g = emptyDependencyGraph();
  g = linkPrerequisite(g, a, b).graph;
  g = linkPrerequisite(g, b, a).graph;

  const plan = evaluateLandingPlan(g, a);
  assert.equal(plan.hasCycle, true);
  assert.equal(plan.status, 'cycle');
  assert.deepEqual(plan.cycleKeys, ['svc-a#1', 'svc-b#2']);
  assert.ok(plan.blockingReasons.some((r) => /Circular PR dependency/i.test(r)));

  g = unlinkPrerequisite(g, b, a);
  const fixed = evaluateLandingPlan(g, a);
  assert.equal(fixed.hasCycle, false);
  assert.equal(fixed.status, 'blocked');
});

// ── OT-14.26: 5,000-file PR fixture, on-demand loading, omission ledger, revision mismatch ──

function makeSummaryFile(i: number, overrides?: Partial<FileDiff>): FileDiff {
  return {
    path: `packages/pkg-${Math.floor(i / 100)}/src/file-${String(i).padStart(4, '0')}.ts`,
    old_path: null,
    is_binary: false,
    hunks: [],
    hunks_omitted: true,
    too_large: false,
    added: 12,
    deleted: 3,
    status: 'modified',
    ...overrides,
  };
}

test('OT-14.26: 5,000-file PR fixture loads ONLY the selected patch, accounts for every omitted path, and enforces LRU cache', async () => {
  const expectedHead = sha('abc1234');
  const expectedBase = sha('def5678');

  // Simulate a 5,000-file PR where provider listed 3,000 files (2,000 truncated unlisted),
  // plus 2 binaries, 1 generated lockfile, and 1 patch-byte-cap file inside the 3,000 listed.
  const listedFiles: FileDiff[] = [];
  for (let i = 0; i < 3000; i++) {
    if (i === 10) {
      listedFiles.push(makeSummaryFile(i, { path: 'assets/logo.png', is_binary: true, hunks_omitted: false }));
    } else if (i === 20) {
      listedFiles.push(makeSummaryFile(i, { path: 'assets/hero.webp', is_binary: true, hunks_omitted: false }));
    } else if (i === 30) {
      listedFiles.push(makeSummaryFile(i, { path: 'package-lock.json', hunks_omitted: true }));
    } else if (i === 40) {
      listedFiles.push(makeSummaryFile(i, { path: 'data/huge-bundle.json', too_large: true, hunks_omitted: true }));
    } else {
      listedFiles.push(makeSummaryFile(i));
    }
  }

  const manifest: LargePrManifest = {
    expectedHeadSha: expectedHead,
    expectedBaseSha: expectedBase,
    reportedTotalFiles: 5000,
    files: listedFiles,
    truncated: true,
  };

  // Virtual windowing over 3,000 manifest files is instant and slices accurately
  const slice = sliceManifestWindow(manifest.files, 1500, 25);
  assert.equal(slice.totalMatched, 3000);
  assert.equal(slice.items.length, 25);
  assert.equal(slice.items[0].path, listedFiles[1500].path);

  // Track exact fetch calls — prove ONLY the selected file is fetched!
  const fetchedPaths: string[] = [];
  const loader = createLargePrPatchLoader({
    expectedHeadSha: expectedHead,
    expectedBaseSha: expectedBase,
    maxCachedPatches: 2,
    fetchFilePatch: async (file) => {
      fetchedPaths.push(file.path);
      return {
        responseHeadSha: expectedHead,
        responseBaseSha: expectedBase,
        file: {
          ...file,
          hunks_omitted: false,
          hunks: [
            {
              header: '@@ -1,2 +1,3 @@',
              lines: [{ origin: 'add', content: '+export const ok = true;', old_line: null, new_line: 2 }],
            },
          ],
        },
      };
    },
  });

  // Select 1 file out of 5,000
  const selected = listedFiles[1234];
  const res1 = await loader.loadSelected(selected);
  assert.equal(res1.ok, true);
  if (res1.ok) {
    assert.equal(res1.fromCache, false);
    assert.equal(res1.file?.hunks.length, 1);
  }
  assert.deepEqual(fetchedPaths, [selected.path]); // ONLY 1 file loaded!

  // Second access hits LRU cache (zero extra fetch)
  const res1Cached = await loader.loadSelected(selected);
  assert.equal(res1Cached.ok, true);
  if (res1Cached.ok) assert.equal(res1Cached.fromCache, true);
  assert.equal(fetchedPaths.length, 1);

  // Build exact omission ledger for the 5,000-file PR
  const ledger = buildOmissionLedger(manifest, loader.loadedPaths());
  assert.equal(ledger.reportedTotalFiles, 5000);
  assert.equal(ledger.loadedCount, 1);
  assert.equal(ledger.deferredCount, 2995); // 3000 - 1 loaded - 4 omitted (2 binary + 1 generated + 1 byte cap)
  assert.equal(ledger.omittedEntries.length, 4);
  assert.equal(ledger.providerTruncatedUnlistedCount, 2000);
  assert.equal(ledger.totalOmitted, 2004);
  assert.equal(ledger.totalAccounted, 5000); // EVERY SINGLE FILE ACCOUNTED FOR!
  assert.equal(ledger.truncated, true);
  assert.equal(ledger.byReason.provider_truncation, 2000);
  assert.equal(ledger.byReason.binary_file, 2);
  assert.equal(ledger.byReason.generated_file, 1);
  assert.equal(ledger.byReason.patch_byte_cap, 1);
  assert.match(ledger.summaryLine, /Showing 1 loaded patch/);
  assert.match(ledger.summaryLine, /2,995 deferred/);
  assert.match(ledger.summaryLine, /2,004 omitted/);

  // Search omitted-path ledger
  assert.equal(filterOmittedLedger(ledger.omittedEntries, 'lock').length, 1);
  assert.equal(filterOmittedLedger(ledger.omittedEntries, '', 'binary_file').length, 2);

  // Verify LRU eviction when maxCachedPatches = 2
  await loader.loadSelected(listedFiles[1235]);
  await loader.loadSelected(listedFiles[1236]);
  assert.equal(loader.stats().cachedCount, 2);
  assert.equal(loader.stats().evictions, 1);
  assert.equal(loader.getCached(selected.path), null);
});

test('OT-14.26: detects provider revision mismatch (head or base) and refuses to cache or render mismatched patch content', async () => {
  const expectedHead = sha('1111aaa');
  const wrongHead = sha('9999fff');
  const expectedBase = sha('2222bbb');
  const wrongBase = sha('8888eee');

  // Pure revision validator checks head, base, and both
  assert.equal(
    validatePatchRevision({ path: 'a.ts', expectedHeadSha: expectedHead, responseHeadSha: expectedHead }),
    null,
  );
  const headErr = validatePatchRevision({
    path: 'a.ts',
    expectedHeadSha: expectedHead,
    responseHeadSha: wrongHead,
  });
  assert.equal(headErr?.kind, 'head_mismatch');

  const baseErr = validatePatchRevision({
    path: 'a.ts',
    expectedHeadSha: expectedHead,
    expectedBaseSha: expectedBase,
    responseHeadSha: expectedHead,
    responseBaseSha: wrongBase,
  });
  assert.equal(baseErr?.kind, 'base_mismatch');

  const bothErr = validatePatchRevision({
    path: 'a.ts',
    expectedHeadSha: expectedHead,
    expectedBaseSha: expectedBase,
    responseHeadSha: wrongHead,
    responseBaseSha: wrongBase,
  });
  assert.equal(bothErr?.kind, 'both_mismatch');

  // Loader rejects mismatched patch and leaves cache empty
  let callbackMismatchPath: string | null = null;
  const loader = createLargePrPatchLoader({
    expectedHeadSha: expectedHead,
    expectedBaseSha: expectedBase,
    onRevisionMismatch: (m) => { callbackMismatchPath = m.path; },
    fetchFilePatch: async (file) => ({
      responseHeadSha: wrongHead,
      responseBaseSha: expectedBase,
      file: {
        ...file,
        hunks_omitted: false,
        hunks: [{ header: '@@ -1 +1 @@', lines: [{ origin: 'add', content: '+STALE', old_line: null, new_line: 1 }] }],
      },
    }),
  });

  const target = makeSummaryFile(42);
  const res = await loader.loadSelected(target);
  assert.equal(res.ok, false);
  if (!res.ok) {
    assert.equal(res.kind, 'revision_mismatch');
    if (res.kind === 'revision_mismatch') {
      assert.equal(res.mismatch.kind, 'head_mismatch');
      assert.match(res.mismatch.message, /Refusing to display stale patch/i);
    }
  }
  assert.equal(callbackMismatchPath, target.path);
  assert.equal(loader.getCached(target.path), null);
  assert.equal(loader.stats().cachedCount, 0);
  assert.equal(loader.stats().mismatchCount, 1);

  // Wrapped DiffFileLoader throws PatchRevisionMismatchError for DiffViewer integration
  const wrapped = wrapDiffFileLoaderWithRevisionCheck(
    async (f) => ({ ...f, head_sha: wrongHead } as FileDiff),
    () => ({ headSha: expectedHead, baseSha: expectedBase }),
  );
  await assert.rejects(
    () => wrapped(target, { full: false, signal: new AbortController().signal }),
    (e: unknown) => e instanceof PatchRevisionMismatchError && e.mismatch.kind === 'head_mismatch',
  );
});

// ── Round 2 Regressions (OT-13.27, OT-14.02, OT-14.03, OT-14.26) ───────────

test('OT-13.27 regression: unchanged head H with main advancing A -> B refreshes target tip and requires base-change ack; unavailable identity/CI is reported explicitly', async () => {
  const headH = sha('1111hhh');
  const baseA = sha('aaaa000');
  const baseB = sha('bbbb111');
  const fetchedUrls: string[] = [];

  // Drive PrMergeModal.refreshTargetRevision directly with moved=false (head H unchanged!).
  const modal = componentFunctions(
    new URL('../src/modules/git/PrMergeModal.svelte', import.meta.url),
    ['refreshTargetRevision'],
    {
      probeTick: 0,
      liveBaseLoading: false,
      liveTargetBranchSha: null,
      liveRemoteTargetSha: null,
      unseenCommits: null,
      findTargetBranchSha,
      mergeAncestryCommits,
      api: {
        get: async (url: string) => {
          fetchedUrls.push(url);
          if (url.includes('/remote-ref')) {
            return { sha: baseB, source: 'forge' };
          }
          return [
            { sha: baseB, refs: ['origin/main'] },
            { sha: baseA, refs: [] },
          ];
        },
      },
    },
  );

  await modal.refreshTargetRevision('r1', 12, 0, false, 'main', () => true);
  assert.equal(fetchedUrls.length, 2, 'fetches target branch log and remote-ref even when PR head is unchanged');
  assert.match(fetchedUrls[0], /\/repos\/r1\/log\?all=true&limit=250$/);
  assert.match(fetchedUrls[1], /\/repos\/r1\/remote-ref\?branch=main$/);
  assert.equal(modal.liveTargetBranchSha, baseB);
  assert.equal(modal.liveRemoteTargetSha, baseB);
  assert.equal(modal.liveBaseLoading, false);

  // Same freshness category ('behind' -> 'behind'), unchanged head H, base moved A -> B:
  const movedBase = assessMergeRevisionChange({
    reviewedHead: headH,
    liveHead: headH,
    reviewedBase: baseA,
    liveBase: modal.liveTargetBranchSha,
    targetBranch: 'main',
    reviewedFreshness: 'behind',
    liveFreshness: 'behind',
    ci: { testedSha: headH, ciState: 'success', totalChecks: 3 },
  });
  assert.equal(movedBase.kind, 'base_branch_advanced');
  assert.equal(movedBase.head.moved, false);
  assert.equal(movedBase.baseMoved, true);
  assert.equal(movedBase.baseIdentityStatus, 'verified_moved');
  assert.equal(movedBase.requiresAck, true, 'must require base-change acknowledgment');
  assert.match(movedBase.headline, /main advanced — PR head unchanged/i);

  // When base identity and CI combination metadata are unavailable, report both explicitly.
  const unavailable = assessMergeRevisionChange({
    reviewedHead: headH,
    liveHead: headH,
    reviewedBase: null,
    liveBase: null,
    targetBranch: 'main',
    ci: { testedSha: headH, ciState: 'success', totalChecks: 2 },
  });
  assert.equal(unavailable.kind, 'unchanged');
  assert.equal(unavailable.baseIdentityStatus, 'unavailable');
  assert.match(unavailable.baseIdentityLabel, /unavailable/i);
  assert.equal(unavailable.ciCoverage, 'unknown');
  assert.match(unavailable.ciCoverageLabel, /unavailable/i);
});

test('OT-14.02 regression: truncated three-area PR marks coverage partial with unassessed count and includes explicit omitted_paths when provided', () => {
  const codeowners = [
    '/api/ @alice',
    '/ui/ @bob',
    '/infra/ @carol',
  ].join('\n');

  // Case 1: diff.truncated=true with only 2 listed areas covered by approvals, 3rd area omitted without path listing.
  const truncatedDiff = {
    files: [
      { path: 'api/routes.ts', old_path: null, is_binary: false, hunks: [] },
      { path: 'ui/App.svelte', old_path: null, is_binary: false, hunks: [] },
    ],
    truncated: true,
    total_files: 3,
  } as unknown as DiffResp;

  const manifest = extractCoverageManifest(truncatedDiff, null);
  assert.equal(manifest.truncated, true);
  assert.equal(manifest.reportedTotalFiles, 3);
  assert.deepEqual(manifest.changedPaths, ['api/routes.ts', 'ui/App.svelte']);

  const partialRes = computeReviewerCoverage({
    codeownersText: codeowners,
    changedPaths: manifest.changedPaths,
    approvedReviewers: ['@alice', '@bob'],
    truncated: manifest.truncated,
    reportedTotalFiles: manifest.reportedTotalFiles,
  });
  assert.equal(partialRes.partial, true, 'must label coverage partial when diff is truncated');
  assert.equal(partialRes.reportedTotalFiles, 3);
  assert.equal(partialRes.unassessedCount, 1, 'must surface exact unassessed file count');
  assert.match(partialRes.completenessNotice ?? '', /Partial coverage: 1 omitted file not assessed/i);

  // Case 2: diff carries explicit omitted_paths for the 3rd area -> included in solver so @carol is suggested!
  const withOmittedPaths = {
    ...truncatedDiff,
    omitted_paths: [{ path: 'infra/deploy.tf', reason: 'provider_truncation' }],
  } as unknown as DiffResp;
  const fullManifest = extractCoverageManifest(withOmittedPaths, null);
  assert.deepEqual(fullManifest.changedPaths, ['api/routes.ts', 'ui/App.svelte', 'infra/deploy.tf']);
  const fullRes = computeReviewerCoverage({
    codeownersText: codeowners,
    changedPaths: fullManifest.changedPaths,
    approvedReviewers: ['@alice', '@bob'],
    truncated: fullManifest.truncated,
    reportedTotalFiles: fullManifest.reportedTotalFiles,
  });
  assert.deepEqual(fullRes.minimalReviewerSet.map((r) => r.handle), ['@carol']);

  // Case 3: diff.truncated=true without total_files -> partial with unknown omitted count.
  const unknownCountManifest = extractCoverageManifest({ files: truncatedDiff.files, truncated: true }, null);
  const unknownRes = computeReviewerCoverage({
    codeownersText: codeowners,
    changedPaths: unknownCountManifest.changedPaths,
    approvedReviewers: ['@alice', '@bob'],
    truncated: unknownCountManifest.truncated,
    reportedTotalFiles: unknownCountManifest.reportedTotalFiles,
  });
  assert.equal(unknownRes.partial, true);
  assert.equal(unknownRes.unassessedCount, null);
  assert.match(unknownRes.completenessNotice ?? '', /truncated/i);
});

test('OT-14.03 regression: opening superseded PR #101 (reported closed by forge) preserves supersededBy #142 and repoint action on consumer', () => {
  installMockStorage();
  const apiPr = { repoId: 'repo-api', repoLabel: 'payments-api', prNumber: 101 };
  const consumerPr = { repoId: 'repo-web', repoLabel: 'checkout-web', prNumber: 204 };
  const replacementPr = { repoId: 'repo-api', repoLabel: 'payments-api', prNumber: 142 };

  let g = emptyDependencyGraph();
  g = linkPrerequisite(g, consumerPr, apiPr, { prerequisiteMeta: { state: 'open', title: 'Old API' } }).graph;
  g = updatePrNodeState(g, apiPr, { state: 'superseded', supersededBy: replacementPr }, { state: 'open', title: 'New API' });
  saveDependencyGraph(g);

  // Open API #101 where the forge reports state='closed' (or 'declined'):
  const syncedClosed = syncProviderPrState(loadDependencyGraph(), apiPr, {
    providerState: 'closed',
    title: 'Old API (closed)',
  });
  assert.equal(syncedClosed.changed, true, 'title refresh applies without dropping supersession');
  assert.equal(syncedClosed.graph.nodes['repo-api#101'].state, 'superseded');
  assert.equal(syncedClosed.graph.nodes['repo-api#101'].supersededBy?.prNumber, 142);
  saveDependencyGraph(syncedClosed.graph);

  // Return to consumer #204: replacement #142 and repoint action MUST remain intact!
  const reloaded = loadDependencyGraph();
  const plan = evaluateLandingPlan(reloaded, consumerPr);
  assert.equal(plan.status, 'blocked');
  assert.equal(plan.directPrerequisites[0].status, 'blocked_superseded');
  assert.equal(plan.directPrerequisites[0].needsRepoint, true);
  assert.equal(plan.directPrerequisites[0].replacement?.prNumber, 142);
  assert.equal(plan.supersededActions.length, 1);

  const repointed = repointSupersededPrerequisite(reloaded, consumerPr, apiPr);
  assert.equal(repointed.repointedTo?.prNumber, 142);

  // If the original PR #101 itself actually merged, provider sync transitions it to merged.
  const syncedMerged = syncProviderPrState(syncedClosed.graph, apiPr, { providerState: 'merged' });
  assert.equal(syncedMerged.graph.nodes['repo-api#101'].state, 'merged');
});

test('OT-14.26 regression: 5,000-file PR in selected-file mode suppresses automatic neighbor prefetch and unselected viewport loads past prefetch delay', async () => {
  const files = Array.from({ length: 5_000 }, (_, i) => makeSummaryFile(i));
  const selectedPath = files[0].path;
  const neighborPath = files[1].path;

  const selectedFileMode = isSelectedFileOnlyMode({
    prMode: true,
    fileCount: files.length,
    truncated: false,
    reader: null,
  });
  assert.equal(selectedFileMode, true);
  assert.equal(
    shouldAutoPrefetchNeighbors({ prMode: true, fileCount: files.length, truncated: false, reader: null, search: '' }),
    false,
    'neighbor prefetch MUST stay disabled on 5,000-file PR',
  );
  assert.equal(
    shouldViewportLoadFile({ selectedFileMode, path: selectedPath, selectedPath, explicitlyExpanded: true }),
    true,
  );
  assert.equal(
    shouldViewportLoadFile({ selectedFileMode, path: neighborPath, selectedPath, explicitlyExpanded: false }),
    false,
    'unselected neighbor B MUST NOT auto-load in viewport',
  );

  // Exercise the real PrefetchScheduler with DiffViewer's exact guard past the 250ms delay.
  const requestedPaths: string[] = [];
  const prefetch = new PrefetchScheduler({
    run: async (p) => { requestedPaths.push(p); },
    wanted: () => true,
    busy: () => 0,
    full: () => false,
  });
  const fileOrder = files.map((f) => f.path);
  const planIfAllowed = () => {
    if (!shouldAutoPrefetchNeighbors({ prMode: true, fileCount: files.length, truncated: false, reader: null, search: '' })) {
      prefetch.reset();
      return;
    }
    prefetch.planSoon(() => neighbours(fileOrder, 0), 30);
  };
  planIfAllowed();
  await new Promise((r) => setTimeout(r, 80));
  assert.deepEqual(requestedPaths, [], 'zero neighbor requests may fire after prefetch delay in selected-file mode');
});

test('OT-14.26 regression: production diff-load.ts validates raw envelope head_sha/base_sha BEFORE pick and NEVER caches mismatched bytes', async () => {
  const headA = sha('aaaa1111');
  const headB = sha('bbbb2222');
  const baseA = sha('base1111');
  const baseB = sha('base9999');

  const rawFile = {
    path: 'src/a.ts',
    old_path: null,
    is_binary: false,
    hunks: [{ header: '@@ -1 +1 @@', lines: [{ origin: 'add', content: 'const x = 1;', old_line: null, new_line: 1 }] }],
  };

  let callCount = 0;
  let nextEnvelope: Record<string, unknown> = { head_sha: headB, base_sha: baseA, files: [rawFile] };
  const api = {
    get: async () => {
      callCount += 1;
      return nextEnvelope;
    },
  };
  const diffLoad = loadSource(new URL('../src/lib/diff/diff-load.ts', import.meta.url), {
    '../api/client': { api },
  });

  const loader = diffLoad.prDiffFileLoader('r1', 7, () => ({ headSha: headA, baseSha: baseA }));
  const wrapped = wrapDiffFileLoaderWithRevisionCheck(loader, () => ({ headSha: headA, baseSha: baseA }));

  // 1. Server returns envelope head_sha=B with a normal file entry carrying NO head_sha -> rejected BEFORE pick/cache!
  await assert.rejects(
    () => wrapped(rawFile as unknown as FileDiff, { full: false, signal: new AbortController().signal }),
    (e: unknown) => {
      const m = extractRevisionMismatch(e);
      return e instanceof PatchRevisionMismatchError && m?.kind === 'head_mismatch' && m.responseHeadSha === headB;
    },
  );
  await new Promise((r) => setImmediate(r));
  const snapAfterHeadMismatch = diffLoad.prCacheSnapshot() as [string, number][];
  assert.equal(snapAfterHeadMismatch.find(([k]) => k === 'r1#7')?.[1] ?? 0, 0, 'mismatched head bytes MUST NOT be cached');

  // 2. Server returns envelope head_sha=A, base_sha=baseB -> rejected for base mismatch and NOT cached!
  nextEnvelope = { head_sha: headA, base_sha: baseB, files: [rawFile] };
  await assert.rejects(
    () => wrapped(rawFile as unknown as FileDiff, { full: false, signal: new AbortController().signal }),
    (e: unknown) => e instanceof PatchRevisionMismatchError && e.mismatch.kind === 'base_mismatch',
  );
  await new Promise((r) => setImmediate(r));
  const snapAfterBaseMismatch = diffLoad.prCacheSnapshot() as [string, number][];
  assert.equal(snapAfterBaseMismatch.find(([k]) => k === 'r1#7')?.[1] ?? 0, 0, 'mismatched base bytes MUST NOT be cached');
  assert.equal(callCount, 2, 'neither rejected mismatch served from cache');

  // 3. Server returns matching envelope head_sha=A, base_sha=baseA -> succeeds and caches cleanly!
  nextEnvelope = { head_sha: headA, base_sha: baseA, files: [rawFile] };
  const okFile = await wrapped(rawFile as unknown as FileDiff, { full: false, signal: new AbortController().signal });
  assert.equal(okFile?.path, 'src/a.ts');
  assert.equal(callCount, 3);
  await new Promise((r) => setImmediate(r));
  const snapAfterOk = diffLoad.prCacheSnapshot() as [string, number][];
  assert.ok((snapAfterOk.find(([k]) => k === 'r1#7')?.[1] ?? 0) > 0, 'matching revision caches cleanly');
});
