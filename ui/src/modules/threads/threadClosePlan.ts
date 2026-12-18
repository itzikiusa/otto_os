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

export type CloseChoice = 'this' | 'all';

/** The dialog for closing a thread with `n` open children (n ≥ 1). */
export function closeWithChildrenDialog(title: string, n: number): {
  title: string;
  message: string;
  options: { label: string; value: CloseChoice; kind: 'normal' | 'danger' }[];
} {
  const kids = n === 1 ? '1 thread opened from it keeps running.' : `${n} threads opened from it keep running.`;
  return {
    title: 'Close thread?',
    message: `This stops the agent of “${title}” and moves it to History, where you can reopen it. ${kids}`,
    options: [
      { label: 'Close only this', value: 'this', kind: 'normal' },
      { label: `Close all ${n + 1}`, value: 'all', kind: 'danger' },
    ],
  };
}
