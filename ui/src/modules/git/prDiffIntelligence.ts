// Pass 5 PR Diff Intelligence (pure TypeScript — unit-tested directly).
// Covers:
//   - OT-14.04: Suggest splitting a PR along independent change groups
//   - OT-14.05: Warn about commits accidentally inherited from another feature branch
//   - OT-14.06: Explain differences between the local diff and provider diff
// Also re-exports subsystem grouping & generated-file pairing from prFileGrouping.ts.
import type { FileDiff, PrCommit } from '../../lib/api/types';
import { plural } from '../../lib/plural.ts';
import { sameHead } from './pr-merge-gate.ts';
import {
  groupFilesBySubsystem,
  slugSubsystemId,
  type SubsystemRule,
} from './prFileGrouping.ts';
import {
  createRevisionPin,
  evaluateRevisionPin,
  shortRevision,
  type RevisionGuardVerdict,
  type RevisionPin,
} from './prRevisionGuard.ts';

export {
  groupFilesBySubsystem,
  identifyGeneratedAndSourcePairs,
  loadFileGroupMode,
  PR_FILES_GROUP_MODE_KEY,
  saveFileGroupMode,
  verifySubsystemActionRevision,
  type FileGroupMode,
  type GeneratedFilesReport,
  type GeneratedSourcePair,
  type StaleGeneratedWarning,
  type SubsystemGroup,
  type SubsystemGroupingResult,
  type SubsystemRule,
} from './prFileGrouping.ts';

// ── OT-14.04: Suggest splitting a PR along independent change groups ────────

export interface CommitFileTouch {
  sha: string;
  subject: string;
  files: readonly string[];
}

export interface SplitSuggestionGroup {
  id: string;
  label: string;
  suggestedBranch: string;
  suggestedTitle: string;
  subsystems: string[];
  files: string[];
  commitShas: string[];
  linesChanged: number;
  rationale: string;
}

export interface PrSplitRecommendation {
  revisionPin: RevisionPin;
  shouldSplit: boolean;
  reason: string;
  groups: SplitSuggestionGroup[];
  sharedCouplingNotes: string[];
}

function baseBranchSlug(sourceBranch: string): string {
  return sourceBranch.replace(/[^a-zA-Z0-9/_-]+/g, '-').replace(/\/+$/, '') || 'split';
}

/**
 * Partition PR changes into independent change groups using Union-Find over:
 *   1. Files sharing the same logical subsystem,
 *   2. Files touched by the same commit,
 *   3. Explicit import / dependency edges when provided.
 */
/**
 * Infer concrete file-dependency coupling edges from diff paths and hunks
 * (e.g. a Rust crate/API contract updated alongside its UI module consumer, or
 * direct relative/crate import references in added/changed lines) so coupled
 * changes are never mistakenly called independently landable (OT-14.04).
 */
export function inferFileDependenciesFromDiff(
  files: readonly Pick<FileDiff, 'path' | 'hunks'>[],
): { from: string; to: string }[] {
  const edges: { from: string; to: string }[] = [];
  const seen = new Set<string>();
  const paths = files.map((f) => f.path);
  const pathSet = new Set(paths);
  const addEdge = (from: string, to: string) => {
    if (from === to) return;
    const k = from < to ? `${from}\0${to}` : `${to}\0${from}`;
    if (!seen.has(k)) {
      seen.add(k);
      edges.push({ from, to });
    }
  };

  for (const f of files) {
    // Direct relative / module import references inside changed hunks.
    const dir = f.path.includes('/') ? f.path.slice(0, f.path.lastIndexOf('/')) : '';
    for (const h of f.hunks ?? []) {
      for (const l of h.lines ?? []) {
        const importMatch = /(?:from|import)\s+['"]([^'"]+)['"]/.exec(l.content);
        if (importMatch) {
          const spec = importMatch[1];
          const base = spec.split('/').pop()?.replace(/\.(?:ts|js|svelte|rs)$/, '') ?? '';
          if (base.length >= 3) {
            for (const cand of paths) {
              if (cand === f.path) continue;
              const candBase = cand.split('/').pop()?.replace(/\.(?:ts|js|svelte|rs)$/, '') ?? '';
              if (candBase === base && (spec.startsWith('.') ? cand.startsWith(dir.split('/')[0] ?? '') : true)) {
                addEdge(f.path, cand);
              }
            }
          }
        }
        // Rust `use otto_<crate>::` coupling to another changed crate.
        const rustUse = /\buse\s+(otto_[a-z0-9_]+)::/i.exec(l.content);
        if (rustUse) {
          const crateDir = `crates/${rustUse[1].replace(/_/g, '-')}/`;
          for (const cand of paths) {
            if (cand !== f.path && cand.startsWith(crateDir)) addEdge(f.path, cand);
          }
        }
      }
    }
    // Shared contract / API type file touched alongside UI or server consumers.
    if (
      f.path.includes('crates/otto-core/src/api/') ||
      f.path.includes('ui/src/lib/api/types') ||
      f.path.endsWith('Cargo.toml') ||
      f.path.endsWith('package.json')
    ) {
      for (const cand of paths) {
        if (cand !== f.path) addEdge(f.path, cand);
      }
    }
    // Backend crate module + matching UI module in the same domain (e.g. otto-git <-> ui/src/modules/git).
    const crateDomain = /^crates\/otto-([a-z0-9-]+)\//.exec(f.path)?.[1];
    if (crateDomain) {
      const uiPrefix = `ui/src/modules/${crateDomain}/`;
      for (const cand of pathSet) {
        if (cand.startsWith(uiPrefix)) addEdge(f.path, cand);
      }
    }
  }

  return edges;
}

