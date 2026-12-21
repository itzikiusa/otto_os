// OT-03.25: Highlight independent child-authored changes that are finished in
// child threads and waiting for integration into the parent thread/branch.

import { plural } from '../../lib/plural.ts';

export interface ChildChangeContribution {
  parentThreadId: string;
  childThreadId: string;
  childTitle: string;
  childStatus: 'running' | 'completed' | 'failed' | 'stopped';
  integratedIntoParent: boolean;
  worktreeBranch?: string | null;
  changedFiles: readonly string[];
  updatedAt?: string | null;
}

export interface WaitingIntegrationFile {
  path: string;
  childThreadId: string;
  childTitle: string;
  worktreeBranch: string | null;
  independent: boolean;
  overlappingWithParent: boolean;
  overlappingChildIds: string[];
  badgeText: string;
}

export interface WaitingIntegrationGroup {
  childThreadId: string;
  childTitle: string;
  worktreeBranch: string | null;
  independentFiles: string[];
  overlappingFiles: string[];
  readyToIntegrate: boolean;
  summary: string;
}

export interface ParentIntegrationOverview {
  parentThreadId: string;
  groups: WaitingIntegrationGroup[];
  files: WaitingIntegrationFile[];
  independentFileCount: number;
  overlappingFileCount: number;
  highlightSummary: string | null;
}

