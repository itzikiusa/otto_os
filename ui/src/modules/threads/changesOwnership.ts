// Pure staging, agent-edit ownership, safe file-action planning, and PR byte-
// scope preview model for Threads (OT-13.26). Keeps staged human hunks,
// unstaged working-tree edits, and edits by this or other agents strictly
// separated so opening a PR or committing never silently conflates them.
import type { FileChange } from '../../lib/api/types';
import { plural } from '../../lib/plural.ts';

export type StageState = 'staged' | 'unstaged' | 'mixed';

export type OwnershipKind =
  | 'this-agent'
  | 'other-agent'
  | 'multi-agent'
  | 'mixed-staged-agent'
  | 'local';

export interface LineSpan {
  start: number;
  end: number;
}

export interface AgentEditRecord {
  filePath: string;
  patch?: string;
  oldStr?: string;
  newStr?: string;
  turnId?: string;
  timeMs?: number;
}

export interface AgentEditSource {
  sessionId: string;
  /** Stable owner identity (provider_session_id or sessionId so resumes dedup). */
  ownerKey: string;
  title: string;
  cwd: string;
  isCurrentThread: boolean;
  edits: readonly AgentEditRecord[];
}

export interface FileEditOwner {
  ownerKey: string;
  sessionId: string;
  title: string;
  isCurrentThread: boolean;
  editCount: number;
  lineRanges: LineSpan[];
}

export interface NormalizedWorkingChange {
  path: string;
  oldPath: string | null;
  kind: FileChange['kind'];
  staged: boolean;
  unstaged: boolean;
  untracked: boolean;
  conflicted: boolean;
  stageState: StageState;
  xy?: string;
}

export interface EnrichedChangeRow {
  path: string;
  oldPath: string | null;
  kind: string;
  added: number | null;
  deleted: number | null;
  staged: boolean;
  unstaged: boolean;
  untracked: boolean;
  conflicted: boolean;
  stageState: StageState;
  ownershipKind: OwnershipKind;
  owners: FileEditOwner[];
  overlapRange: LineSpan | null;
  ambiguousOwnership: boolean;
  ambiguousReason: string | null;
}

export interface OwnershipCounts {
  total: number;
  stagedOnly: number;
  mixed: number;
  unstagedOnly: number;
  stagedAny: number;
  unstagedAny: number;
  thisAgent: number;
  otherAgent: number;
  multiAgent: number;
  localOnly: number;
  ambiguous: number;
}

export interface OwnershipAlert {
  id: string;
  tone: 'warn' | 'info';
  title: string;
  detail: string;
  paths: string[];
}

export interface OwnershipAnalysis {
  rows: EnrichedChangeRow[];
  byPath: Map<string, EnrichedChangeRow>;
  counts: OwnershipCounts;
  alerts: OwnershipAlert[];
  /** True when opening a PR or committing should explicitly disclose scope. */
  needsDisclosure: boolean;
}

export interface ChangeGroup {
  id: 'staged' | 'mixed' | 'unstaged';
  label: string;
  rows: EnrichedChangeRow[];
}

export type WorkingDiffSide = 'worktree' | 'staged' | 'working';

export interface StageActionPlan {
  stage: boolean;
  needsConfirm: boolean;
  title: string;
  message: string;
  confirmLabel: string;
  /** True when the action only modifies this path and leaves other staged files untouched. */
  preservesOtherStaging: true;
}

export interface DiscardActionPlan {
  keepStaged: boolean;
  title: string;
  message: string;
  confirmLabel: string;
  danger: true;
  /** True when staged hunks in this file (if any) are preserved. */
  preservesStagedHunks: boolean;
}

function normalizeSlashes(p: string): string {
  return p.trim().replace(/\\/g, '/');
}

function canonicalizeMacPrivate(abs: string): string {
  for (const prefix of ['/private/var', '/private/tmp', '/private/etc']) {
    if (abs === prefix || abs.startsWith(`${prefix}/`)) return abs.slice('/private'.length);
  }
  return abs;
}

function cleanAbsolute(p: string | null | undefined): string | null {
  const s = normalizeSlashes(p ?? '');
  if (!s.startsWith('/') || s.startsWith('//') || /[\u0000-\u001f]/.test(s)) return null;
  const parts: string[] = [];
  for (const seg of s.split('/')) {
    if (!seg || seg === '.') continue;
    if (seg === '..') return null; // never guess across parent traversals
    parts.push(seg);
  }
  return canonicalizeMacPrivate(`/${parts.join('/')}`);
}

