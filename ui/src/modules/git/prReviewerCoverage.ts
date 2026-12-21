// OT-14.02: Compute reviewer coverage from CODEOWNERS / glob ownership rules
// and actual changed paths. Uses last-matching-rule-wins semantics, excludes
// the PR author, respects already-approved eligible owners, solves the exact
// minimum hitting set (smallest eligible reviewer set) with deterministic
// tie-breaking (coverage then alphabetical), and identifies every remaining
// uncovered file with an explicit reason.
import type { DiffResp } from '../../lib/api/types';
import { plural } from '../../lib/plural.ts';
import {
  canonicalOwnerHandle,
  matchLastRule,
  normalizeOwnerKey,
  normalizeRepoPath,
  parseCodeowners,
  type OwnershipRule,
} from './prCodeowners.ts';

export {
  CODEOWNERS_PATHS,
  canonicalOwnerHandle,
  loadCustomCodeowners,
  loadRepoCodeowners,
  loadRepoCodeownersDetailed,
  matchLastRule,
  matchOwnershipPattern,
  normalizeOwnerKey,
  normalizeRepoPath,
  parseCodeowners,
  resolveCodeownersTargetRevs,
  saveCustomCodeowners,
  type CodeownersBranchHint,
  type CodeownersLoadOutcome,
  type OwnershipRule,
} from './prCodeowners.ts';

export type UncoveredReason =
  | 'no_matching_rule'
  | 'rule_has_no_owners'
  | 'only_author_owned'
  | 'all_owners_ineligible';

export interface UncoveredFile {
  path: string;
  reason: UncoveredReason;
  matchedPattern: string | null;
  originalOwners: string[];
}

export interface FileOwnershipMatch {
  path: string;
  rule: OwnershipRule | null;
  eligibleOwners: string[];
  excludedOwners: string[];
  approvedBy: string[];
  satisfiedByApproval: boolean;
  uncoveredReason: UncoveredReason | null;
}

export interface OwnedAreaSummary {
  /** Rule pattern (e.g. `crates/otto-git/` or `*.sql`). */
  pattern: string;
  line: number;
  paths: string[];
  eligibleOwners: string[];
  approvedBy: string[];
  satisfied: boolean;
}

export interface SuggestedReviewer {
  handle: string;
  /** Changed paths in the PR owned by this reviewer. */
  coveredPaths: string[];
  /** Distinct ownership rule patterns this reviewer covers. */
  coveredAreas: string[];
  /** True when this reviewer is already requested on the PR. */
  alreadyRequested: boolean;
}

export interface ApprovedOwnerCoverage {
  handle: string;
  coveredPaths: string[];
  coveredAreas: string[];
}

export interface ReviewerCoverageInput {
  /** Parsed ownership rules (or pass raw `codeownersText` to parse automatically). */
  rules?: readonly OwnershipRule[];
  codeownersText?: string;
  /** Actual changed file paths in the PR. */
  changedPaths: readonly string[];
  /** PR author handle/name (excluded from eligible reviewers). */
  author?: string | null;
  /** Additional author handles/emails to exclude. */
  authorAliases?: readonly string[];
  /** Eligible reviewer handles who have already approved the PR. */
  approvedReviewers?: readonly string[];
  /** Reviewer handles already requested on the PR (for display hints). */
  requestedReviewers?: readonly string[];
  /** Additional ineligible handles (e.g. bots, archived accounts). */
  ineligibleOwners?: readonly string[];
  /** Optional map of `@org/team` -> member handles so individual approvals/author exclusions resolve cleanly. */
  teamMembers?: Readonly<Record<string, readonly string[]>>;
  /** True when the diff file list was truncated so some changed paths could not be evaluated. */
  truncated?: boolean;
  /** Provider-reported total changed files when larger than `changedPaths.length`. */
  reportedTotalFiles?: number | null;
  /** Additional known omitted file paths (e.g. from `diff.omitted_paths`) to include in evaluation. */
  omittedPaths?: readonly string[];
}

