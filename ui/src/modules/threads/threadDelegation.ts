import type { Session } from '../../lib/api/types';
import { harnessLabel } from '../../lib/providers';
import { threadParentId } from './threadOrigins';

export const nativeTaskKind = {
  kind: 'internal',
  sidebarLabel: 'Subagent',
  label: 'Internal · Subagent',
  title: 'Internal subagent',
} as const;

export function externalSessionKind(provider: string, parentProvider?: string) {
  const name = harnessLabel(provider);
  return {
    kind: 'external' as const,
    sidebarLabel: provider === parentProvider ? 'Session' : name,
    label: `External · ${name}`,
    title: `External ${name} session`,
  };
}

/** Index direct children independently of the sidebar's folds and filters. */
export function indexDelegatedSessions(sessions: readonly Session[]): Map<string, Session[]> {
  const children = new Map<string, Session[]>();
  for (const session of new Map(sessions.map((s) => [s.id, s])).values()) {
    const parent = threadParentId(session);
    if (!parent) continue;
    const rows = children.get(parent);
    if (rows) rows.push(session);
    else children.set(parent, [session]);
  }
  return children;
}

/** Walk descendants in parent order. Flow workers already have one roster
 *  in the flow monitor. Historical links can contain a cycle after imports. */
export function delegatedTree(groups: ReadonlyMap<string, Session[]>, root: string): Array<{ child: Session; via?: string }> {
  const seen = new Set([root]);
  const out: Array<{ child: Session; via?: string }> = [];
  const pending: Array<{ child: Session; via?: string }> = (groups.get(root) ?? []).map((child) => ({ child })).reverse();
  while (pending.length) {
    const entry = pending.pop()!;
    const { child } = entry;
    if (seen.has(child.id) || child.meta?.source === 'thread_flow') continue;
    seen.add(child.id);
    out.push(entry);
    const descendants = groups.get(child.id);
    if (!descendants) continue;
    for (let i = descendants.length - 1; i >= 0; i--) pending.push({ child: descendants[i], via: child.title });
  }
  return out;
}
