// Pure Conflict, Stash, Bisect & Read-Only Reflog recovery helpers
// (OT-13.17 .. OT-13.23, OT-13.25). Zero Svelte, zero DOM, zero raw JSON.parse —
// unit-tested in ui/unit/p5GitWorktrees.test.ts and wired into ConflictHunk,
// ConflictResolverView, StashBrowser, and RecoveryTools.

import type { GitRecoveryEntry, StashFile, StashInfo } from '../../lib/api/types';
import { plural } from '../../lib/plural.ts';
import { safeJsonParseObject } from '../../lib/safeJson.ts';
import { lsGet, lsRemove, lsSet } from '../../lib/storage.ts';

// ── OT-13.17: Mark whitespace-only conflict regions during resolution ───────

export type WhitespaceDiffKind =
  | 'indentation'
  | 'internal_spacing'
  | 'trailing_spaces'
  | 'line_endings'
  | 'blank_lines';

export interface WhitespaceConflictAnalysis {
  whitespaceOnly: boolean;
  kinds: WhitespaceDiffKind[];
  badgeLabel: string;
  summary: string;
}

function stripCr(line: string): string {
  return line.endsWith('\r') ? line.slice(0, -1) : line;
}

function normalizeForWhitespaceCheck(lines: readonly string[]): string[] {
  return lines
    .map((l) => stripCr(l).replace(/\s+/g, ''))
    .filter((l) => l.length > 0);
}

/** Detect whether a conflict hunk differs ONLY in whitespace (indentation,
 *  internal spacing, trailing spaces, CRLF/LF line endings, or blank lines). */
export function analyzeConflictWhitespace(
  ours: readonly string[],
  theirs: readonly string[],
): WhitespaceConflictAnalysis {
  const exactSame =
    ours.length === theirs.length && ours.every((line, idx) => line === theirs[idx]);
  if (exactSame) {
    return {
      whitespaceOnly: true,
      kinds: [],
      badgeLabel: 'Identical',
      summary: 'Both sides contain identical lines.',
    };
  }

  const normOurs = normalizeForWhitespaceCheck(ours);
  const normTheirs = normalizeForWhitespaceCheck(theirs);
  const sameTokens =
    normOurs.length === normTheirs.length &&
    normOurs.every((line, idx) => line === normTheirs[idx]);

  if (!sameTokens) {
    return {
      whitespaceOnly: false,
      kinds: [],
      badgeLabel: '',
      summary: 'Contains substantive content differences.',
    };
  }

  const kinds: WhitespaceDiffKind[] = [];
  const oursCr = ours.some((l) => l.endsWith('\r'));
  const theirsCr = theirs.some((l) => l.endsWith('\r'));
  if (oursCr !== theirsCr) kinds.push('line_endings');

  const oursNonBlank = ours.map(stripCr).filter((l) => l.trim().length > 0);
  const theirsNonBlank = theirs.map(stripCr).filter((l) => l.trim().length > 0);
  if (
    ours.length !== theirs.length ||
    ours.length - oursNonBlank.length !== theirs.length - theirsNonBlank.length
  ) {
    kinds.push('blank_lines');
  }

  if (oursNonBlank.length === theirsNonBlank.length) {
    let indentDiff = false;
    let internalDiff = false;
    let trailingDiff = false;
    for (let i = 0; i < oursNonBlank.length; i++) {
      const a = oursNonBlank[i];
      const b = theirsNonBlank[i];
      const aLead = /^[\t ]*/.exec(a)?.[0] ?? '';
      const bLead = /^[\t ]*/.exec(b)?.[0] ?? '';
      if (aLead !== bLead) indentDiff = true;
      if (a.trim() !== b.trim()) internalDiff = true;
      const aTrail = /[\t ]*$/.exec(a)?.[0] ?? '';
      const bTrail = /[\t ]*$/.exec(b)?.[0] ?? '';
      if (aTrail !== bTrail) trailingDiff = true;
    }
    if (indentDiff) kinds.push('indentation');
    if (internalDiff) kinds.push('internal_spacing');
    if (trailingDiff) kinds.push('trailing_spaces');
  }

  if (kinds.length === 0) kinds.push('internal_spacing');

  const kindWords: Record<WhitespaceDiffKind, string> = {
    indentation: 'indentation',
    internal_spacing: 'internal spacing',
    trailing_spaces: 'trailing spaces',
    line_endings: 'CRLF/LF endings',
    blank_lines: 'blank lines',
  };
  const detail = kinds.map((k) => kindWords[k]).join(', ');

  return {
    whitespaceOnly: true,
    kinds,
    badgeLabel: 'Whitespace only',
    summary: `Whitespace-only conflict (${detail}). Both sides have identical non-whitespace characters.`,
  };
}

