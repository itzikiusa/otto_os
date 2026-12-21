import { onDestroy } from 'svelte';
import { api } from '../../lib/api/client';
import type {
  CommitInfo,
  DiffResp,
  FileDiff,
  PrChecksResp,
  PrCommit,
  PrDetail,
  PrListResp,
  RefsResp,
  RepoStatusResp,
} from '../../lib/api/types';
import {
  buildFallbackCommitTouches,
  buildSiblingBranchCommitsFromLog,
  detectInheritedFeatureCommits,
  explainLocalVsProviderDiff,
  identifyGeneratedAndSourcePairs,
  inferFileDependenciesFromDiff,
  mapRefsToBranchTips,
  suggestPrSplits,
  type DiffSnapshotInput,
} from './prDiffIntelligence';
import {
  detectDuplicateMergedPatch,
  linkRevertedPrEvidence,
  loadComparablePrPatchFiles,
  resolveRevertedPrEvidence,
  type MergedPatchCandidate,
  type OriginalPrAcceptanceEvidence,
} from './prForgeGovernance';

interface Inputs {
  readonly repoId: string | undefined;
  readonly pr: PrDetail;
  readonly diff: DiffResp | null;
  readonly commits: PrCommit[] | null;
  readonly loadedDiffHead: string;
  readonly diffIsStale: boolean;
  readonly showIntel: boolean;
}

