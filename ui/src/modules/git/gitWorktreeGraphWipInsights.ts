// Pure Graph & WIP intelligence helpers (OT-13.12 .. OT-13.16, OT-13.24).
// Zero Svelte, zero DOM, zero raw JSON.parse — directly unit-tested in
// ui/unit/p5GitWorktrees.test.ts and consumed by ComparePane, HistoryPicker,
// historyScope, graphViewport, wipTree, WipSection, and WipComposer.

import type { CommitConfig, CommitInfo, FileChange } from '../../lib/api/types';
import { plural } from '../../lib/plural.ts';
import { safeJsonParseObject } from '../../lib/safeJson.ts';
import { lsGet, lsRemove, lsSet } from '../../lib/storage.ts';

// ── OT-13.12: Pin a comparison base independently of the current checkout ───

export interface PinnedComparisonBase {
  repoId: string;
  baseRef: string;
  baseSha?: string | null;
  pinnedAt: number;
}

const PIN_BASE_PREFIX = 'otto.git.pinnedCompareBase:';

export function loadPinnedComparisonBase(repoId: string): PinnedComparisonBase | null {
  if (!repoId) return null;
  const parsed = safeJsonParseObject<Partial<PinnedComparisonBase> | null>(
    lsGet(`${PIN_BASE_PREFIX}${repoId}`),
    null,
  );
  if (!parsed || typeof parsed.baseRef !== 'string' || !parsed.baseRef.trim()) return null;
  return {
    repoId,
    baseRef: parsed.baseRef.trim(),
    baseSha: typeof parsed.baseSha === 'string' ? parsed.baseSha : null,
    pinnedAt: typeof parsed.pinnedAt === 'number' ? parsed.pinnedAt : 0,
  };
}

export function savePinnedComparisonBase(
  repoId: string,
  baseRef: string,
  baseSha?: string | null,
  now = Date.now(),
): PinnedComparisonBase {
  const entry: PinnedComparisonBase = {
    repoId,
    baseRef: baseRef.trim(),
    baseSha: baseSha ?? null,
    pinnedAt: now,
  };
  lsSet(`${PIN_BASE_PREFIX}${repoId}`, JSON.stringify(entry));
  return entry;
}

export function clearPinnedComparisonBase(repoId: string): void {
  if (!repoId) return;
  lsRemove(`${PIN_BASE_PREFIX}${repoId}`);
}

/** Resolve the effective comparison `(base, head)` pair so a pinned base stays
 *  anchored even when the user switches branches or inspects another checkout. */
export function resolvePinnedComparisonPair(
  pinned: PinnedComparisonBase | null,
  fallbackBase: string,
  currentHead: string,
): { base: string; head: string; isPinned: boolean; note: string } {
  if (pinned && pinned.baseRef) {
    return {
      base: pinned.baseRef,
      head: currentHead,
      isPinned: true,
      note: `Pinned base ${pinned.baseRef} (independent of checked-out ${currentHead})`,
    };
  }
  return {
    base: fallbackBase,
    head: currentHead,
    isPinned: false,
    note: `Comparing ${fallbackBase} … ${currentHead}`,
  };
}

/** Plan swapping comparison sides cleanly when a base is pinned: updates the
 *  pinned base to `currentRev` so the resulting comparison is `currentRev…effectiveBase`
 *  instead of collapsing to `pinned…pinned`. */
export function planSwapComparisonSides(
  pinned: PinnedComparisonBase | null,
  effectiveBase: string,
  currentRev: string,
): { nextBase: string; nextRev: string; nextPinnedBase: string | null } {
  return {
    nextBase: currentRev,
    nextRev: effectiveBase,
    nextPinnedBase: pinned ? currentRev : null,
  };
}

// ── OT-13.13: Show how branch filters affect visible merge ancestry ─────────

export type BranchFilterMode = 'all' | 'head' | 'first_parent';

export interface FlattenedMergeSummary {
  sha: string;
  shortSha: string;
  subject: string;
  hiddenParents: string[];
}