// ── OT-13.18: Explain the common ancestor used for each conflict ────────────

export interface ConflictAncestorInput {
  operation: string | null;
  oursLabel: string;
  theirsLabel: string;
  baseLines: readonly string[];
  hasBaseStage?: boolean;
  ancestorSha?: string | null;
  ancestorSubject?: string | null;
  isCrissCross?: boolean;
}

export interface ConflictAncestorNote {
  hasCommonAncestor: boolean;
  baseTextOmitted?: boolean;
  title: string;
  explanation: string;
}

/** Explain what common ancestor (merge-base / stage 1) Git used for a conflict
 *  hunk so the user understands why both sides diverged. Distinguishes 2-way
 *  markers omitting diff3 text from a genuinely absent base (add/add). */
export function explainConflictAncestor(input: ConflictAncestorInput): ConflictAncestorNote {
  const hasBase = input.hasBaseStage ?? input.baseLines.length > 0;
  const op = input.operation ?? 'merge';
  const opWord =
    op === 'cherry_pick' ? 'cherry-pick' : op === 'working_conflict' ? 'conflict' : op;
  const baseTextOmitted = hasBase && input.baseLines.length === 0;

  // OT-13.18: Absent stage 1 (e.g. add/add conflict) takes precedence over a
  // branch-level merge-base SHA — both sides added the file independently, so
  // no shared file ancestor exists.
  if (input.hasBaseStage === false) {
    return {
      hasCommonAncestor: false,
      baseTextOmitted: false,
      title: 'No common ancestor',
      explanation: input.ancestorSha
        ? `No stage-1 file ancestor exists for this ${opWord} (add/add conflict: both ${input.oursLabel} and ${input.theirsLabel} added this path independently after branch merge-base ${input.ancestorSha.slice(0, 7)}).`
        : `No stage-1 common ancestor exists for this ${opWord} (add/add conflict or newly inserted block on both ${input.oursLabel} and ${input.theirsLabel}).`,
    };
  }

  if (input.isCrissCross) {
    const shortSha = input.ancestorSha ? input.ancestorSha.slice(0, 7) : 'virtual base';
    return {
      hasCommonAncestor: true,
      baseTextOmitted,
      title: `Recursive base (${shortSha})`,
      explanation: `Criss-cross ${opWord}: multiple merge bases existed between ${input.oursLabel} and ${input.theirsLabel}, so Git synthesized a virtual common ancestor (${shortSha}).`,
    };
  }

  if (input.ancestorSha) {
    const shortSha = input.ancestorSha.slice(0, 7);
    const subj = input.ancestorSubject ? ` “${input.ancestorSubject}”` : '';
    const markerNote = baseTextOmitted
      ? ' (2-way markers omitted inline diff3 BASE lines; index stage 1 holds the ancestor)'
      : '';
    return {
      hasCommonAncestor: true,
      baseTextOmitted,
      title: `Base ${shortSha}`,
      explanation: `Common ancestor for this ${opWord} is ${shortSha}${subj} — the last shared revision before ${input.oursLabel} and ${input.theirsLabel} diverged${markerNote}.`,
    };
  }

  if (hasBase) {
    const opExplain =
      op === 'rebase'
        ? `the parent commit of ${input.theirsLabel} before replay`
        : op === 'cherry_pick'
          ? `the parent commit of the cherry-picked commit (${input.theirsLabel})`
          : op === 'revert'
            ? `the commit being reverted`
            : `the last shared merge-base between ${input.oursLabel} and ${input.theirsLabel}`;
    if (baseTextOmitted) {
      return {
        hasCommonAncestor: true,
        baseTextOmitted: true,
        title: 'Common ancestor (stage 1)',
        explanation: `A stage-1 common ancestor exists for this ${opWord} (${opExplain}), but 2-way conflict markers omit the inline BASE block.`,
      };
    }
    return {
      hasCommonAncestor: true,
      baseTextOmitted: false,
      title: 'Common ancestor (stage 1)',
      explanation: `BASE shows ${opExplain} (${plural(input.baseLines.length, 'line')}). Compare A and B against BASE to see what each side changed.`,
    };
  }

  return {
    hasCommonAncestor: false,
    baseTextOmitted: false,
    title: 'No common ancestor',
    explanation: `No stage-1 common ancestor exists for this ${opWord} (add/add conflict or newly inserted block on both ${input.oursLabel} and ${input.theirsLabel}).`,
  };
}