/** Resolve an agent-reported path (`filePath`) against `cwd` and `repoPath` into
 *  a repo-relative path. Strictly rejects `..` escapes, `~/`, control chars,
 *  and paths outside `repoPath` (including sibling-prefix paths). */
export function normalizeRepoRelativePath(
  filePath: string,
  cwd: string | null | undefined,
  repoPath: string | null | undefined,
): string | null {
  const raw = normalizeSlashes(filePath);
  if (!raw || raw.startsWith('~/') || raw.startsWith('//') || /[\u0000-\u001f]/.test(raw)) return null;
  const repoAbs = cleanAbsolute(repoPath);
  if (!repoAbs) return null;

  let targetAbs: string | null = null;
  if (raw.startsWith('/')) {
    targetAbs = cleanAbsolute(raw);
  } else {
    const cwdAbs = cleanAbsolute(cwd) ?? repoAbs;
    targetAbs = cleanAbsolute(`${cwdAbs}/${raw}`);
  }
  if (!targetAbs) return null;
  if (repoAbs === '/') return targetAbs.slice(1) || null;
  if (!targetAbs.startsWith(`${repoAbs}/`)) return null;
  const rel = targetAbs.slice(repoAbs.length + 1);
  return rel || null;
}

/** Parse positive added/changed line spans from a complete unified diff patch.
 *  Matches `editOverlap.ts`'s strict hunk validation so malformed/truncated
 *  snippets never fabricate fake coordinates. */
export function parsePatchLineRanges(patch?: string): LineSpan[] {
  if (!patch) return [];
  const spans: LineSpan[] = [];
  let left = 0;
  let right = 0;
  let line = 0;
  let inRun = false;
  let headers = 0;
  for (const text of patch.split('\n')) {
    if (!left && !right) {
      if (text.startsWith('+++ ') && ++headers > 1) return [];
      if (!text.startsWith('@@')) continue;
      const match = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/.exec(text);
      if (!match) return [];
      left = Number(match[2] ?? '1');
      right = Number(match[4] ?? '1');
      line = Number(match[3]);
      if (!Number.isSafeInteger(line + right) || (right && !line)) return [];
      inRun = false;
      continue;
    }
    if (text.startsWith('\\ No newline')) continue;
    if (text.startsWith('+')) {
      if (inRun) spans[spans.length - 1].end = line;
      else spans.push({ start: line, end: line });
      right--;
      line++;
      inRun = true;
    } else if (text.startsWith('-')) {
      left--;
    } else if (text.startsWith(' ')) {
      left--;
      right--;
      line++;
      inRun = false;
    } else {
      return [];
    }
    if (left < 0 || right < 0) return [];
  }
  return left || right ? [] : spans;
}

function findOwnersOverlap(owners: readonly FileEditOwner[]): LineSpan | null {
  if (owners.length < 2) return null;
  const runs: { start: number; end: number; ownerIdx: number }[] = [];
  owners.forEach((o, ownerIdx) => {
    for (const r of o.lineRanges) runs.push({ start: r.start, end: r.end, ownerIdx });
  });
  if (runs.length < 2) return null;
  runs.sort((a, b) => a.start - b.start || a.end - b.end);
  let prev = runs[0];
  for (let i = 1; i < runs.length; i++) {
    const run = runs[i];
    if (run.ownerIdx !== prev.ownerIdx && run.start <= prev.end) {
      return { start: run.start, end: Math.min(prev.end, run.end) };
    }
    if (run.end > prev.end) prev = run;
  }
  return null;
}

/** Merge raw `RepoStatusResp['changes']` into one normalized row per path
 *  (preserving both staged and unstaged flags even when git reports a staged
 *  deletion and an untracked replacement as two separate entries). */