/**
 * Derive conservative commit-file touches when per-commit diffs aren't fetched
 * individually: a single-commit PR couples all its changed files in that commit.
 */
export function buildFallbackCommitTouches(
  commits: readonly PrCommit[] | null | undefined,
  files: readonly Pick<FileDiff, 'path'>[],
): CommitFileTouch[] {
  if (!commits || commits.length !== 1 || files.length < 2) return [];
  return [
    {
      sha: commits[0].sha,
      subject: commits[0].subject,
      files: files.map((f) => f.path),
    },
  ];
}

export function suggestPrSplits(input: {
  headSha: string;
  sourceBranch: string;
  prTitle: string;
  files: readonly FileDiff[];
  commitTouches?: readonly CommitFileTouch[];
  fileDependencies?: readonly { from: string; to: string }[];
  codeownersText?: string | null;
  customSubsystems?: readonly SubsystemRule[];
}): PrSplitRecommendation {
  const pin = createRevisionPin(input.headSha);
  if (input.files.length < 2) {
    return {
      revisionPin: pin,
      shouldSplit: false,
      reason: 'Single-file pull request does not benefit from splitting.',
      groups: [],
      sharedCouplingNotes: [],
    };
  }

  const grouping = groupFilesBySubsystem(input.files, {
    headSha: input.headSha,
    codeownersText: input.codeownersText,
    customRules: input.customSubsystems,
  });

  const fileSubsystem = new Map<string, string>();
  const fileLines = new Map<string, number>();
  for (const g of grouping.groups) {
    for (const f of g.files) {
      fileSubsystem.set(f.path, g.name);
      fileLines.set(f.path, (f.added ?? 0) + (f.deleted ?? 0));
    }
  }

  const allPaths = input.files.map((f) => f.path);
  const pathIndex = new Map<string, number>(allPaths.map((p, i) => [p, i]));
  const parent = allPaths.map((_, i) => i);
  const find = (x: number): number => {
    let r = x;
    while (parent[r] !== r) r = parent[r];
    let c = x;
    while (parent[c] !== r) {
      const next = parent[c];
      parent[c] = r;
      c = next;
    }
    return r;
  };
  const unite = (a: number, b: number): void => {
    const ra = find(a);
    const rb = find(b);
    if (ra !== rb) parent[rb] = ra;
  };

  const firstBySubsystem = new Map<string, number>();
  for (let i = 0; i < allPaths.length; i++) {
    const sub = fileSubsystem.get(allPaths[i]) ?? 'other';
    const prev = firstBySubsystem.get(sub);
    if (prev !== undefined) unite(prev, i);
    else firstBySubsystem.set(sub, i);
  }

  const sharedCouplingNotes: string[] = [];
  const commitsByFile = new Map<string, string[]>();
  for (const touch of input.commitTouches ?? []) {
    const idxs: number[] = [];
    const touchedSubs = new Set<string>();
    for (const p of touch.files) {
      const idx = pathIndex.get(p);
      if (idx !== undefined) {
        idxs.push(idx);
        const sub = fileSubsystem.get(p);
        if (sub) touchedSubs.add(sub);
        const list = commitsByFile.get(p) ?? [];
        list.push(touch.sha);
        commitsByFile.set(p, list);
      }
    }
    for (let k = 1; k < idxs.length; k++) unite(idxs[0], idxs[k]);
    if (touchedSubs.size > 1) {
      sharedCouplingNotes.push(
        `Commit ${shortRevision(touch.sha)} (“${touch.subject}”) couples ${[...touchedSubs].join(' + ')}.`,
      );
    }
  }

  for (const edge of input.fileDependencies ?? []) {
    const a = pathIndex.get(edge.from);
    const b = pathIndex.get(edge.to);
    if (a !== undefined && b !== undefined) unite(a, b);
  }

  const comps = new Map<number, string[]>();
  for (let i = 0; i < allPaths.length; i++) {
    const r = find(i);
    const list = comps.get(r) ?? [];
    list.push(allPaths[i]);
    comps.set(r, list);
  }

  const branchBase = baseBranchSlug(input.sourceBranch);
  const groups: SplitSuggestionGroup[] = [];
  let idx = 1;
  for (const paths of comps.values()) {
    const subs = [...new Set(paths.map((p) => fileSubsystem.get(p) ?? 'Other'))].sort();
    const shas = [...new Set(paths.flatMap((p) => commitsByFile.get(p) ?? []))];
    const lines = paths.reduce((sum, p) => sum + (fileLines.get(p) ?? 0), 0);
    const label = subs.length === 1 ? subs[0] : `${subs[0]} + ${plural(subs.length - 1, 'area')}`;
    const slug = slugSubsystemId(subs[0]);
    groups.push({
      id: `split-${idx}-${slug}`,
      label,
      suggestedBranch: `${branchBase}-${slug}`,
      suggestedTitle: `${input.prTitle} (${label})`,
      subsystems: subs,
      files: paths.slice().sort(),
      commitShas: shas,
      linesChanged: lines,
      rationale:
        shas.length > 0
          ? `${plural(paths.length, 'file')} across ${plural(shas.length, 'isolated commit')} with no shared commits or dependency edges to other groups.`
          : `${plural(paths.length, 'file')} isolated in ${subs.join(', ')} with no cross-group coupling.`,
    });
    idx += 1;
  }

  groups.sort((a, b) => b.linesChanged - a.linesChanged || a.label.localeCompare(b.label));
  const shouldSplit = groups.length >= 2;
  const reason = shouldSplit
    ? `Detected ${plural(groups.length, 'independent change group')} that can be reviewed and landed separately.`
    : 'All changed files are coupled through shared commits, dependencies, or the same subsystem.';

  return {
    revisionPin: pin,
    shouldSplit,
    reason,
    groups,
    sharedCouplingNotes,
  };
}