// ── OT-13.19: Reopen the last unresolved file after restarting Otto ─────────

export interface LastUnresolvedRecord {
  repoId: string;
  opKey: string;
  path: string;
  savedAt: number;
}

const LAST_UNRESOLVED_PREFIX = 'otto.git.lastUnresolvedConflict:';

export function saveLastUnresolvedConflict(
  repoId: string,
  opKey: string,
  path: string,
  now = Date.now(),
): LastUnresolvedRecord {
  const rec: LastUnresolvedRecord = { repoId, opKey, path, savedAt: now };
  lsSet(`${LAST_UNRESOLVED_PREFIX}${repoId}`, JSON.stringify(rec));
  return rec;
}

export function loadLastUnresolvedConflict(repoId: string): LastUnresolvedRecord | null {
  if (!repoId) return null;
  const parsed = safeJsonParseObject<Partial<LastUnresolvedRecord> | null>(
    lsGet(`${LAST_UNRESOLVED_PREFIX}${repoId}`),
    null,
  );
  if (
    !parsed ||
    typeof parsed.path !== 'string' ||
    !parsed.path ||
    typeof parsed.opKey !== 'string'
  ) {
    return null;
  }
  return {
    repoId,
    opKey: parsed.opKey,
    path: parsed.path,
    savedAt: typeof parsed.savedAt === 'number' ? parsed.savedAt : 0,
  };
}

export function clearLastUnresolvedConflict(repoId: string): void {
  if (!repoId) return;
  lsRemove(`${LAST_UNRESOLVED_PREFIX}${repoId}`);
}

/** Pick which unresolved file ConflictResolverView should reopen on mount/restart:
 *  prefers the persisted last unresolved path when still unresolved for the same op. */
export function pickReopenUnresolvedFile(
  repoId: string,
  opKey: string,
  conflictedFiles: readonly string[],
): { path: string | null; restoredFromRestart: boolean } {
  if (conflictedFiles.length === 0) return { path: null, restoredFromRestart: false };
  const saved = loadLastUnresolvedConflict(repoId);
  if (saved && saved.opKey === opKey && conflictedFiles.includes(saved.path)) {
    return { path: saved.path, restoredFromRestart: true };
  }
  return { path: conflictedFiles[0], restoredFromRestart: false };
}

// ── OT-13.20: Show which stash entries refer to removed paths ───────────────

export interface StashRemovedPathsAnalysis {
  stashSha: string;
  removedPaths: string[];
  survivingPaths: string[];
  hasRemovedPaths: boolean;
  summary: string;
}

/** Check which files in a stash no longer exist in the current tree (`existingPaths`). */
export function detectStashRemovedPaths(
  stashSha: string,
  stashFiles: readonly Pick<StashFile, 'path' | 'status'>[],
  existingPaths: ReadonlySet<string>,
): StashRemovedPathsAnalysis {
  const removedPaths: string[] = [];
  const survivingPaths: string[] = [];

  for (const f of stashFiles) {
    const isNewFile = f.status === 'added' || f.status === 'untracked';
    if (!isNewFile && !existingPaths.has(f.path)) {
      removedPaths.push(f.path);
    } else {
      survivingPaths.push(f.path);
    }
  }

  return {
    stashSha,
    removedPaths,
    survivingPaths,
    hasRemovedPaths: removedPaths.length > 0,
    summary:
      removedPaths.length > 0
        ? `${plural(removedPaths.length, 'stashed path')} removed since stash was created (${removedPaths.slice(0, 3).join(', ')})`
        : 'All stashed paths still exist on the current branch.',
  };
}