export interface ReviewerCoverageResult {
  totalChangedFiles: number;
  /** True when the diff was truncated and additional changed files were not assessed. */
  partial: boolean;
  /** Total files changed in the PR (at least `totalChangedFiles`). */
  reportedTotalFiles: number;
  /** Count of changed files omitted from evaluation (null when truncated with unknown count). */
  unassessedCount: number | null;
  /** Human-readable partial-coverage warning when `partial === true`; otherwise null. */
  completenessNotice: string | null;
  /** Changed files that have at least one eligible owner. */
  coveredFiles: string[];
  /** Changed files already satisfied by an eligible owner's approval. */
  approvedFiles: string[];
  /** Changed files with eligible owners that still need approval. */
  pendingOwnedFiles: string[];
  /** Remaining uncovered changed files (no rule, empty owners, or only author/ineligible owners). */
  uncoveredFiles: UncoveredFile[];
  /** Smallest eligible reviewer set covering all remaining unapproved owned files. */
  minimalReviewerSet: SuggestedReviewer[];
  /** Smallest eligible reviewer set covering ALL owned files (ignoring existing approvals). */
  overallMinimalSet: SuggestedReviewer[];
  /** Eligible owners who have already approved and what they cover. */
  alreadyApprovedOwners: ApprovedOwnerCoverage[];
  /** Grouped view of owned areas touched by this PR. */
  areas: OwnedAreaSummary[];
  /** Per-file detailed resolution. */
  files: FileOwnershipMatch[];
  /** True when the solver hit exact optimality (false only if huge fallback was needed). */
  exactSolution: boolean;
}

interface HittingSetProblem {
  /** Unique candidate owner keys. */
  owners: string[];
  /** Number of changed files each owner covers (used for deterministic tie-breaking). */
  fileCoverage: Map<string, number>;
  /** Each requirement is the list of eligible owner keys that can satisfy it. */
  requirements: string[][];
}

interface HittingSetSolution {
  picked: string[];
  exact: boolean;
}

function compareSolutions(
  a: readonly string[],
  b: readonly string[],
  fileCoverage: ReadonlyMap<string, number>,
): number {
  if (a.length !== b.length) return a.length - b.length;
  const covA = a.reduce((sum, k) => sum + (fileCoverage.get(k) ?? 0), 0);
  const covB = b.reduce((sum, k) => sum + (fileCoverage.get(k) ?? 0), 0);
  if (covA !== covB) return covB - covA; // prefer higher total file coverage
  const sa = [...a].sort();
  const sb = [...b].sort();
  for (let i = 0; i < sa.length; i++) {
    if (sa[i] !== sb[i]) return sa[i] < sb[i] ? -1 : 1;
  }
  return 0;
}

/** Greedy hitting set for upper-bound initialization and pathological large-instance fallback. */
function greedyHittingSet(problem: HittingSetProblem): string[] {
  const remaining = problem.requirements.map((r) => new Set(r));
  const picked: string[] = [];
  const chosen = new Set<string>();

  while (remaining.length > 0) {
    let bestOwner: string | null = null;
    let bestHitCount = -1;
    let bestFileCov = -1;

    for (const owner of problem.owners) {
      if (chosen.has(owner)) continue;
      let hits = 0;
      for (const req of remaining) if (req.has(owner)) hits++;
      if (hits === 0) continue;
      const fcov = problem.fileCoverage.get(owner) ?? 0;
      if (
        hits > bestHitCount ||
        (hits === bestHitCount && fcov > bestFileCov) ||
        (hits === bestHitCount && fcov === bestFileCov && bestOwner !== null && owner < bestOwner)
      ) {
        bestOwner = owner;
        bestHitCount = hits;
        bestFileCov = fcov;
      }
    }

    if (!bestOwner) break;
    picked.push(bestOwner);
    chosen.add(bestOwner);
    for (let i = remaining.length - 1; i >= 0; i--) {
      if (remaining[i].has(bestOwner)) remaining.splice(i, 1);
    }
  }
  return picked;
}