export function verifySplitPlanRevision(
  plan: PrSplitRecommendation,
  liveHeadSha: string | null | undefined,
): RevisionGuardVerdict {
  return evaluateRevisionPin(plan.revisionPin, liveHeadSha, undefined, 'PR split plan');
}

// ── OT-14.05: Warn about commits accidentally inherited from another branch ─

export interface InheritedCommitFinding {
  sha: string;
  shortSha: string;
  subject: string;
  author: string;
  reason: 'sibling_branch_ancestry' | 'feature_merge_commit' | 'foreign_ticket_prefix';
  suspectedBranch: string | null;
  detail: string;
}

export interface InheritedCommitsAssessment {
  revisionPin: RevisionPin;
  hasInheritedCommits: boolean;
  findings: InheritedCommitFinding[];
  remediationCommand: string | null;
  summary: string;
}

const MERGE_FEATURE_RE = /^Merge (?:remote-tracking )?branch ['"‘]([^'"’]+)['"’]/i;
const TICKET_KEY_RE = /\b([A-Z][A-Z0-9]{1,9}-\d+)\b/g;

function extractTicketKeys(text: string): string[] {
  const out = new Set<string>();
  for (const m of text.matchAll(TICKET_KEY_RE)) out.add(m[1].toUpperCase());
  return [...out];
}