// ── OT-13.21: Compare a stash against its original base and current branch ──

export interface StashDualComparisonView {
  stashSha: string;
  originalBaseSha: string | null;
  currentHeadSha: string | null;
  currentBranch: string | null;
  sameBase: boolean;
  driftingPaths: string[];
  cleanApplyLikely: boolean;
  summary: string;
}

export function buildStashDualComparison(input: {
  stash: Pick<StashInfo, 'sha' | 'parents' | 'branch'>;
  stashFiles: readonly Pick<StashFile, 'path'>[];
  currentHeadSha: string | null;
  currentBranch: string | null;
  changedSinceBasePaths?: readonly string[];
}): StashDualComparisonView {
  const originalBaseSha = input.stash.parents[0] ?? null;
  const sameBase = Boolean(
    originalBaseSha && input.currentHeadSha && originalBaseSha === input.currentHeadSha,
  );
  const changedSet = new Set(input.changedSinceBasePaths ?? []);
  const driftingPaths = sameBase
    ? []
    : input.stashFiles.map((f) => f.path).filter((p) => changedSet.has(p));

  const cleanApplyLikely = driftingPaths.length === 0;
  const baseShort = originalBaseSha ? originalBaseSha.slice(0, 7) : 'unknown base';
  const branchLabel = input.currentBranch || 'HEAD';

  let summary: string;
  if (sameBase) {
    summary = `Original base (${baseShort}) matches current ${branchLabel} — stash applies against the exact same base.`;
  } else if (driftingPaths.length > 0) {
    summary = `${plural(driftingPaths.length, 'stashed path')} also changed between original base ${baseShort} and ${branchLabel}: ${driftingPaths.slice(0, 3).join(', ')}.`;
  } else {
    summary = `Branch ${branchLabel} moved past original base ${baseShort}, with no overlapping edits to this stash’s files.`;
  }

  return {
    stashSha: input.stash.sha,
    originalBaseSha,
    currentHeadSha: input.currentHeadSha,
    currentBranch: input.currentBranch,
    sameBase,
    driftingPaths,
    cleanApplyLikely,
    summary,
  };
}

// ── OT-13.22: Estimate remaining bisect rounds after skipped commits ────────

export interface BisectSkipEstimate {
  totalCandidates: number;
  skippedCommits: number;
  testableCandidates: number;
  minRounds: number;
  worstCaseRounds: number;
  ambiguousCulpritRange: boolean;
  label: string;
  summary: string;
}

export function extractSkippedShasFromBisectLog(log: string | null | undefined): string[] {
  if (!log) return [];
  const seen = new Set<string>();
  for (const line of log.split('\n')) {
    const m = /^git bisect skip\s+([0-9a-f]{7,40})\b/i.exec(line.trim());
    if (m) seen.add(m[1]);
  }
  return [...seen];
}

/** Intersect unique skipped SHAs with the live candidate SHA set so historical
 *  skips that left the search range after a newer good/bad mark do not skew the estimate. */
export function countActiveSkippedInCandidateRange(
  skippedShas: readonly string[],
  liveCandidateShas: readonly string[],
): number {
  if (skippedShas.length === 0 || liveCandidateShas.length === 0) return 0;
  const liveSet = new Set(liveCandidateShas);
  const active = new Set<string>();
  for (const sha of skippedShas) {
    if (liveSet.has(sha)) {
      active.add(sha);
      continue;
    }
    const prefixMatch = liveCandidateShas.find((c) => c.startsWith(sha) || sha.startsWith(c));
    if (prefixMatch) active.add(prefixMatch);
  }
  return active.size;
}

export function countSkippedInBisectLog(
  log: string | null | undefined,
  liveCandidateShas?: readonly string[],
): number {
  if (!log) return 0;
  const shas = extractSkippedShasFromBisectLog(log);
  if (liveCandidateShas) {
    return countActiveSkippedInCandidateRange(shas, liveCandidateShas);
  }
  if (shas.length > 0) return shas.length;
  let skips = 0;
  for (const line of log.split('\n')) {
    if (/^git bisect skip\b/i.test(line.trim())) skips++;
  }
  return skips;
}

function ceilLog2(n: number): number {
  if (n <= 1) return 0;
  let rounds = 0;
  let span = n - 1;
  while (span > 0) {
    rounds++;
    span >>= 1;
  }
  return rounds;
}