export function normalizeWorkingChanges(changes: readonly FileChange[]): NormalizedWorkingChange[] {
  const byPath = new Map<string, NormalizedWorkingChange>();
  for (const c of changes) {
    const isUntracked = c.kind === 'untracked';
    const isConflicted = c.kind === 'conflicted';
    const isStaged = Boolean(c.staged);
    const isUnstaged = Boolean(c.unstaged) || isUntracked;
    const prev = byPath.get(c.path);
    if (!prev) {
      const stageState: StageState = isStaged && isUnstaged ? 'mixed' : isStaged ? 'staged' : 'unstaged';
      byPath.set(c.path, {
        path: c.path,
        oldPath: c.orig_path,
        kind: c.kind,
        staged: isStaged,
        unstaged: isUnstaged,
        untracked: isUntracked,
        conflicted: isConflicted,
        stageState,
        xy: c.xy,
      });
      continue;
    }
    const staged = prev.staged || isStaged;
    const unstaged = prev.unstaged || isUnstaged;
    const untracked = prev.untracked || isUntracked;
    const conflicted = prev.conflicted || isConflicted;
    prev.staged = staged;
    prev.unstaged = unstaged;
    prev.untracked = untracked;
    prev.conflicted = conflicted;
    prev.stageState = staged && unstaged ? 'mixed' : staged ? 'staged' : 'unstaged';
    if (!prev.oldPath && c.orig_path) prev.oldPath = c.orig_path;
    if (prev.kind === 'deleted' && isUntracked) prev.kind = 'modified';
  }
  return [...byPath.values()];
}

function ownerNames(owners: readonly FileEditOwner[]): string {
  return owners.map((o) => (o.isCurrentThread ? `${o.title} (this thread)` : o.title)).join(', ');
}

function rangeText(r: LineSpan | null): string {
  if (!r) return '';
  return r.start === r.end ? `line ${r.start} overlaps` : `lines ${r.start}–${r.end} overlap`;
}

/** Combine git working-tree status with per-session agent edit records to
 *  classify every changed file by staging state and ownership, and surface
 *  explicit alerts whenever ownership is ambiguous or unrelated edits exist. */
