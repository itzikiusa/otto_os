// What closing a thread asks (runtime/runtimeMenu.ts): a thread with open
// child threads (`meta.child_of`, docs/features/threads-structured-runtime.md
// "Threads inside a thread") says they keep running and offers to close them
// too. Import-free, unit-tested in unit/threadsStage.test.ts.

interface ThreadRow {
  id: string;
  status: string;
  meta?: Record<string, unknown> | null;
}

const parentOf = (r: ThreadRow): string | null => {
  const root = r.meta?.root_session_id;
  if (r.meta?.source === 'thread_flow' && typeof root === 'string' && root && root !== r.id) return root;
  const c = r.meta?.child_of as { id?: unknown } | undefined;
  return c && typeof c.id === 'string' ? c.id : null;
};

/** The open (not closed) threads opened from `id`, their own children
 *  included, each once, nearest first. */
export function openDescendants<R extends ThreadRow>(rows: readonly R[], id: string): R[] {
  const childrenByParent = new Map<string, R[]>();
  for (let i = 0; i < rows.length; i++) {
    const r = rows[i];
    const p = parentOf(r);
    if (!p) continue;
    let list = childrenByParent.get(p);
    if (!list) {
      list = [];
      childrenByParent.set(p, list);
    }
    list.push(r);
  }
  const out: R[] = [];
  const seen = new Set([id]);
  let frontier = [id];
  while (frontier.length) {
    const next: string[] = [];
    for (let i = 0; i < frontier.length; i++) {
      const kids = childrenByParent.get(frontier[i]);
      if (!kids) continue;
      for (let j = 0; j < kids.length; j++) {
        const r = kids[j];
        if (seen.has(r.id)) continue;
        seen.add(r.id);
        next.push(r.id);
        if (r.status !== 'closed') out.push(r);
      }
    }
    frontier = next;
  }
  return out;
}

function countLabel(n: number, singular: string, pluralWord: string): string {
  return n === 1 ? `1 ${singular}` : `${n} ${pluralWord}`;
}

export type CloseChoice = 'this' | 'all';

export interface CloseChildEffectRow {
  id: string;
  title: string;
  status: string;
  liveAgent: boolean;
  pendingApprovals: number;
  dirtyWorktree: boolean;
  effectIfCloseParentOnly: string;
  effectIfCloseAll: string;
}

export interface CloseParentImpactPreview {
  parentId: string;
  parentTitle: string;
  descendants: CloseChildEffectRow[];
  liveAgentCount: number;
  pendingApprovalCount: number;
  dirtyWorktreeCount: number;
  summaryCloseOnlyThis: string;
  summaryCloseAll: string;
}

/** OT-03.24: Preview the concrete effects of closing a parent thread on every
 *  live/open descendant (running agents, pending approvals, dirty worktrees),
 *  comparing "Close only this" vs "Close all" without affecting sibling parents. */
export function previewCloseParentEffects<
  R extends ThreadRow & {
    title?: string;
    pending_approvals?: number;
    dirty_worktree?: boolean;
  },
>(rows: readonly R[], parentId: string, parentTitle: string): CloseParentImpactPreview {
  const openKids = openDescendants(rows, parentId);
  let liveAgentCount = 0;
  let pendingApprovalCount = 0;
  let dirtyWorktreeCount = 0;

  const descendants: CloseChildEffectRow[] = openKids.map((kid) => {
    const liveAgent =
      kid.status === 'working' ||
      kid.status === 'running' ||
      kid.status === 'starting' ||
      kid.status === 'awaiting_permission';
    const pendingApprovals =
      typeof kid.pending_approvals === 'number' && kid.pending_approvals > 0
        ? kid.pending_approvals
        : kid.status === 'awaiting_permission'
          ? 1
          : 0;
    const dirtyWorktree =
      kid.dirty_worktree === true || Boolean((kid.meta as Record<string, unknown> | undefined)?.dirty_worktree);

    if (liveAgent) liveAgentCount++;
    pendingApprovalCount += pendingApprovals;
    if (dirtyWorktree) dirtyWorktreeCount++;

    const title = kid.title?.trim() || kid.id;
    const effectIfCloseParentOnly = liveAgent
      ? pendingApprovals > 0
        ? 'Keeps waiting for approval as an independent thread'
        : 'Keeps running detached from parent'
      : 'Stays open as an independent thread';
    const effectIfCloseAll = [
      liveAgent ? 'Agent will be stopped' : 'Moved to History',
      pendingApprovals > 0 ? `${countLabel(pendingApprovals, 'pending approval', 'pending approvals')} canceled` : null,
      dirtyWorktree ? 'uncommitted worktree changes kept on disk' : null,
    ]
      .filter(Boolean)
      .join(' · ');

    return {
      id: kid.id,
      title,
      status: kid.status,
      liveAgent,
      pendingApprovals,
      dirtyWorktree,
      effectIfCloseParentOnly,
      effectIfCloseAll,
    };
  });

  const n = descendants.length;
  const summaryCloseOnlyThis =
    n === 0
      ? `Closes “${parentTitle}” with no open child threads affected.`
      : `Stops “${parentTitle}”; ${countLabel(n, 'open child thread', 'open child threads')} (${liveAgentCount} active) continue running detached.`;
  const summaryCloseAll =
    n === 0
      ? `Closes “${parentTitle}”.`
      : `Stops “${parentTitle}” and ${countLabel(n, 'child thread', 'child threads')}${pendingApprovalCount > 0 ? `, canceling ${countLabel(pendingApprovalCount, 'pending approval', 'pending approvals')}` : ''}${dirtyWorktreeCount > 0 ? ` (${countLabel(dirtyWorktreeCount, 'dirty worktree', 'dirty worktrees')} preserved on disk)` : ''}.`;

  return {
    parentId,
    parentTitle,
    descendants,
    liveAgentCount,
    pendingApprovalCount,
    dirtyWorktreeCount,
    summaryCloseOnlyThis,
    summaryCloseAll,
  };
}

/** The dialog for closing a thread with `n` open children (n ≥ 1). */
export function closeWithChildrenDialog(
  title: string,
  n: number,
  preview?: CloseParentImpactPreview | null,
): {
  title: string;
  message: string;
  options: { label: string; value: CloseChoice; kind: 'normal' | 'danger' }[];
} {
  const kids = n === 1 ? '1 thread opened from it keeps running.' : `${n} threads opened from it keep running.`;
  const impactNote =
    preview && (preview.liveAgentCount > 0 || preview.pendingApprovalCount > 0 || preview.dirtyWorktreeCount > 0)
      ? ` ${preview.summaryCloseOnlyThis} ${preview.summaryCloseAll}`
      : '';
  return {
    title: 'Close thread?',
    message: `This stops the agent of “${title}” and moves it to History, where you can reopen it. ${kids}${impactNote}`,
    options: [
      { label: 'Close only this', value: 'this', kind: 'normal' },
      { label: `Close all ${n + 1}`, value: 'all', kind: 'danger' },
    ],
  };
}