export interface BranchFilterAncestryNote {
  mode: BranchFilterMode;
  visibleCount: number;
  flattenedMerges: FlattenedMergeSummary[];
  hasHiddenParents: boolean;
  label: string;
  explanation: string;
}

/** Analyze a visible commit slice to explain how the active branch filter
 *  affects merge ancestry (which merge commits have hidden side-branch parents). */
export function analyzeVisibleMergeAncestry(
  mode: BranchFilterMode,
  commits: readonly Pick<CommitInfo, 'sha' | 'short_sha' | 'subject' | 'parents'>[],
  totalCommitsAll?: number,
): BranchFilterAncestryNote {
  const visibleShas = new Set(commits.map((c) => c.sha));
  const flattenedMerges: FlattenedMergeSummary[] = [];

  for (const c of commits) {
    const parents = c.parents ?? [];
    if (parents.length <= 1) continue;
    const hiddenParents = parents.filter((p) => !visibleShas.has(p));
    if (hiddenParents.length > 0) {
      flattenedMerges.push({
        sha: c.sha,
        shortSha: c.short_sha || c.sha.slice(0, 7),
        subject: c.subject,
        hiddenParents,
      });
    }
  }

  const hiddenCount =
    totalCommitsAll !== undefined ? Math.max(0, totalCommitsAll - commits.length) : 0;

  if (mode === 'first_parent') {
    return {
      mode,
      visibleCount: commits.length,
      flattenedMerges,
      hasHiddenParents: flattenedMerges.length > 0,
      label: flattenedMerges.length
        ? `First-parent (${plural(flattenedMerges.length, 'merge side-branch', 'merge side-branches')} collapsed)`
        : 'First-parent only',
      explanation: flattenedMerges.length
        ? `Showing main-line commits only: ${plural(flattenedMerges.length, 'merge commit')} hide merged side-branch parents.`
        : 'Showing main-line commits only; no merge side-branches are hidden in the loaded slice.',
    };
  }

  if (mode === 'head') {
    return {
      mode,
      visibleCount: commits.length,
      flattenedMerges,
      hasHiddenParents: flattenedMerges.length > 0 || hiddenCount > 0,
      label:
        hiddenCount > 0
          ? `Current branch (${plural(hiddenCount, 'off-branch commit')} hidden)`
          : 'Current branch ancestry',
      explanation:
        'Shows commits reachable from HEAD including merged side-branches; unmerged sibling branches are excluded.',
    };
  }

  return {
    mode: 'all',
    visibleCount: commits.length,
    flattenedMerges,
    hasHiddenParents: false,
    label: 'All branches · full merge ancestry',
    explanation: 'All local and remote refs are included with full merge-parent edges visible.',
  };
}

// ── OT-13.14: Keep the selected commit centered as history expands ──────────

export interface HistoryExpandScrollInput {
  selectedSha: string | null;
  previousCommits: readonly Pick<CommitInfo, 'sha'>[];
  nextCommits: readonly Pick<CommitInfo, 'sha'>[];
  rowHeight: number;
  viewportHeight: number;
  topOffset: number;
  currentScrollTop: number;
}

export interface HistoryExpandScrollResult {
  shouldAdjust: boolean;
  nextScrollTop: number;
  previousIndex: number;
  nextIndex: number;
  deltaRows: number;
}

/** Compute the exact scrollTop that keeps `selectedSha` centered (or anchored
 *  when near list edges) as history expands via prepended commits or paging. */