/** Repository and forge queries are scoped to the active PR and its reviewed revision. */
export function createPrRepositoryInsights(input: Inputs) {
  const repoId = $derived(input.repoId);
  const pr = $derived(input.pr);
  const diff = $derived(input.diff);
  const commits = $derived(input.commits);
  const loadedDiffHead = $derived(input.loadedDiffHead);
  const diffIsStale = $derived(input.diffIsStale);
  const showIntel = $derived(input.showIntel);
  const headSha = $derived(pr.head_sha ?? '');
  const files = $derived(diff?.files ?? []);
  let disposed = false;
  onDestroy(() => { disposed = true; });

  // OT-14.05: Load local branch SHAs from `/refs` (not `/branches`, which omits
  // commit SHAs) so unlabelled inherited commits from sibling branches contribute evidence.
  let siblingBranchCommits = $state.raw<Record<string, string[]>>({});
  let siblingLoadedKey = '';
  $effect(() => {
    const rid = repoId;
    const src = pr.source_branch;
    const tgt = pr.target_branch;
    const commitRangeHead = commits && commits.length > 0 ? commits[commits.length - 1].sha : headSha;
    const key = rid ? `${rid}:${src}->${tgt}@${commitRangeHead}` : '';
    if (!rid || !key || !commits || commits.length === 0 || siblingLoadedKey === key) return;
    siblingLoadedKey = key;
    void Promise.all([
      api.bg.get<RefsResp>(`/repos/${encodeURIComponent(rid)}/refs`).catch(() => null),
      api.bg.get<CommitInfo[]>(`/repos/${encodeURIComponent(rid)}/log?all=true&limit=250`).catch(() => [] as CommitInfo[]),
    ]).then(([refs, logCommits]) => {
      if (disposed || siblingLoadedKey !== key) return;
      siblingBranchCommits = buildSiblingBranchCommitsFromLog({
        sourceBranch: src,
        targetBranch: tgt,
        branches: mapRefsToBranchTips(refs),
        logCommits,
      });
    });
  });

  // Pin inherited-commit analysis to the reviewed commits range head (independent of live head, OT-14.05).
  const commitsRangeHead = $derived(
    commits && commits.length > 0 ? commits[commits.length - 1].sha : headSha,
  );
  const inherited = $derived(
    commits && commits.length > 0
      ? detectInheritedFeatureCommits({
          headSha: commitsRangeHead,
          sourceBranch: pr.source_branch,
          targetBranch: pr.target_branch,
          prTitle: pr.title,
          commits,
          siblingBranchCommits,
        })
      : null,
  );

  // OT-14.04: Carry actual loaded diff SHA + coupling evidence (commitTouches + inferred fileDependencies).
  const splitPlan = $derived(
    files.length >= 2 && loadedDiffHead && !diffIsStale
      ? suggestPrSplits({
          headSha: loadedDiffHead,
          sourceBranch: pr.source_branch,
          prTitle: pr.title,
          files,
          commitTouches: buildFallbackCommitTouches(commits, files),
          fileDependencies: inferFileDependenciesFromDiff(files),
        })
      : null,
  );

  const genReport = $derived(
    files.length > 0
      ? identifyGeneratedAndSourcePairs(files, { headSha: loadedDiffHead || headSha })
      : null,
  );

  // OT-14.22: Detect revert markers first (both PR-number and SHA-only forms),
  // then resolve and verify the original merge commit before attributing checks.
  const baseRevertProbe = $derived(
    linkRevertedPrEvidence({
      headSha,
      title: pr.title,
      description: pr.description_md,
      commits: commits ?? undefined,
      knownEvidence: [],
    }),
  );
  let resolvedRevertEvidence = $state.raw<OriginalPrAcceptanceEvidence[]>([]);
  let revertUnavailableReason = $state<string | null>(null);
  let revertFetchedKey = '';
  $effect(() => {
    const rid = repoId;
    const origNum = baseRevertProbe.revertedPrNumber;
    const origSha = baseRevertProbe.revertedCommitSha;
    const key =
      rid && baseRevertProbe.isRevertPr && (origNum !== null || Boolean(origSha))
        ? `${rid}#${origNum ?? 'sha'}:${origSha ?? ''}`
        : '';
    if (!key || revertFetchedKey === key) return;
    revertFetchedKey = key;
    resolvedRevertEvidence = [];
    revertUnavailableReason = null;
    void (async () => {
      try {
        const outcome = await resolveRevertedPrEvidence(baseRevertProbe, {
          getPr: (n) =>
            api.bg.get<PrDetail>(`/repos/${encodeURIComponent(rid!)}/prs/${n}`).catch(() => null),
          getChecks: (n) =>
            api.bg
              .get<PrChecksResp & { tested_sha?: string | null; merge_commit_sha?: string | null }>(
                `/repos/${encodeURIComponent(rid!)}/prs/${n}/checks`,
              )
              .catch(() => null),
          listMergedPrs: async () => {
            const res = await api.bg
              .get<PrListResp>(`/repos/${encodeURIComponent(rid!)}/prs?state=merged&per_page=30`)
              .catch(() => null);
            return res?.items ?? [];
          },
          getLocalLog: () =>
            api.bg
              .get<CommitInfo[]>(`/repos/${encodeURIComponent(rid!)}/log?all=true&limit=250`)
              .catch(() => [] as CommitInfo[]),
        });
        if (disposed || revertFetchedKey !== key) return;
        resolvedRevertEvidence = outcome.evidence ? [outcome.evidence] : [];
        revertUnavailableReason = outcome.unavailableReason;
      } catch {
        if (!disposed && revertFetchedKey === key) {
          resolvedRevertEvidence = [];
          revertUnavailableReason = 'Original merge-time acceptance evidence could not be retrieved.';
        }
      }
    })();
  });
  const revertLink = $derived(
    linkRevertedPrEvidence({
      headSha,
      title: pr.title,
      description: pr.description_md,
      commits: commits ?? undefined,
      knownEvidence: resolvedRevertEvidence,
      unavailableReason: revertUnavailableReason,
    }),
  );

  // OT-14.06: Real local vs forge diff comparison when analysis is expanded.
  let localSnapshot = $state.raw<DiffSnapshotInput | null>(null);
  let localDiffLoadedKey = '';
  $effect(() => {
    const rid = repoId;
    const key = showIntel && rid && diff ? `${rid}:${pr.source_branch}->${pr.target_branch}@${loadedDiffHead || headSha}` : '';
    if (!key || localDiffLoadedKey === key) return;
    localDiffLoadedKey = key;
    localSnapshot = null;
    void (async () => {
      try {
        const [status, refs, localDiff] = await Promise.all([
          api.bg.get<RepoStatusResp>(`/repos/${encodeURIComponent(rid!)}/status`).catch(() => null),
          api.bg.get<RefsResp>(`/repos/${encodeURIComponent(rid!)}/refs`).catch(() => null),
          api.bg
            .get<DiffResp>(
              `/repos/${encodeURIComponent(rid!)}/diff?target=${encodeURIComponent(`range:origin/${pr.target_branch}...${pr.source_branch}`)}&summary=true`,
            )
            .catch(() => null),
        ]);
        if (disposed || localDiffLoadedKey !== key) return;
        const localBranch = refs?.local.find((ref) => ref.name === pr.source_branch);
        if (!localDiff || !localBranch) return;
        const uncommitted = status?.branch === pr.source_branch ? status.changes.map((f) => f.path) : [];
        localSnapshot = {
          headSha: localBranch.sha || null,
          comparisonMode: 'three_dot',
          truncated: Boolean(localDiff?.truncated),
          uncommittedPaths: [...new Set(uncommitted)],
          unpushedCommits: localBranch.ahead ?? (status?.branch === pr.source_branch ? status.ahead : 0),
          files: localDiff?.files ?? [],
        };
      } catch {
        if (!disposed && localDiffLoadedKey === key) localSnapshot = null;
      }
    })();
  });

  const localVsProviderReport = $derived(
    localSnapshot && diff
      ? explainLocalVsProviderDiff({
          local: localSnapshot,
          provider: {
            headSha: loadedDiffHead || headSha || null,
            comparisonMode: 'three_dot',
            ignoreWhitespace: diff.whitespace_ignored === true,
            truncated: Boolean(diff.truncated),
            files,
          },
          targetBranch: pr.target_branch,
        })
      : null,
  );

  // OT-14.21: Load comparable pinned full patch data for BOTH the current PR
  // (when the Files tab loaded a summary-only diff without hunks/fingerprints)
  // and recently merged PR candidates so exact & partial duplicates match reliably.
  let mergedCandidates = $state.raw<MergedPatchCandidate[]>([]);
  let comparablePrFiles = $state.raw<readonly Pick<FileDiff, 'path' | 'hunks' | 'fingerprint'>[] | null>(null);
  let comparablePrFilesKey = '';
  let dupLoadedKey = '';
  $effect(() => {
    const rid = repoId;
    const pinHead = loadedDiffHead || headSha;
    const key = showIntel && rid && diff && files.length > 0 ? `${rid}#${pr.number}@${pinHead}` : '';
    if (!key || dupLoadedKey === key) return;
    dupLoadedKey = key;
    comparablePrFiles = null;
    comparablePrFilesKey = '';
    void (async () => {
      try {
        const [prPatchFiles, list] = await Promise.all([
          loadComparablePrPatchFiles({
            repoId: rid!,
            prNumber: pr.number,
            headSha: pinHead,
            summaryFiles: files,
            fetchFullDiff: (url) => api.bg.get<DiffResp>(url).catch(() => null),
          }),
          api.bg.get<PrListResp>(
            `/repos/${encodeURIComponent(rid!)}/prs?state=merged&per_page=5`,
          ),
        ]);
        const items = (list?.items ?? []).filter((p) => p.number !== pr.number).slice(0, 4);
        const fetched = await Promise.all(
          items.map(async (m): Promise<MergedPatchCandidate | null> => {
            const d = await api.bg
              .get<DiffResp>(`/repos/${encodeURIComponent(rid!)}/prs/${m.number}/diff${m.head_sha ? `?rev=${encodeURIComponent(m.head_sha)}` : ''}`)
              .catch(() => null);
            if (!d) return null;
            return {
              id: `pr-${m.number}`,
              label: `PR #${m.number} (“${m.title}”)`,
              prNumber: m.number,
              mergeCommitSha: m.head_sha ?? '',
              mergedAt: m.updated_at,
              url: m.url,
              files: d.files,
            };
          }),
        );
        if (disposed || dupLoadedKey !== key) return;
        comparablePrFiles = prPatchFiles;
        comparablePrFilesKey = key;
        mergedCandidates = fetched.filter((x): x is MergedPatchCandidate => x !== null);
      } catch {
        if (!disposed && dupLoadedKey === key) {
          comparablePrFiles = null;
          comparablePrFilesKey = '';
          mergedCandidates = [];
        }
      }
    })();
  });
  const activeDupFiles = $derived.by(() => {
    const rid = repoId;
    const pinHead = loadedDiffHead || headSha;
    const key = rid ? `${rid}#${pr.number}@${pinHead}` : '';
    return comparablePrFiles && comparablePrFilesKey === key ? comparablePrFiles : files;
  });
  const duplicatePatchReport = $derived(
    diff && files.length > 0 && mergedCandidates.length > 0
      ? detectDuplicateMergedPatch({
          headSha: loadedDiffHead || headSha,
          files: activeDupFiles,
          commits: commits ?? undefined,
          mergedCandidates,
        })
      : null,
  );

  return {
    get inherited() { return inherited; },
    get splitPlan() { return splitPlan; },
    get genReport() { return genReport; },
    get revertLink() { return revertLink; },
    get localVsProviderReport() { return localVsProviderReport; },
    get duplicatePatchReport() { return duplicatePatchReport; },
  };
}
