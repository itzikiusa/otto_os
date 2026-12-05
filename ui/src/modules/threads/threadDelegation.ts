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