export function computeCenteredScrollTopForExpandedHistory(
  input: HistoryExpandScrollInput,
): HistoryExpandScrollResult {
  const {
    selectedSha,
    previousCommits,
    nextCommits,
    rowHeight,
    viewportHeight,
    topOffset,
    currentScrollTop,
  } = input;

  if (!selectedSha || rowHeight <= 0 || viewportHeight <= 0 || nextCommits.length === 0) {
    return {
      shouldAdjust: false,
      nextScrollTop: currentScrollTop,
      previousIndex: -1,
      nextIndex: -1,
      deltaRows: 0,
    };
  }

  const previousIndex = previousCommits.findIndex((c) => c.sha === selectedSha);
  const nextIndex = nextCommits.findIndex((c) => c.sha === selectedSha);
  if (nextIndex < 0) {
    return {
      shouldAdjust: false,
      nextScrollTop: currentScrollTop,
      previousIndex,
      nextIndex: -1,
      deltaRows: 0,
    };
  }

  const historyExpanded = nextCommits.length > previousCommits.length || nextIndex !== previousIndex;
  if (!historyExpanded) {
    return {
      shouldAdjust: false,
      nextScrollTop: currentScrollTop,
      previousIndex,
      nextIndex,
      deltaRows: 0,
    };
  }

  const totalContentHeight = topOffset + nextCommits.length * rowHeight;
  const maxScrollTop = Math.max(0, totalContentHeight - viewportHeight);
  const selectedCenterY = topOffset + nextIndex * rowHeight + rowHeight / 2;
  const centeredScrollTop = Math.round(
    Math.max(0, Math.min(maxScrollTop, selectedCenterY - viewportHeight / 2)),
  );

  return {
    shouldAdjust: centeredScrollTop !== Math.round(currentScrollTop),
    nextScrollTop: centeredScrollTop,
    previousIndex,
    nextIndex,
    deltaRows: previousIndex >= 0 ? nextIndex - previousIndex : 0,
  };
}

// ── OT-13.15: Offer semantic grouping of lockfile and manifest changes ──────

export interface SemanticDependencyGroup {
  id: string;
  label: string;
  ecosystem: string;
  directory: string;
  manifests: FileChange[];
  lockfiles: FileChange[];
  orphanLockfiles: FileChange[];
}

export interface SemanticWipGrouping {
  dependencyGroups: SemanticDependencyGroup[];
  codeChanges: FileChange[];
  manifestCount: number;
  lockfileCount: number;
}

const MANIFEST_ECOSYSTEMS: Readonly<Record<string, { ecosystem: string; isLock: boolean }>> = {
  'Cargo.toml': { ecosystem: 'rust', isLock: false },
  'Cargo.lock': { ecosystem: 'rust', isLock: true },
  'package.json': { ecosystem: 'node', isLock: false },
  'package-lock.json': { ecosystem: 'node', isLock: true },
  'pnpm-lock.yaml': { ecosystem: 'node', isLock: true },
  'yarn.lock': { ecosystem: 'node', isLock: true },
  'bun.lock': { ecosystem: 'node', isLock: true },
  'bun.lockb': { ecosystem: 'node', isLock: true },
  'pyproject.toml': { ecosystem: 'python', isLock: false },
  'requirements.txt': { ecosystem: 'python', isLock: false },
  'Pipfile': { ecosystem: 'python', isLock: false },
  'poetry.lock': { ecosystem: 'python', isLock: true },
  'uv.lock': { ecosystem: 'python', isLock: true },
  'Pipfile.lock': { ecosystem: 'python', isLock: true },
  'go.mod': { ecosystem: 'go', isLock: false },
  'go.sum': { ecosystem: 'go', isLock: true },
  'Gemfile': { ecosystem: 'ruby', isLock: false },
  'Gemfile.lock': { ecosystem: 'ruby', isLock: true },
  'composer.json': { ecosystem: 'php', isLock: false },
  'composer.lock': { ecosystem: 'php', isLock: true },
  'Package.swift': { ecosystem: 'swift', isLock: false },
  'Package.resolved': { ecosystem: 'swift', isLock: true },
};

function fileNameOf(path: string): string {
  const idx = path.lastIndexOf('/');
  return idx === -1 ? path : path.slice(idx + 1);
}

function dirNameOf(path: string): string {
  const idx = path.lastIndexOf('/');
  return idx === -1 ? '' : path.slice(0, idx);
}

export function isLockfilePath(path: string): boolean {
  return MANIFEST_ECOSYSTEMS[fileNameOf(path)]?.isLock === true;
}

export function isManifestPath(path: string): boolean {
  const entry = MANIFEST_ECOSYSTEMS[fileNameOf(path)];
  return entry !== undefined && !entry.isLock;
}

/** Group changed files semantically so lockfiles sit beside their matching
 *  manifest in the same package directory while source files stay primary. */