/**
 * Exact Minimum Hitting Set solver using:
 * 1. Deduplication + subsumption pruning (if R1 ⊆ R2, R2 is redundant),
 * 2. Unit propagation (size-1 requirements force their sole owner),
 * 3. Branch-and-bound seeded with the greedy upper bound and lower bound
 *    `ceil(remainingReqs / maxOwnerDegree)`, breaking equal-size ties by
 *    total file coverage (descending) then alphabetical handle (ascending).
 */
export function solveMinimumHittingSet(problem: HittingSetProblem): HittingSetSolution {
  if (problem.requirements.length === 0) return { picked: [], exact: true };

  // Deduplicate requirements
  const uniqMap = new Map<string, string[]>();
  for (const req of problem.requirements) {
    const sorted = [...new Set(req)].sort();
    if (sorted.length === 0) continue;
    uniqMap.set(sorted.join('\u0000'), sorted);
  }
  let reqs = [...uniqMap.values()];

  // Forced unit-propagation picks
  const forced: string[] = [];
  const forcedSet = new Set<string>();
  let progress = true;
  while (progress) {
    progress = false;
    // Remove supersets: if A ⊆ B, B is automatically hit whenever A is hit.
    reqs.sort((a, b) => a.length - b.length);
    const minimal: string[][] = [];
    for (const r of reqs) {
      const rSet = new Set(r);
      const subsumed = minimal.some((m) => m.every((x) => rSet.has(x)));
      if (!subsumed) minimal.push(r);
    }
    reqs = minimal;

    for (const r of reqs) {
      if (r.length === 1) {
        const sole = r[0];
        if (!forcedSet.has(sole)) {
          forced.push(sole);
          forcedSet.add(sole);
        }
        reqs = reqs.filter((q) => !q.includes(sole));
        progress = true;
        break;
      }
    }
  }

  if (reqs.length === 0) {
    return { picked: forced.sort(), exact: true };
  }

  const subOwners = [...new Set(reqs.flat())].sort((a, b) => {
    const ca = problem.fileCoverage.get(a) ?? 0;
    const cb = problem.fileCoverage.get(b) ?? 0;
    if (ca !== cb) return cb - ca;
    return a < b ? -1 : a > b ? 1 : 0;
  });

  const subProblem: HittingSetProblem = {
    owners: subOwners,
    fileCoverage: problem.fileCoverage,
    requirements: reqs,
  };

  let best = greedyHittingSet(subProblem);
  const NODE_BUDGET = 40_000;
  let nodesVisited = 0;
  let budgetExceeded = false;

  // Bitmask representation when <= 30 requirements for blazing-fast branch-and-bound.
  const nReqs = reqs.length;
  const ownerMask = new Map<string, number>();
  const ownerReqIndices = new Map<string, number[]>();
  for (const o of subOwners) {
    const idxs: number[] = [];
    let mask = 0;
    for (let i = 0; i < nReqs; i++) {
      if (reqs[i].includes(o)) {
        idxs.push(i);
        if (nReqs <= 30) mask |= 1 << i;
      }
    }
    ownerMask.set(o, mask);
    ownerReqIndices.set(o, idxs);
  }

  function search(uncovered: readonly number[], current: string[]): void {
    if (budgetExceeded) return;
    if (++nodesVisited > NODE_BUDGET) {
      budgetExceeded = true;
      return;
    }

    if (uncovered.length === 0) {
      if (compareSolutions(current, best, problem.fileCoverage) < 0) {
        best = [...current];
      }
      return;
    }

    // Cannot improve on cardinality if already at best.length
    if (current.length >= best.length) return;

    // Lower bound: max number of uncovered requirements any single owner can hit
    const uncoveredSet = new Set(uncovered);
    let maxDeg = 0;
    for (const o of subOwners) {
      let deg = 0;
      for (const idx of ownerReqIndices.get(o) ?? []) {
        if (uncoveredSet.has(idx)) deg++;
      }
      if (deg > maxDeg) maxDeg = deg;
    }
    if (maxDeg === 0) return;
    const minNeeded = Math.ceil(uncovered.length / maxDeg);
    if (current.length + minNeeded > best.length) return;

    // Branch on the uncovered requirement with the FEWEST candidate owners (MRV heuristic)
    let pivotIdx = uncovered[0];
    let pivotLen = reqs[pivotIdx].length;
    for (let i = 1; i < uncovered.length; i++) {
      const idx = uncovered[i];
      if (reqs[idx].length < pivotLen) {
        pivotIdx = idx;
        pivotLen = reqs[idx].length;
      }
    }

    // Order candidates for pivot by uncovered hits desc, file coverage desc, handle asc
    const cands = [...reqs[pivotIdx]].sort((a, b) => {
      let ha = 0;
      let hb = 0;
      for (const idx of ownerReqIndices.get(a) ?? []) if (uncoveredSet.has(idx)) ha++;
      for (const idx of ownerReqIndices.get(b) ?? []) if (uncoveredSet.has(idx)) hb++;
      if (ha !== hb) return hb - ha;
      const fa = problem.fileCoverage.get(a) ?? 0;
      const fb = problem.fileCoverage.get(b) ?? 0;
      if (fa !== fb) return fb - fa;
      return a < b ? -1 : a > b ? 1 : 0;
    });

    for (const cand of cands) {
      const hitSet = new Set(ownerReqIndices.get(cand) ?? []);
      const nextUncovered = uncovered.filter((idx) => !hitSet.has(idx));
      current.push(cand);
      search(nextUncovered, current);
      current.pop();
      if (budgetExceeded) return;
    }
  }

  const initialUncovered = Array.from({ length: nReqs }, (_, i) => i);
  search(initialUncovered, []);

  return {
    picked: [...forced, ...best].sort((a, b) => {
      const fa = problem.fileCoverage.get(a) ?? 0;
      const fb = problem.fileCoverage.get(b) ?? 0;
      if (fa !== fb) return fb - fa;
      return a < b ? -1 : a > b ? 1 : 0;
    }),
    exact: !budgetExceeded,
  };
}