export function estimateBisectRoundsAfterSkips(
  totalCandidates: number,
  skippedCommits: number,
): BisectSkipEstimate {
  const safeTotal = Math.max(0, Math.floor(totalCandidates));
  const clampedSkips = Math.min(safeTotal, Math.max(0, Math.floor(skippedCommits)));
  const testableCandidates = Math.max(0, safeTotal - clampedSkips);
  const minRounds = ceilLog2(testableCandidates);
  const skewPenalty =
    testableCandidates > 1 && clampedSkips * 5 >= safeTotal ? 1 : 0;
  const worstCaseRounds = minRounds + skewPenalty;
  const ambiguousCulpritRange = clampedSkips > 0 && testableCandidates <= 1;

  if (safeTotal === 0) {
    return {
      totalCandidates: 0,
      skippedCommits: 0,
      testableCandidates: 0,
      minRounds: 0,
      worstCaseRounds: 0,
      ambiguousCulpritRange: false,
      label: '0 rounds left',
      summary: 'No remaining bisect candidates.',
    };
  }

  if (ambiguousCulpritRange) {
    return {
      totalCandidates: safeTotal,
      skippedCommits: clampedSkips,
      testableCandidates,
      minRounds,
      worstCaseRounds,
      ambiguousCulpritRange: true,
      label: `Ambiguous (${clampedSkips} skipped)`,
      summary: `Only skipped commits remain (${clampedSkips} skipped of ${safeTotal}): culprit is ambiguous inside the skipped range.`,
    };
  }

  const roundText =
    minRounds === worstCaseRounds ? `~${minRounds}` : `${minRounds}–${worstCaseRounds}`;
  const roundNoun = worstCaseRounds === 1 ? 'round' : 'rounds';
  const label = `${roundText} ${roundNoun} left`;
  const summary =
    clampedSkips > 0
      ? `${label} across ${plural(testableCandidates, 'testable candidate')} (${clampedSkips} skipped).`
      : `${label} across ${plural(testableCandidates, 'candidate')}.`;

  return {
    totalCandidates: safeTotal,
    skippedCommits: clampedSkips,
    testableCandidates,
    minRounds,
    worstCaseRounds,
    ambiguousCulpritRange: false,
    label,
    summary,
  };
}

// ── OT-13.23: Track test environment changes between bisect candidates ──────

export type BisectEnvCategory = 'dependencies' | 'toolchain' | 'test_config' | 'schema';

export interface BisectEnvChange {
  path: string;
  category: BisectEnvCategory;
}

export interface BisectEnvironmentAlert {
  fromSha: string;
  toSha: string;
  status: 'changed' | 'unchanged' | 'unknown';
  changes: BisectEnvChange[];
  requiresAttention: boolean;
  categories: BisectEnvCategory[];
  summary: string;
}

export type BisectChangedPathInput =
  | string
  | { path: string; old_path?: string | null };

const ENV_FILE_MAP: Readonly<Record<string, BisectEnvCategory>> = {
  'Cargo.lock': 'dependencies',
  'Cargo.toml': 'dependencies',
  'package-lock.json': 'dependencies',
  'pnpm-lock.yaml': 'dependencies',
  'yarn.lock': 'dependencies',
  'package.json': 'dependencies',
  'go.mod': 'dependencies',
  'go.sum': 'dependencies',
  'poetry.lock': 'dependencies',
  'uv.lock': 'dependencies',
  'requirements.txt': 'dependencies',
  'rust-toolchain.toml': 'toolchain',
  'rust-toolchain': 'toolchain',
  '.nvmrc': 'toolchain',
  '.node-version': 'toolchain',
  '.python-version': 'toolchain',
  '.tool-versions': 'toolchain',
  Dockerfile: 'toolchain',
  'docker-compose.yml': 'toolchain',
  '.env.example': 'test_config',
  Makefile: 'test_config',
  justfile: 'test_config',
  'vitest.config.ts': 'test_config',
  'playwright.config.ts': 'test_config',
};