export function groupManifestAndLockfileChanges(changes: readonly FileChange[]): SemanticWipGrouping {
  const buckets = new Map<string, SemanticDependencyGroup>();
  const codeChanges: FileChange[] = [];
  let manifestCount = 0;
  let lockfileCount = 0;

  for (const c of changes) {
    const spec = MANIFEST_ECOSYSTEMS[fileNameOf(c.path)];
    if (!spec) {
      codeChanges.push(c);
      continue;
    }
    const dir = dirNameOf(c.path);
    const scope = dir || 'root';
    const key = `${spec.ecosystem}:${scope}`;
    let group = buckets.get(key);
    if (!group) {
      group = {
        id: key,
        label: `${spec.ecosystem} dependencies (${scope})`,
        ecosystem: spec.ecosystem,
        directory: dir,
        manifests: [],
        lockfiles: [],
        orphanLockfiles: [],
      };
      buckets.set(key, group);
    }
    if (spec.isLock) {
      lockfileCount++;
      group.lockfiles.push(c);
    } else {
      manifestCount++;
      group.manifests.push(c);
    }
  }

  const dependencyGroups = [...buckets.values()]
    .map((g) => ({
      ...g,
      orphanLockfiles: g.manifests.length === 0 ? [...g.lockfiles] : [],
    }))
    .sort((a, b) => a.id.localeCompare(b.id));

  return {
    dependencyGroups,
    codeChanges,
    manifestCount,
    lockfileCount,
  };
}

// ── OT-13.16: Copy only staged changes as a reviewable patch ────────────────

export interface StagedOnlyPatchExport {
  patch: string;
  stagedPaths: string[];
  excludedUnstagedPaths: string[];
  excludedUntrackedPaths: string[];
  byteLength: number;
  lineCount: number;
  toastSummary: string;
}

/** Keep only `diff --git` sections whose path belongs to the staged path set
 *  and report exact counts of staged vs excluded unstaged/untracked paths. */
export function buildStagedOnlyPatchResult(
  rawStagedPatch: string,
  allChanges: readonly Pick<FileChange, 'path' | 'staged' | 'kind'>[],
): StagedOnlyPatchExport {
  const stagedPaths = allChanges.filter((c) => c.staged).map((c) => c.path);
  const stagedSet = new Set(stagedPaths);
  const excludedUnstagedPaths = allChanges
    .filter((c) => !c.staged && c.kind !== 'untracked')
    .map((c) => c.path);
  const excludedUntrackedPaths = allChanges
    .filter((c) => c.kind === 'untracked')
    .map((c) => c.path);

  const chunks = rawStagedPatch
    .split(/^(?=diff --git )/m)
    .filter((chunk) => chunk.startsWith('diff --git '));

  const keptChunks =
    stagedSet.size === 0
      ? []
      : chunks.filter((chunk) => {
          const head = chunk.split('\n', 1)[0] ?? '';
          const m = /^diff --git a\/(.+?) b\/(.+)$/.exec(head);
          if (!m) return true;
          return stagedSet.has(m[2]) || stagedSet.has(m[1]);
        });

  const patch = keptChunks.join('');
  const byteLength = new TextEncoder().encode(patch).byteLength;
  const lineCount = patch ? patch.split('\n').length : 0;
  const excludedTotal = excludedUnstagedPaths.length + excludedUntrackedPaths.length;
  const toastSummary =
    excludedTotal > 0
      ? `Copied staged patch (${plural(stagedPaths.length, 'staged file')}; ${excludedTotal} unstaged/untracked excluded)`
      : `Copied staged patch (${plural(stagedPaths.length, 'staged file')})`;

  return {
    patch,
    stagedPaths,
    excludedUnstagedPaths,
    excludedUntrackedPaths,
    byteLength,
    lineCount,
    toastSummary,
  };
}

// ── OT-13.24: Expose effective author identity before signing a commit ──────