export function analyzeChangesOwnership(opts: {
  changes: readonly FileChange[];
  summary?: Record<string, { added: number; deleted: number }>;
  repoPath: string | null | undefined;
  agentSources: readonly AgentEditSource[];
}): OwnershipAnalysis {
  const normalized = normalizeWorkingChanges(opts.changes);
  const ownersByPath = new Map<string, Map<string, FileEditOwner>>();

  if (opts.repoPath) {
    for (const src of opts.agentSources) {
      for (const edit of src.edits) {
        const rel = normalizeRepoRelativePath(edit.filePath, src.cwd, opts.repoPath);
        if (!rel) continue;
        let pathMap = ownersByPath.get(rel);
        if (!pathMap) ownersByPath.set(rel, (pathMap = new Map()));
        let owner = pathMap.get(src.ownerKey);
        if (!owner) {
          owner = {
            ownerKey: src.ownerKey,
            sessionId: src.sessionId,
            title: src.title || 'Agent',
            isCurrentThread: src.isCurrentThread,
            editCount: 0,
            lineRanges: [],
          };
          pathMap.set(src.ownerKey, owner);
        } else if (src.isCurrentThread) {
          owner.isCurrentThread = true;
        }
        owner.editCount += 1;
        const spans = parsePatchLineRanges(edit.patch);
        if (spans.length > 0) owner.lineRanges.push(...spans);
      }
    }
  }

  const rows: EnrichedChangeRow[] = [];
  const byPath = new Map<string, EnrichedChangeRow>();
  const counts: OwnershipCounts = {
    total: normalized.length,
    stagedOnly: 0,
    mixed: 0,
    unstagedOnly: 0,
    stagedAny: 0,
    unstagedAny: 0,
    thisAgent: 0,
    otherAgent: 0,
    multiAgent: 0,
    localOnly: 0,
    ambiguous: 0,
  };

  const mixedAgentPaths: string[] = [];
  const multiAgentPaths: string[] = [];
  const unrelatedStagedPaths: string[] = [];
  const unstagedThisAgentPaths: string[] = [];

  for (const ch of normalized) {
    const ownerMap = ownersByPath.get(ch.path);
    const owners = ownerMap
      ? [...ownerMap.values()].sort(
          (a, b) => Number(b.isCurrentThread) - Number(a.isCurrentThread) || a.title.localeCompare(b.title),
        )
      : [];
    const overlapRange = findOwnersOverlap(owners);

    let ownershipKind: OwnershipKind;
    let ambiguousOwnership = false;
    let ambiguousReason: string | null = null;

    if (ch.stageState === 'mixed' && owners.length > 0) {
      ownershipKind = 'mixed-staged-agent';
      ambiguousOwnership = true;
      const overlap = rangeText(overlapRange);
      ambiguousReason =
        owners.length >= 2
          ? `Staged changes plus unstaged edits from ${plural(owners.length, 'agent')} (${ownerNames(owners)})${overlap ? ` — ${overlap}` : ''}.`
          : `Staged changes plus unstaged edits from ${ownerNames(owners)} — review staged vs unstaged hunks separately.`;
      mixedAgentPaths.push(ch.path);
    } else if (owners.length >= 2) {
      ownershipKind = 'multi-agent';
      ambiguousOwnership = true;
      const overlap = rangeText(overlapRange);
      ambiguousReason = `Edited by ${plural(owners.length, 'agent')} (${ownerNames(owners)})${overlap ? ` — ${overlap}` : ''}.`;
      multiAgentPaths.push(ch.path);
    } else if (owners.length === 1 && owners[0].isCurrentThread) {
      ownershipKind = 'this-agent';
    } else if (owners.length === 1) {
      ownershipKind = 'other-agent';
    } else {
      ownershipKind = 'local';
    }

    if (ch.stageState === 'staged') counts.stagedOnly++;
    else if (ch.stageState === 'mixed') counts.mixed++;
    else counts.unstagedOnly++;
    if (ch.staged) counts.stagedAny++;
    if (ch.unstaged) counts.unstagedAny++;

    if (ownershipKind === 'this-agent') counts.thisAgent++;
    else if (ownershipKind === 'other-agent') counts.otherAgent++;
    else if (ownershipKind === 'multi-agent') counts.multiAgent++;
    else if (ownershipKind === 'local') counts.localOnly++;
    if (ambiguousOwnership) counts.ambiguous++;

    if (ch.staged && ownershipKind === 'local') unrelatedStagedPaths.push(ch.path);
    if (ch.unstaged && owners.some((o) => o.isCurrentThread)) unstagedThisAgentPaths.push(ch.path);

    const row: EnrichedChangeRow = {
      path: ch.path,
      oldPath: ch.oldPath,
      kind: ch.kind,
      added: opts.summary?.[ch.path]?.added ?? null,
      deleted: opts.summary?.[ch.path]?.deleted ?? null,
      staged: ch.staged,
      unstaged: ch.unstaged,
      untracked: ch.untracked,
      conflicted: ch.conflicted,
      stageState: ch.stageState,
      ownershipKind,
      owners,
      overlapRange,
      ambiguousOwnership,
      ambiguousReason,
    };
    rows.push(row);
    byPath.set(row.path, row);
  }

  const alerts: OwnershipAlert[] = [];
  if (mixedAgentPaths.length > 0) {
    alerts.push({
      id: 'mixed-staged-agent',
      tone: 'warn',
      title: `${plural(mixedAgentPaths.length, 'file')} mix staged hunks with agent edits`,
      detail: 'Staged hunks enter the next commit while unstaged agent edits stay in the working tree. Inspect staged vs unstaged hunks before committing or discarding.',
      paths: mixedAgentPaths,
    });
  }
  if (multiAgentPaths.length > 0) {
    alerts.push({
      id: 'multi-agent',
      tone: 'warn',
      title: `${plural(multiAgentPaths.length, 'file')} edited by multiple agents`,
      detail: 'Ownership is shared across multiple agent sessions. Review each hunk before staging or opening a PR.',
      paths: multiAgentPaths,
    });
  }
  if (unrelatedStagedPaths.length > 0 && (counts.thisAgent > 0 || counts.ambiguous > 0)) {
    alerts.push({
      id: 'unrelated-staged',
      tone: 'info',
      title: `${plural(unrelatedStagedPaths.length, 'unrelated staged file')} already in the index`,
      detail: 'Your existing staged changes stay intact and will enter the next commit unless you unstage them.',
      paths: unrelatedStagedPaths,
    });
  }
  if (unstagedThisAgentPaths.length > 0) {
    alerts.push({
      id: 'unstaged-agent',
      tone: 'info',
      title: `${plural(unstagedThisAgentPaths.length, 'agent-edited file')} still unstaged`,
      detail: 'Unstaged edits are excluded from commits and pull requests until you explicitly stage and commit them.',
      paths: unstagedThisAgentPaths,
    });
  }

  const hasAgentEdits = counts.thisAgent > 0 || counts.otherAgent > 0 || counts.multiAgent > 0 || counts.ambiguous > 0;
  const needsDisclosure =
    counts.ambiguous > 0 ||
    counts.mixed > 0 ||
    (counts.stagedAny > 0 && counts.unstagedAny > 0) ||
    (hasAgentEdits && counts.localOnly > 0);

  return { rows, byPath, counts, alerts, needsDisclosure };
}