/**
 * Compute reviewer coverage from CODEOWNERS rules and actual changed PR paths.
 * Returns the smallest eligible reviewer set, already-satisfied approvals,
 * grouped owned areas, and every remaining uncovered file.
 */
export function computeReviewerCoverage(input: ReviewerCoverageInput): ReviewerCoverageResult {
  const rules = input.rules ?? (input.codeownersText ? parseCodeowners(input.codeownersText) : []);
  const changedPaths = [
    ...new Set([...input.changedPaths, ...(input.omittedPaths ?? [])].map(normalizeRepoPath).filter(Boolean)),
  ];
  const reportedRaw =
    typeof input.reportedTotalFiles === 'number' && Number.isInteger(input.reportedTotalFiles) && input.reportedTotalFiles > changedPaths.length
      ? input.reportedTotalFiles
      : null;
  const reportedTotalFiles = reportedRaw ?? changedPaths.length;
  const partial = Boolean(input.truncated) || reportedRaw !== null;
  const unassessedCount = reportedRaw !== null ? reportedRaw - changedPaths.length : null;
  const completenessNotice = partial
    ? unassessedCount !== null
      ? `Partial coverage: ${plural(unassessedCount, 'omitted file')} not assessed (${changedPaths.length} of ${reportedTotalFiles} files evaluated).`
      : `Partial coverage: diff is truncated — additional changed files were not assessed (${changedPaths.length} listed).`
    : null;

  const authorKeys = new Set<string>();
  if (input.author) {
    const k = normalizeOwnerKey(input.author);
    if (k) authorKeys.add(k);
  }
  for (const alias of input.authorAliases ?? []) {
    const k = normalizeOwnerKey(alias);
    if (k) authorKeys.add(k);
  }

  const ineligibleKeys = new Set<string>();
  for (const h of input.ineligibleOwners ?? []) {
    const k = normalizeOwnerKey(h);
    if (k) ineligibleKeys.add(k);
  }

  const approvedKeys = new Set<string>();
  const approvedDisplay = new Map<string, string>();
  for (const h of input.approvedReviewers ?? []) {
    const k = normalizeOwnerKey(h);
    if (!k || authorKeys.has(k) || ineligibleKeys.has(k)) continue;
    approvedKeys.add(k);
    approvedDisplay.set(k, canonicalOwnerHandle(h));
  }

  const requestedKeys = new Set<string>();
  for (const h of input.requestedReviewers ?? []) {
    const k = normalizeOwnerKey(h);
    if (k) requestedKeys.add(k);
  }

  const teamMembersNorm = new Map<string, string[]>();
  for (const [team, members] of Object.entries(input.teamMembers ?? {})) {
    const tk = normalizeOwnerKey(team);
    if (!tk) continue;
    teamMembersNorm.set(
      tk,
      members.map(normalizeOwnerKey).filter(Boolean),
    );
  }

  const displayByKey = new Map<string, string>();
  const files: FileOwnershipMatch[] = [];
  const uncoveredFiles: UncoveredFile[] = [];
  const coveredFiles: string[] = [];
  const approvedFiles: string[] = [];
  const pendingOwnedFiles: string[] = [];

  const areaMap = new Map<
    string,
    { pattern: string; line: number; paths: string[]; eligible: Set<string>; approvedBy: Set<string> }
  >();
  const ownerPathsAll = new Map<string, Set<string>>();
  const ownerAreasAll = new Map<string, Set<string>>();
  const ownerPathsPending = new Map<string, Set<string>>();
  const ownerAreasPending = new Map<string, Set<string>>();
  const approvedOwnerPaths = new Map<string, Set<string>>();
  const approvedOwnerAreas = new Map<string, Set<string>>();

  const allReqs: string[][] = [];
  const pendingReqs: string[][] = [];

  for (const path of changedPaths) {
    const rule = matchLastRule(rules, path);
    if (!rule) {
      const reason: UncoveredReason = 'no_matching_rule';
      files.push({
        path,
        rule: null,
        eligibleOwners: [],
        excludedOwners: [],
        approvedBy: [],
        satisfiedByApproval: false,
        uncoveredReason: reason,
      });
      uncoveredFiles.push({ path, reason, matchedPattern: null, originalOwners: [] });
      continue;
    }

    if (rule.owners.length === 0) {
      const reason: UncoveredReason = 'rule_has_no_owners';
      files.push({
        path,
        rule,
        eligibleOwners: [],
        excludedOwners: [],
        approvedBy: [],
        satisfiedByApproval: false,
        uncoveredReason: reason,
      });
      uncoveredFiles.push({ path, reason, matchedPattern: rule.pattern, originalOwners: [] });
      continue;
    }

    const eligibleKeys: string[] = [];
    const excludedOwners: string[] = [];
    const fileApprovedBy: string[] = [];
    let excludedByAuthorOnly = true;

    for (const rawOwner of rule.owners) {
      const key = normalizeOwnerKey(rawOwner);
      if (!key) continue;
      if (!displayByKey.has(key)) displayByKey.set(key, rawOwner);

      // Check team membership expansion if configured
      const members = teamMembersNorm.get(key);
      if (members && members.length > 0) {
        const eligibleMembers = members.filter((m) => !authorKeys.has(m) && !ineligibleKeys.has(m));
        if (eligibleMembers.length === 0) {
          excludedOwners.push(rawOwner);
          if (members.some((m) => ineligibleKeys.has(m) && !authorKeys.has(m))) {
            excludedByAuthorOnly = false;
          }
          continue;
        }
        eligibleKeys.push(key);
        for (const m of eligibleMembers) {
          if (approvedKeys.has(m)) {
            const disp = approvedDisplay.get(m) ?? canonicalOwnerHandle(m);
            if (!fileApprovedBy.includes(disp)) fileApprovedBy.push(disp);
            (approvedOwnerPaths.get(m) ?? approvedOwnerPaths.set(m, new Set()).get(m)!).add(path);
            (approvedOwnerAreas.get(m) ?? approvedOwnerAreas.set(m, new Set()).get(m)!).add(rule.pattern);
          }
        }
        continue;
      }

      if (authorKeys.has(key)) {
        excludedOwners.push(rawOwner);
        continue;
      }
      if (ineligibleKeys.has(key)) {
        excludedOwners.push(rawOwner);
        excludedByAuthorOnly = false;
        continue;
      }

      eligibleKeys.push(key);
      if (approvedKeys.has(key)) {
        const disp = approvedDisplay.get(key) ?? rawOwner;
        if (!fileApprovedBy.includes(disp)) fileApprovedBy.push(disp);
        (approvedOwnerPaths.get(key) ?? approvedOwnerPaths.set(key, new Set()).get(key)!).add(path);
        (approvedOwnerAreas.get(key) ?? approvedOwnerAreas.set(key, new Set()).get(key)!).add(rule.pattern);
      }
    }

    if (eligibleKeys.length === 0) {
      const reason: UncoveredReason = excludedByAuthorOnly ? 'only_author_owned' : 'all_owners_ineligible';
      files.push({
        path,
        rule,
        eligibleOwners: [],
        excludedOwners,
        approvedBy: [],
        satisfiedByApproval: false,
        uncoveredReason: reason,
      });
      uncoveredFiles.push({
        path,
        reason,
        matchedPattern: rule.pattern,
        originalOwners: [...rule.owners],
      });
      continue;
    }

    coveredFiles.push(path);
    const satisfied = fileApprovedBy.length > 0;
    if (satisfied) approvedFiles.push(path);
    else pendingOwnedFiles.push(path);

    const areaKey = `${rule.line}:${rule.pattern}`;
    let area = areaMap.get(areaKey);
    if (!area) {
      area = { pattern: rule.pattern, line: rule.line, paths: [], eligible: new Set(), approvedBy: new Set() };
      areaMap.set(areaKey, area);
    }
    area.paths.push(path);
    for (const ek of eligibleKeys) {
      area.eligible.add(ek);
      (ownerPathsAll.get(ek) ?? ownerPathsAll.set(ek, new Set()).get(ek)!).add(path);
      (ownerAreasAll.get(ek) ?? ownerAreasAll.set(ek, new Set()).get(ek)!).add(rule.pattern);
      if (!satisfied) {
        (ownerPathsPending.get(ek) ?? ownerPathsPending.set(ek, new Set()).get(ek)!).add(path);
        (ownerAreasPending.get(ek) ?? ownerAreasPending.set(ek, new Set()).get(ek)!).add(rule.pattern);
      }
    }
    for (const ap of fileApprovedBy) area.approvedBy.add(ap);

    allReqs.push(eligibleKeys);
    if (!satisfied) pendingReqs.push(eligibleKeys);

    files.push({
      path,
      rule,
      eligibleOwners: eligibleKeys.map((k) => displayByKey.get(k) ?? canonicalOwnerHandle(k)),
      excludedOwners,
      approvedBy: fileApprovedBy,
      satisfiedByApproval: satisfied,
      uncoveredReason: null,
    });
  }

  const allCov = new Map<string, number>();
  for (const [k, s] of ownerPathsAll) allCov.set(k, s.size);
  const pendingCov = new Map<string, number>();
  for (const [k, s] of ownerPathsPending) pendingCov.set(k, s.size);

  const pendingSol = solveMinimumHittingSet({
    owners: [...ownerPathsPending.keys()],
    fileCoverage: pendingCov,
    requirements: pendingReqs,
  });

  const overallSol = solveMinimumHittingSet({
    owners: [...ownerPathsAll.keys()],
    fileCoverage: allCov,
    requirements: allReqs,
  });

  const toSuggested = (
    keys: readonly string[],
    pathsMap: ReadonlyMap<string, Set<string>>,
    areasMap: ReadonlyMap<string, Set<string>>,
  ): SuggestedReviewer[] =>
    keys.map((k) => ({
      handle: displayByKey.get(k) ?? canonicalOwnerHandle(k),
      coveredPaths: [...(pathsMap.get(k) ?? [])].sort(),
      coveredAreas: [...(areasMap.get(k) ?? [])].sort(),
      alreadyRequested: requestedKeys.has(k),
    }));

  const alreadyApprovedOwners: ApprovedOwnerCoverage[] = [...approvedOwnerPaths.keys()]
    .sort()
    .map((k) => ({
      handle: approvedDisplay.get(k) ?? displayByKey.get(k) ?? canonicalOwnerHandle(k),
      coveredPaths: [...(approvedOwnerPaths.get(k) ?? [])].sort(),
      coveredAreas: [...(approvedOwnerAreas.get(k) ?? [])].sort(),
    }));

  const areas: OwnedAreaSummary[] = [...areaMap.values()]
    .sort((a, b) => a.line - b.line)
    .map((a) => ({
      pattern: a.pattern,
      line: a.line,
      paths: [...a.paths].sort(),
      eligibleOwners: [...a.eligible].map((k) => displayByKey.get(k) ?? canonicalOwnerHandle(k)),
      approvedBy: [...a.approvedBy].sort(),
      satisfied: a.approvedBy.size > 0,
    }));

  return {
    totalChangedFiles: changedPaths.length,
    partial,
    reportedTotalFiles,
    unassessedCount,
    completenessNotice,
    coveredFiles,
    approvedFiles,
    pendingOwnedFiles,
    uncoveredFiles,
    minimalReviewerSet: toSuggested(pendingSol.picked, ownerPathsPending, ownerAreasPending),
    overallMinimalSet: toSuggested(overallSol.picked, ownerPathsAll, ownerAreasAll),
    alreadyApprovedOwners,
    areas,
    files,
    exactSolution: pendingSol.exact && overallSol.exact,
  };
}