export interface LiveCommitIdentityInput {
  author_name?: string | null;
  author_email?: string | null;
  author_source?: string | null;
  committer_name?: string | null;
  committer_email?: string | null;
  signing_enabled?: boolean;
  signing_format?: string | null;
  signing_key?: string | null;
  warnings?: readonly string[];
}

export interface EffectiveSigningIdentitySummary {
  displayIdentity: string;
  authorName: string;
  authorEmail: string;
  committerName: string;
  committerEmail: string;
  authorDiffersFromSigner: boolean;
  signingEnabled: boolean;
  signingFormat: string;
  signingKey: string | null;
  readyToSign: boolean;
  warnings: string[];
  detailLine: string;
}

/** Build the pre-commit signing identity strip shown directly in WipComposer
 *  using the effective commit context (honoring env overrides and amend author
 *  preservation, distinguishing author vs committer/signer when they differ). */
export function buildEffectiveSigningIdentity(
  cfg: CommitConfig | null | undefined,
  signOn: boolean,
  sourceLabel?: string | null,
  liveIdentity?: LiveCommitIdentityInput | null,
): EffectiveSigningIdentitySummary {
  const authorName = (liveIdentity?.author_name ?? cfg?.user_name ?? '').trim();
  const authorEmail = (liveIdentity?.author_email ?? cfg?.user_email ?? '').trim();
  const committerName = (liveIdentity?.committer_name ?? cfg?.user_name ?? authorName).trim();
  const committerEmail = (liveIdentity?.committer_email ?? cfg?.user_email ?? authorEmail).trim();
  const signingFormat = (liveIdentity?.signing_format ?? cfg?.format ?? 'openpgp').trim() || 'openpgp';
  const signingKey = (liveIdentity?.signing_key ?? cfg?.signing_key ?? '').trim() || null;
  const effectiveSource = sourceLabel ?? liveIdentity?.author_source ?? null;
  const warnings: string[] = [...(liveIdentity?.warnings ?? [])];

  const authorDiffersFromSigner = Boolean(
    authorEmail && committerEmail && authorEmail.toLowerCase() !== committerEmail.toLowerCase(),
  ) || Boolean(
    authorName && committerName && authorName !== committerName,
  );

  if (!authorName || !authorEmail) {
    const msg = 'Commit author name or email is unset — configure identity before signing.';
    if (!warnings.includes(msg)) warnings.push(msg);
  }
  if (signOn && !signingKey) {
    const msg = `No explicit user.signingkey set for ${signingFormat} signing; Git will fall back to the default key matching ${committerEmail || authorEmail || 'your email'}.`;
    if (!warnings.some((w) => w.includes('user.signingkey'))) warnings.push(msg);
  }
  if (authorDiffersFromSigner) {
    const msg = `Author (${authorName} <${authorEmail}>) differs from committer/signer (${committerName} <${committerEmail}>).`;
    if (!warnings.some((w) => w.includes('differs from committer'))) warnings.push(msg);
  }

  const displayIdentity =
    authorName && authorEmail
      ? `${authorName} <${authorEmail}>`
      : authorEmail || authorName || 'Identity unset';
  const signerIdentity =
    committerName && committerEmail
      ? `${committerName} <${committerEmail}>`
      : committerEmail || committerName || displayIdentity;

  const keyPart = signingKey ? `${signingFormat} key ${signingKey}` : `${signingFormat} default key`;
  const sourcePart = effectiveSource ? ` · ${effectiveSource}` : '';
  const detailLine = signOn
    ? authorDiffersFromSigner
      ? `Author ${displayIdentity} · Signing as ${signerIdentity} (${keyPart}${sourcePart})`
      : `Signing as ${displayIdentity} (${keyPart}${sourcePart})`
    : authorDiffersFromSigner
      ? `Author ${displayIdentity} · Committer ${signerIdentity}${sourcePart}`
      : `Committing as ${displayIdentity}${sourcePart}`;

  return {
    displayIdentity,
    authorName,
    authorEmail,
    committerName,
    committerEmail,
    authorDiffersFromSigner,
    signingEnabled: signOn,
    signingFormat,
    signingKey,
    readyToSign: Boolean(authorName && authorEmail),
    warnings,
    detailLine,
  };
}