/** Group working-tree rows into Staged, Partially staged (Mixed), and Unstaged
 *  buckets while preserving relative order inside each group. */
export function groupWorkingRows(rows: readonly EnrichedChangeRow[]): {
  groups: ChangeGroup[];
  orderedRows: EnrichedChangeRow[];
  hasMultipleGroups: boolean;
} {
  const staged: EnrichedChangeRow[] = [];
  const mixed: EnrichedChangeRow[] = [];
  const unstaged: EnrichedChangeRow[] = [];
  for (const r of rows) {
    if (r.stageState === 'staged') staged.push(r);
    else if (r.stageState === 'mixed') mixed.push(r);
    else unstaged.push(r);
  }
  const groups: ChangeGroup[] = [];
  if (staged.length > 0) groups.push({ id: 'staged', label: 'Staged', rows: staged });
  if (mixed.length > 0) groups.push({ id: 'mixed', label: 'Partially staged', rows: mixed });
  if (unstaged.length > 0) groups.push({ id: 'unstaged', label: 'Unstaged', rows: unstaged });
  return {
    groups,
    orderedRows: [...staged, ...mixed, ...unstaged],
    hasMultipleGroups: groups.length > 1 || mixed.length > 0 || staged.length > 0,
  };
}

/** Safe whole-file stage / unstage plan:
 *  - Purely staged → unstage just this file.
 *  - Mixed (partially staged) → confirm before staging remaining unstaged edits
 *    on top of existing staged hunks; suggest hunk-level staging instead.
 *  - Multi-agent or other-agent unstaged → confirm before staging so another
 *    agent's edits are never silently folded in.
 *  - Purely unstaged (this-agent or local) → stage directly without touching
 *    any other file's staging. */
export function planStageAction(row: Pick<EnrichedChangeRow, 'path' | 'stageState' | 'ownershipKind' | 'owners' | 'ambiguousOwnership'>): StageActionPlan {
  if (row.stageState === 'staged') {
    return {
      stage: false,
      needsConfirm: false,
      title: 'Unstage file',
      message: `Unstage ${row.path}? Other staged files remain unchanged.`,
      confirmLabel: 'Unstage',
      preservesOtherStaging: true,
    };
  }
  if (row.stageState === 'mixed') {
    const who = row.owners.length > 0 ? ` (${ownerNames(row.owners)})` : '';
    return {
      stage: true,
      needsConfirm: true,
      title: 'Stage remaining unstaged edits?',
      message: `${row.path} already has staged hunks and additional unstaged edits${who}. Staging the whole file merges them into the index — or switch to Unstaged view below to stage individual hunks while keeping existing staging separate.`,
      confirmLabel: 'Stage all edits in file',
      preservesOtherStaging: true,
    };
  }
  if (row.ambiguousOwnership || row.ownershipKind === 'other-agent') {
    return {
      stage: true,
      needsConfirm: true,
      title: 'Stage file with shared or external agent edits?',
      message: `${row.path} was edited by ${ownerNames(row.owners)}. Stage all changes in this file? Unrelated staged files stay unchanged.`,
      confirmLabel: 'Stage file',
      preservesOtherStaging: true,
    };
  }
  return {
    stage: true,
    needsConfirm: false,
    title: 'Stage file',
    message: `Stage ${row.path}?`,
    confirmLabel: 'Stage',
    preservesOtherStaging: true,
  };
}

/** Safe file discard plan (OT-13.26, ThreadChangesTab.svelte:143):
 *  When a file has BOTH staged hunks and unstaged edits (`stageState === 'mixed'`),
 *  ALWAYS pass `keep_staged: true` so discarding unstaged agent edits NEVER
 *  destroys a previously staged human hunk! */