export interface ExtractedCoverageManifest {
  changedPaths: string[];
  truncated: boolean;
  reportedTotalFiles: number | null;
}

/** Extract the fullest available changed-path manifest + truncation completeness from `diff` and `pr` (OT-14.02). */
export function extractCoverageManifest(
  diff: DiffResp | null | undefined,
  pr?: Record<string, unknown> | null,
  fallbackPaths: readonly string[] = [],
): ExtractedCoverageManifest {
  const ext = (diff ?? {}) as DiffResp & {
    total_files?: number | null;
    omitted_paths?: readonly { path?: string }[] | null;
  };
  const paths: string[] = [];
  for (const p of fallbackPaths) if (p) paths.push(p);
  for (const f of diff?.files ?? []) if (f.path) paths.push(f.path);
  if (Array.isArray(ext.omitted_paths)) {
    for (const o of ext.omitted_paths) if (typeof o?.path === 'string' && o.path) paths.push(o.path);
  }
  const changedPaths = [...new Set(paths.map(normalizeRepoPath).filter(Boolean))];

  const candidates = [ext.total_files, pr?.changed_files, pr?.file_count].filter(
    (n): n is number => typeof n === 'number' && Number.isInteger(n) && n >= changedPaths.length,
  );
  const reportedTotalFiles = candidates.length > 0 ? Math.max(...candidates) : null;
  const truncated =
    Boolean(diff?.truncated) ||
    (reportedTotalFiles !== null && reportedTotalFiles > changedPaths.length);

  return { changedPaths, truncated, reportedTotalFiles };
}

/** Human-readable reason for an uncovered file. */
export function uncoveredReasonLabel(reason: UncoveredReason): string {
  if (reason === 'only_author_owned') return 'Only PR author owns this path';
  if (reason === 'rule_has_no_owners') return 'Rule clears ownership';
  if (reason === 'all_owners_ineligible') return 'No eligible owners';
  return 'No matching CODEOWNERS rule';
}