export function classifyBisectEnvironmentChanges(
  fromSha: string,
  toSha: string,
  changedPaths: readonly BisectChangedPathInput[] | null,
): BisectEnvironmentAlert {
  if (changedPaths === null) {
    return {
      fromSha,
      toSha,
      status: 'unknown',
      changes: [],
      requiresAttention: true,
      categories: [],
      summary: `Couldn’t verify test-environment changes between ${fromSha.slice(0, 7)} and ${toSha.slice(0, 7)} (comparison unavailable).`,
    };
  }

  const changes: BisectEnvChange[] = [];
  const catSet = new Set<BisectEnvCategory>();
  const seenPaths = new Set<string>();

  const inspectPath = (path: string | null | undefined): void => {
    if (!path || seenPaths.has(path)) return;
    const file = path.slice(path.lastIndexOf('/') + 1);
    let cat: BisectEnvCategory | undefined = ENV_FILE_MAP[file];
    if (!cat && (path.includes('migrations/') || path.endsWith('.sql'))) {
      cat = 'schema';
    }
    if (cat) {
      seenPaths.add(path);
      catSet.add(cat);
      changes.push({ path, category: cat });
    }
  };

  for (const item of changedPaths) {
    if (typeof item === 'string') {
      inspectPath(item);
    } else {
      inspectPath(item.old_path);
      inspectPath(item.path);
    }
  }

  const categories = [...catSet];
  const requiresAttention = changes.length > 0;
  const summary = requiresAttention
    ? `Environment changed between ${fromSha.slice(0, 7)} and ${toSha.slice(0, 7)} (${categories.join(', ')}: ${changes.map((c) => c.path).slice(0, 3).join(', ')}). Reinstall/rebuild before testing.`
    : `Test environment unchanged between ${fromSha.slice(0, 7)} and ${toSha.slice(0, 7)}.`;

  return {
    fromSha,
    toSha,
    status: requiresAttention ? 'changed' : 'unchanged',
    changes,
    requiresAttention,
    categories,
    summary,
  };
}

// ── OT-13.25: Find unreachable local work through a read-only reflog view ───

export type ReflogReachabilityState = 'reachable' | 'unreachable' | 'unknown';

export interface ReflogReachabilityEntry extends GitRecoveryEntry {
  reachable: boolean;
  reachabilityState: ReflogReachabilityState;
  recoveryCommand: string;
}

/** Partition read-only reflog entries by reachability against the verified
 *  reachable commit set (`reachable_shas`) plus any unverified `unknownShas`
 *  or incomplete walk signal (OT-13.25). Entries with unknown reachability are
 *  never falsely labeled unreachable. */
export function annotateReflogReachability(
  entries: readonly GitRecoveryEntry[],
  reachableShas: ReadonlySet<string>,
  opts?: { unknownShas?: ReadonlySet<string>; complete?: boolean },
): { items: ReflogReachabilityEntry[]; unreachableCount: number; unknownCount: number } {
  const complete = opts?.complete ?? true;
  const unknownShas = opts?.unknownShas;
  let unreachableCount = 0;
  let unknownCount = 0;
  const items = entries.map((e) => {
    const isReachable = reachableShas.has(e.sha);
    const isUnknown = !isReachable && (Boolean(unknownShas?.has(e.sha)) || !complete);
    const reachabilityState: ReflogReachabilityState = isReachable
      ? 'reachable'
      : isUnknown
        ? 'unknown'
        : 'unreachable';
    if (reachabilityState === 'unreachable') unreachableCount++;
    if (reachabilityState === 'unknown') unknownCount++;
    return {
      ...e,
      reachable: isReachable,
      reachabilityState,
      recoveryCommand: `git branch recovery/${e.sha.slice(0, 8)} ${e.sha}`,
    };
  });
  return { items, unreachableCount, unknownCount };
}

// ── OT-13.02: Multi-repo batch rehearsal validation & apply interpretation ──
export {
  computeMultiRepoBatchFingerprint,
  interpretMultiRepoApplyReport,
  validateMultiRepoBatchItems,
  type IncompleteBatchRow,
  type MultiRepoAppliedRepoOutcome,
  type MultiRepoApplyEntryResp,
  type MultiRepoApplyInterpretation,
  type MultiRepoApplyReportResp,
  type MultiRepoBatchDraftItem,
  type MultiRepoBatchStrategy,
  type MultiRepoBatchValidation,
} from './gitWorktreeRecoveryHelpers.ts';