export function planDiscardAction(row: Pick<EnrichedChangeRow, 'path' | 'stageState' | 'untracked' | 'owners' | 'ambiguousOwnership'>): DiscardActionPlan {
  if (row.stageState === 'mixed') {
    const who = row.owners.length > 0 ? ` from ${ownerNames(row.owners)}` : '';
    return {
      keepStaged: true,
      title: 'Discard unstaged edits only?',
      message: `Discard unstaged edits${who} in ${row.path}? Your staged hunks in this file will be kept untouched.`,
      confirmLabel: 'Discard unstaged edits',
      danger: true,
      preservesStagedHunks: true,
    };
  }
  if (row.untracked) {
    return {
      keepStaged: false,
      title: 'Delete untracked file?',
      message: `Delete untracked file ${row.path}? Uncommitted changes will be lost.`,
      confirmLabel: 'Delete file',
      danger: true,
      preservesStagedHunks: false,
    };
  }
  if (row.stageState === 'staged') {
    return {
      keepStaged: false,
      title: 'Discard staged changes?',
      message: `Discard staged changes in ${row.path}? This reverts the staged file to HEAD while keeping other staged files untouched.`,
      confirmLabel: 'Discard staged changes',
      danger: true,
      preservesStagedHunks: false,
    };
  }
  return {
    keepStaged: true,
    title: 'Discard unstaged changes?',
    message: `Uncommitted unstaged edits in ${row.path} will be lost. Any staged changes in other files remain untouched.`,
    confirmLabel: 'Discard changes',
    danger: true,
    preservesStagedHunks: true,
  };
}

/** Choose the clearest default diff side for a working-tree row. */
export function defaultWorkingDiffSide(row: Pick<EnrichedChangeRow, 'stageState' | 'untracked' | 'conflicted'> | null | undefined): WorkingDiffSide {
  if (!row || row.untracked || row.conflicted) return 'working';
  if (row.stageState === 'staged') return 'staged';
  if (row.stageState === 'mixed') return 'worktree';
  return 'worktree';
}

/** Resolve the daemon `/diff?target=…` value for a working-tree row and chosen side. */
export function resolveWorkingDiffTarget(
  row: Pick<EnrichedChangeRow, 'stageState' | 'untracked' | 'conflicted'> | null | undefined,
  preferred: WorkingDiffSide,
): WorkingDiffSide {
  if (!row || row.untracked || row.conflicted) return 'working';
  if (row.stageState === 'staged') return preferred === 'working' ? 'working' : 'staged';
  if (row.stageState === 'unstaged') return preferred === 'working' ? 'working' : 'worktree';
  return preferred;
}

/** Return ONLY purely unstaged files cleanly owned by this thread's agent —
 *  never touching staged files, partially staged files, multi-agent files,
 *  other-agent files, or unrelated local edits. */
export function cleanAgentPathsToStage(analysis: OwnershipAnalysis): string[] {
  return analysis.rows
    .filter((r) => r.stageState === 'unstaged' && r.ownershipKind === 'this-agent' && !r.ambiguousOwnership && !r.conflicted)
    .map((r) => r.path);
}

export function ownershipLabel(kind: OwnershipKind, ownerCount = 1): string {
  switch (kind) {
    case 'this-agent': return 'This thread';
    case 'other-agent': return 'Other agent';
    case 'multi-agent': return `${ownerCount} agents`;
    case 'mixed-staged-agent': return 'Staged + agent';
    case 'local': return 'Local';
  }
}

export function ownershipTone(kind: OwnershipKind): 'ok' | 'warn' | 'bad' | 'info' | 'neutral' {
  switch (kind) {
    case 'this-agent': return 'info';
    case 'other-agent': return 'neutral';
    case 'multi-agent': return 'warn';
    case 'mixed-staged-agent': return 'warn';
    case 'local': return 'neutral';
  }
}

export function stageStateLabel(state: StageState): string {
  switch (state) {
    case 'staged': return 'Staged';
    case 'mixed': return 'Mixed';
    case 'unstaged': return 'Unstaged';
  }
}

export function stageStateTone(state: StageState): 'ok' | 'warn' | 'neutral' {
  switch (state) {
    case 'staged': return 'ok';
    case 'mixed': return 'warn';
    case 'unstaged': return 'neutral';
  }
}