function normPath(p: string): string {
  return p.trim().replace(/\\/g, '/').replace(/^\.\//, '');
}

export interface LiveChildIntegrationInput {
  id: string;
  title: string;
  cwd: string | null;
  status: string;
  last_turn_status?: string | null;
  last_active_at?: string | null;
  meta?: Record<string, unknown> | null;
  /** Historical completed `file_change` paths from the child's projection. */
  historicalEditedFiles: readonly string[];
  /** Live git repo ID resolved for the child's cwd (if any). */
  childRepoId: string | null;
  /** Live git status for the child's repo/worktree (null if not loaded). */
  childRepoStatus: {
    branch?: string | null;
    ahead?: number | null;
    changes: readonly { path: string }[];
  } | null;
}

/** Derive actual outstanding child change contributions from live git
 *  differences rather than blindly counting historical `file_change` items
 *  after a child branch has been merged and left clean (OT-03.25). */
export function buildLiveChildChangeContributions(params: {
  parentThreadId: string;
  parentCwd: string | null;
  parentRepoId: string | null;
  parentWorkingFiles: readonly string[];
  children: readonly LiveChildIntegrationInput[];
}): ChildChangeContribution[] {
  const { parentThreadId, parentCwd, parentRepoId, parentWorkingFiles, children } = params;
  const parentDirtySet = new Set(parentWorkingFiles.map(normPath).filter(Boolean));
  const cleanParentCwd = parentCwd?.trim().replace(/\/+$/, '') ?? '';

  return children.map((child) => {
    const childStatus: ChildChangeContribution['childStatus'] =
      child.status === 'working' || child.status === 'starting' || child.status === 'awaiting_permission'
        ? 'running'
        : child.last_turn_status === 'failed'
          ? 'failed'
          : 'completed';

    const explicitIntegrated = Boolean(child.meta?.integrated_into_parent);
    const cleanChildCwd = child.cwd?.trim().replace(/\/+$/, '') ?? '';
    const isSeparateWorktree = Boolean(
      (child.childRepoId && parentRepoId && child.childRepoId !== parentRepoId) ||
      (cleanChildCwd && cleanParentCwd && cleanChildCwd !== cleanParentCwd),
    );

    const historical = [...new Set(child.historicalEditedFiles.map(normPath).filter(Boolean))];
    let integratedIntoParent = explicitIntegrated;
    let outstandingFiles: string[] = [];

    if (!explicitIntegrated) {
      if (isSeparateWorktree) {
        if (child.childRepoStatus) {
          const uncommitted = [...new Set(child.childRepoStatus.changes.map((c) => normPath(c.path)).filter(Boolean))];
          const ahead = child.childRepoStatus.ahead ?? 0;
          if (uncommitted.length === 0 && ahead <= 0) {
            // Separate worktree is completely clean with no unmerged commits ahead:
            // historical edits are already integrated into the parent (or reverted).
            integratedIntoParent = true;
            outstandingFiles = [];
          } else if (ahead > 0) {
            outstandingFiles = [...new Set([...uncommitted, ...historical])];
          } else {
            outstandingFiles = uncommitted;
          }
        } else {
          outstandingFiles = historical;
        }
      } else {
        // Shared checkout: only files still dirty in the live working tree remain
        // unintegrated; once merged/committed leaving the worktree clean, nothing is pending.
        outstandingFiles = historical.filter((f) => parentDirtySet.has(f));
        if (historical.length > 0 && outstandingFiles.length === 0) {
          integratedIntoParent = true;
        }
      }
    }

    return {
      parentThreadId,
      childThreadId: child.id,
      childTitle: child.title,
      childStatus,
      integratedIntoParent,
      worktreeBranch: isSeparateWorktree ? (child.childRepoStatus?.branch ?? null) : null,
      changedFiles: outstandingFiles,
      updatedAt: child.last_active_at ?? null,
    };
  });
}

/** Detect independent completed child changes waiting for integration into
 *  `parentThreadId`, separating them cleanly from overlapping edits and
 *  ignoring sibling parents. */
export function findIndependentChildChangesWaitingIntegration(params: {
  parentThreadId: string;
  parentChangedFiles: readonly string[];
  childContributions: readonly ChildChangeContribution[];
}): ParentIntegrationOverview {
  const { parentThreadId, parentChangedFiles, childContributions } = params;
  const parentSet = new Set(parentChangedFiles.map(normPath).filter(Boolean));

  const waiting = childContributions.filter(
    (c) =>
      c.parentThreadId === parentThreadId &&
      c.childStatus === 'completed' &&
      !c.integratedIntoParent &&
      c.changedFiles.length > 0,
  );

  // Track which children touch each path so we detect child-to-child overlaps too.
  const childrenByFile = new Map<string, string[]>();
  const normalizedByChild = new Map<string, string[]>();
  for (const c of waiting) {
    const uniqueFiles = [...new Set(c.changedFiles.map(normPath).filter(Boolean))];
    normalizedByChild.set(c.childThreadId, uniqueFiles);
    for (const file of uniqueFiles) {
      let list = childrenByFile.get(file);
      if (!list) {
        list = [];
        childrenByFile.set(file, list);
      }
      if (!list.includes(c.childThreadId)) list.push(c.childThreadId);
    }
  }

  const groups: WaitingIntegrationGroup[] = [];
  const files: WaitingIntegrationFile[] = [];

  for (const c of waiting) {
    const childFiles = normalizedByChild.get(c.childThreadId) ?? [];
    const independentFiles: string[] = [];
    const overlappingFiles: string[] = [];

    for (const file of childFiles) {
      const overlappingWithParent = parentSet.has(file);
      const overlappingChildIds = (childrenByFile.get(file) ?? []).filter((id) => id !== c.childThreadId);
      const independent = !overlappingWithParent && overlappingChildIds.length === 0;

      if (independent) independentFiles.push(file);
      else overlappingFiles.push(file);

      files.push({
        path: file,
        childThreadId: c.childThreadId,
        childTitle: c.childTitle,
        worktreeBranch: c.worktreeBranch ?? null,
        independent,
        overlappingWithParent,
        overlappingChildIds,
        badgeText: independent
          ? `Ready to integrate · from ${c.childTitle}`
          : overlappingWithParent
            ? `Overlaps parent · from ${c.childTitle}`
            : `Overlaps ${overlappingChildIds.length} sibling child${overlappingChildIds.length === 1 ? '' : 'ren'}`,
      });
    }

    groups.push({
      childThreadId: c.childThreadId,
      childTitle: c.childTitle,
      worktreeBranch: c.worktreeBranch ?? null,
      independentFiles,
      overlappingFiles,
      readyToIntegrate: independentFiles.length > 0 && overlappingFiles.length === 0,
      summary:
        overlappingFiles.length === 0
          ? `${plural(independentFiles.length, 'independent change')} waiting for parent integration`
          : `${independentFiles.length} independent · ${overlappingFiles.length} overlapping`,
    });
  }

  const independentFileCount = files.filter((f) => f.independent).length;
  const overlappingFileCount = files.filter((f) => !f.independent).length;
  const highlightSummary =
    independentFileCount === 0
      ? null
      : `${plural(independentFileCount, 'independent child change')} waiting for parent integration`;

  return {
    parentThreadId,
    groups,
    files,
    independentFileCount,
    overlappingFileCount,
    highlightSummary,
  };
}