function isBaseBranchName(name: string, targetBranch: string): boolean {
  const clean = name.replace(/^origin\//, '').trim().toLowerCase();
  const target = targetBranch.replace(/^origin\//, '').trim().toLowerCase();
  return clean === target || clean === 'main' || clean === 'master' || clean === 'develop';
}

/**
 * Map a `/repos/{id}/refs` (`RefsResp`) payload into branch tips carrying each
 * branch's real commit SHA (`sha` → `commit_sha`). The `/branches` endpoint
 * only returns `{ name, is_current, upstream }` without a commit SHA, so
 * sibling reachability must use `/refs` (OT-14.05).
 */
export function mapRefsToBranchTips(
  refs: {
    local?: readonly { name: string; sha?: string | null }[];
    remote?: readonly { name: string; sha?: string | null }[];
  } | null | undefined,
): { name: string; commit_sha: string; is_remote: boolean }[] {
  if (!refs) return [];
  const tips: { name: string; commit_sha: string; is_remote: boolean }[] = [];
  const seenLocal = new Set<string>();
  for (const b of refs.local ?? []) {
    const sha = (b.sha ?? '').trim();
    if (!b.name || !sha) continue;
    seenLocal.add(b.name.trim().toLowerCase());
    tips.push({ name: b.name, commit_sha: sha, is_remote: false });
  }
  for (const b of refs.remote ?? []) {
    const sha = (b.sha ?? '').trim();
    if (!b.name || !sha) continue;
    const short = b.name.replace(/^origin\//, '').trim().toLowerCase();
    if (seenLocal.has(short)) continue;
    tips.push({ name: b.name, commit_sha: sha, is_remote: true });
  }
  return tips;
}

/**
 * Build `siblingBranchCommits` reachability map from local `/log?all=true` +
 * `/refs` branch tips so unlabelled inherited commits from sibling feature
 * branches (e.g. `feat/b` branched from `feat/a`) are detected even without
 * merge subjects or foreign ticket keys (OT-14.05).
 */
export function buildSiblingBranchCommitsFromLog(input: {
  sourceBranch: string;
  targetBranch: string;
  branches: readonly { name: string; commit_sha?: string | null; sha?: string | null; is_remote?: boolean }[];
  logCommits?: readonly { sha: string; parents?: readonly string[] }[];
}): Record<string, string[]> {
  const out: Record<string, string[]> = {};
  const bySha = new Map<string, readonly string[]>();
  for (const c of input.logCommits ?? []) {
    const k = c.sha.trim().toLowerCase();
    if (k && Array.isArray(c.parents)) bySha.set(k, c.parents.map((p) => p.trim().toLowerCase()));
  }

  // Collect ancestors of target branch so we never report shared base commits as sibling commits.
  const baseAncestors = new Set<string>();
  const targetClean = input.targetBranch.replace(/^origin\//, '').trim().toLowerCase();
  const walkFrom = (startSha: string, limit: number, stopSet?: ReadonlySet<string>): string[] => {
    const visited: string[] = [];
    const seen = new Set<string>();
    const q: string[] = [startSha.trim().toLowerCase()];
    while (q.length > 0 && visited.length < limit) {
      const cur = q.shift()!;
      if (!cur || seen.has(cur) || stopSet?.has(cur)) continue;
      seen.add(cur);
      visited.push(cur);
      const ps = bySha.get(cur);
      if (ps) for (const p of ps) if (!seen.has(p)) q.push(p);
    }
    return visited;
  };

  for (const b of input.branches) {
    const tipSha = (b.commit_sha ?? b.sha ?? '').trim();
    const clean = b.name.replace(/^origin\//, '').trim().toLowerCase();
    if (clean === targetClean && tipSha) {
      for (const s of walkFrom(tipSha, 400)) baseAncestors.add(s);
    }
  }

  const srcClean = input.sourceBranch.replace(/^origin\//, '').trim().toLowerCase();
  for (const b of input.branches) {
    const tipSha = (b.commit_sha ?? b.sha ?? '').trim();
    const clean = b.name.replace(/^origin\//, '').trim().toLowerCase();
    if (!tipSha || clean === srcClean || isBaseBranchName(b.name, input.targetBranch)) continue;
    const reachable = walkFrom(tipSha, 80, baseAncestors);
    if (reachable.length > 0) {
      out[b.name] = reachable;
    }
  }
  return out;
}

export function detectInheritedFeatureCommits(input: {
  headSha: string;
  sourceBranch: string;
  targetBranch: string;
  prTitle?: string;
  commits: readonly (PrCommit & { parents?: readonly string[] })[];
  siblingBranchCommits?: Readonly<Record<string, readonly string[]>>;
}): InheritedCommitsAssessment {
  const pin = createRevisionPin(input.headSha);
  const findings: InheritedCommitFinding[] = [];
  const seen = new Set<string>();

  const shaToSibling = new Map<string, string>();
  for (const [branch, shas] of Object.entries(input.siblingBranchCommits ?? {})) {
    if (branch === input.sourceBranch || isBaseBranchName(branch, input.targetBranch)) continue;
    for (const s of shas) {
      const k = s.trim().toLowerCase();
      if (k && !shaToSibling.has(k)) shaToSibling.set(k, branch);
    }
  }

  const prTickets = new Set([
    ...extractTicketKeys(input.sourceBranch),
    ...extractTicketKeys(input.prTitle ?? ''),
  ]);

  // Track whether every commit from the start of the PR range up through the
  // last inherited commit is strictly a proven sibling-ancestry prefix (OT-14.05).
  // If an own commit precedes a merged feature branch (`main -> own A -> merge M
  // of feat/other -> own B`), `git rebase --onto target M source` would DROP
  // `own A`! In that mixed-merge case we MUST NOT suggest a rebase boundary;
  // offer explicit review guidance instead.
  let prefixIntact = true;
  let purePrefixBoundarySha: string | null = null;
  let hasMixedMergeOrInterleavedOwnCommit = false;

  for (const commit of input.commits) {
    const norm = commit.sha.trim().toLowerCase();
    const sibling =
      shaToSibling.get(norm) ??
      [...shaToSibling.entries()].find(([k]) => sameHead(k, norm))?.[1] ??
      null;

    if (sibling) {
      seen.add(norm);
      if (prefixIntact) {
        purePrefixBoundarySha = commit.sha;
      } else {
        hasMixedMergeOrInterleavedOwnCommit = true;
      }
      findings.push({
        sha: commit.sha,
        shortSha: commit.short_sha || shortRevision(commit.sha),
        subject: commit.subject,
        author: commit.author,
        reason: 'sibling_branch_ancestry',
        suspectedBranch: sibling,
        detail: `Commit ${commit.short_sha || shortRevision(commit.sha)} belongs to sibling branch ${sibling} and is not on ${input.targetBranch}.`,
      });
      continue;
    }

    const mergeMatch = MERGE_FEATURE_RE.exec(commit.subject);
    if (
      mergeMatch &&
      !isBaseBranchName(mergeMatch[1], input.targetBranch) &&
      mergeMatch[1] !== input.sourceBranch
    ) {
      seen.add(norm);
      // A merge of another feature branch is never a safe `--onto` drop boundary
      // because earlier own commits may sit on the first-parent chain before it.
      prefixIntact = false;
      hasMixedMergeOrInterleavedOwnCommit = true;
      findings.push({
        sha: commit.sha,
        shortSha: commit.short_sha || shortRevision(commit.sha),
        subject: commit.subject,
        author: commit.author,
        reason: 'feature_merge_commit',
        suspectedBranch: mergeMatch[1],
        detail: `Merge commit pulled feature branch “${mergeMatch[1]}” into ${input.sourceBranch}.`,
      });
      continue;
    }

    if (prTickets.size > 0 && !seen.has(norm)) {
      const commitTickets = extractTicketKeys(commit.subject);
      const foreign = commitTickets.filter((k) => !prTickets.has(k));
      if (foreign.length > 0 && commitTickets.every((k) => !prTickets.has(k))) {
        seen.add(norm);
        prefixIntact = false;
        findings.push({
          sha: commit.sha,
          shortSha: commit.short_sha || shortRevision(commit.sha),
          subject: commit.subject,
          author: commit.author,
          reason: 'foreign_ticket_prefix',
          suspectedBranch: null,
          detail: `Commit references ${foreign.join(', ')}, which differs from this PR’s ticket (${[...prTickets].join(', ')}).`,
        });
        continue;
      }
    }

    // Own commit belonging to this PR — any inherited/merge commit appearing
    // after this point is interleaved and cannot be safely dropped with `--onto`.
    prefixIntact = false;
  }

  const canSuggestConcreteRebase =
    findings.length > 0 &&
    purePrefixBoundarySha !== null &&
    !hasMixedMergeOrInterleavedOwnCommit &&
    findings.every((f) => f.reason === 'sibling_branch_ancestry');

  const remediationCommand = canSuggestConcreteRebase
    ? `git rebase --onto origin/${input.targetBranch} ${shortRevision(purePrefixBoundarySha)} ${input.sourceBranch}`
    : null;

  const summary =
    findings.length === 0
      ? `All ${plural(input.commits.length, 'commit')} appear specific to ${input.sourceBranch}.`
      : hasMixedMergeOrInterleavedOwnCommit
        ? `${plural(findings.length, 'commit')} appear inherited or merged alongside your own commits — inspect and cherry-pick your own commits onto origin/${input.targetBranch} instead of dropping a range with --onto.`
        : `${plural(findings.length, 'commit')} may have been accidentally inherited from another feature branch.`;

  return {
    revisionPin: pin,
    hasInheritedCommits: findings.length > 0,
    findings,
    remediationCommand,
    summary,
  };
}

export function verifyInheritedCommitActionRevision(
  assessment: InheritedCommitsAssessment,
  liveHeadSha: string | null | undefined,
): RevisionGuardVerdict {
  return evaluateRevisionPin(assessment.revisionPin, liveHeadSha, undefined, 'inherited-commit remediation');
}

// ── OT-14.06: Explain differences between the local diff and provider diff ──

export type DiffDiscrepancyKind =
  | 'remote_ahead_of_local'
  | 'unpushed_local_commits'
  | 'uncommitted_local_changes'
  | 'two_dot_vs_three_dot_base_drift'
  | 'synthetic_merge_commit_base'
  | 'whitespace_mode_mismatch'
  | 'provider_truncation';

export interface DiffDiscrepancyItem {
  kind: DiffDiscrepancyKind;
  severity: 'warning' | 'info';
  title: string;
  explanation: string;
  affectedPaths: string[];
}

export interface LocalVsProviderDiffReport {
  revisionPin: RevisionPin;
  hasDifferences: boolean;
  localOnlyPaths: string[];
  providerOnlyPaths: string[];
  lineCountMismatches: {
    path: string;
    localAdded: number;
    localDeleted: number;
    providerAdded: number;
    providerDeleted: number;
    localDelta: number;
    providerDelta: number;
  }[];
  discrepancies: DiffDiscrepancyItem[];
  summary: string;
}

export interface DiffSnapshotInput {
  headSha: string | null;
  baseSha?: string | null;
  comparisonMode?: 'two_dot' | 'three_dot' | 'synthetic_merge';
  ignoreWhitespace?: boolean;
  truncated?: boolean;
  uncommittedPaths?: readonly string[];
  unpushedCommits?: number;
  files: readonly Pick<FileDiff, 'path' | 'added' | 'deleted'>[];
}

export function explainLocalVsProviderDiff(input: {
  local: DiffSnapshotInput;
  provider: DiffSnapshotInput;
  targetBranch?: string;
}): LocalVsProviderDiffReport {
  const pin = createRevisionPin(input.provider.headSha, input.provider.baseSha);
  const target = input.targetBranch?.trim() || 'target branch';

  const localMap = new Map(
    input.local.files.map((f) => [f.path, { added: f.added ?? 0, deleted: f.deleted ?? 0 }]),
  );
  const providerMap = new Map(
    input.provider.files.map((f) => [f.path, { added: f.added ?? 0, deleted: f.deleted ?? 0 }]),
  );

  const localOnlyPaths = [...localMap.keys()].filter((p) => !providerMap.has(p)).sort();
  const providerOnlyPaths = [...providerMap.keys()].filter((p) => !localMap.has(p)).sort();
  const lineCountMismatches: LocalVsProviderDiffReport['lineCountMismatches'] = [];

  for (const [path, lStats] of localMap) {
    const pStats = providerMap.get(path);
    // Compare additions and deletions separately so +2/-0 and +0/-2 are NEVER treated as equal (OT-14.06).
    if (pStats !== undefined && (pStats.added !== lStats.added || pStats.deleted !== lStats.deleted)) {
      lineCountMismatches.push({
        path,
        localAdded: lStats.added,
        localDeleted: lStats.deleted,
        providerAdded: pStats.added,
        providerDeleted: pStats.deleted,
        localDelta: lStats.added + lStats.deleted,
        providerDelta: pStats.added + pStats.deleted,
      });
    }
  }
  lineCountMismatches.sort((a, b) => a.path.localeCompare(b.path));

  const discrepancies: DiffDiscrepancyItem[] = [];

  if (
    input.local.headSha &&
    input.provider.headSha &&
    !sameHead(input.local.headSha, input.provider.headSha)
  ) {
    if ((input.local.unpushedCommits ?? 0) > 0) {
      discrepancies.push({
        kind: 'unpushed_local_commits',
        severity: 'warning',
        title: `${plural(input.local.unpushedCommits ?? 0, 'unpushed local commit')} not on provider`,
        explanation: `Local HEAD is ${shortRevision(input.local.headSha)}, while the provider PR head is ${shortRevision(input.provider.headSha)}. Push your branch or compare against the provider head.`,
        affectedPaths: localOnlyPaths,
      });
    } else {
      discrepancies.push({
        kind: 'remote_ahead_of_local',
        severity: 'warning',
        title: `Provider head (${shortRevision(input.provider.headSha)}) differs from local (${shortRevision(input.local.headSha)})`,
        explanation: 'Another push arrived on the remote PR after your local branch snapshot. Fetch and reload before acting on the diff.',
        affectedPaths: providerOnlyPaths,
      });
    }
  }

  const uncommitted = input.local.uncommittedPaths ?? [];
  if (uncommitted.length > 0) {
    discrepancies.push({
      kind: 'uncommitted_local_changes',
      severity: 'info',
      title: `${plural(uncommitted.length, 'uncommitted local file')}`,
      explanation: 'Local diff includes working-tree or staged edits that have not been committed or pushed to the PR.',
      affectedPaths: [...uncommitted],
    });
  }

  if (input.local.comparisonMode === 'two_dot' && input.provider.comparisonMode === 'three_dot') {
    discrepancies.push({
      kind: 'two_dot_vs_three_dot_base_drift',
      severity: 'info',
      title: 'Two-dot local diff vs three-dot provider diff',
      explanation: `Local diff compares directly against the tip of ${target} (two-dot), so unrelated commits merged into ${target} appear inverted. The provider compares from merge-base (three-dot).`,
      affectedPaths: localOnlyPaths,
    });
  }

  if (input.provider.comparisonMode === 'synthetic_merge') {
    discrepancies.push({
      kind: 'synthetic_merge_commit_base',
      severity: 'info',
      title: 'Provider diff uses a synthetic merge preview',
      explanation: `The provider computed the diff against a preview merge with the latest ${target}, whereas your local diff uses the branch’s local base.`,
      affectedPaths: [...providerOnlyPaths, ...lineCountMismatches.map((m) => m.path)],
    });
  }

  if (
    input.local.ignoreWhitespace !== undefined &&
    input.provider.ignoreWhitespace !== undefined &&
    input.local.ignoreWhitespace !== input.provider.ignoreWhitespace
  ) {
    discrepancies.push({
      kind: 'whitespace_mode_mismatch',
      severity: 'info',
      title: 'Whitespace filtering differs between local and provider',
      explanation: input.local.ignoreWhitespace
        ? 'Local diff hides whitespace-only changes, while the provider diff includes them.'
        : 'Provider diff hides whitespace-only changes, while the local diff includes them.',
      affectedPaths: lineCountMismatches.map((m) => m.path),
    });
  }

  if (input.provider.truncated && !input.local.truncated) {
    discrepancies.push({
      kind: 'provider_truncation',
      severity: 'warning',
      title: 'Provider diff is truncated',
      explanation: 'The forge omitted files or hunks due to its payload cap, while your local git clone computed the full diff.',
      affectedPaths: localOnlyPaths,
    });
  }

  const hasDifferences =
    localOnlyPaths.length > 0 ||
    providerOnlyPaths.length > 0 ||
    lineCountMismatches.length > 0 ||
    discrepancies.length > 0;

  const summary = !hasDifferences
    ? 'Local diff matches the provider diff.'
    : discrepancies.length > 0
      ? discrepancies.map((d) => d.title).join(' · ')
      : `${plural(localOnlyPaths.length + providerOnlyPaths.length + lineCountMismatches.length, 'file difference')} between local and provider diffs.`;

  return {
    revisionPin: pin,
    hasDifferences,
    localOnlyPaths,
    providerOnlyPaths,
    lineCountMismatches,
    discrepancies,
    summary,
  };
}
