// How the Agents list is shown, per signed-in user: its grouping, the folded
// workspaces (one fold in both the Agents and Threads lists), Hide threads and
// whether Tiles go past the current workspace.
// Pure (unit/agentsInbox.test.ts); lib/stores/agentsInboxState.svelte.ts keeps it.
import { safeJsonParseObject } from './safeJson.ts';

export const SESSION_GROUPING_LABELS = { workspace: 'Workspace', status: 'Status', none: 'None' } as const;
export type SessionGrouping = keyof typeof SESSION_GROUPING_LABELS;

export interface AgentsInboxPreferences {
  groupBy: SessionGrouping;
  collapsed: string[];
  hideThreads: boolean;
  /** Tiles hold every workspace's sessions, not only the current one's. */
  tileAllWorkspaces: boolean;
}

export function agentsInboxPrefsKey(userId: string | null | undefined): string {
  return `otto_agents_inbox:${userId ?? 'anonymous'}`;
}

export function parseAgentsInboxPreferences(raw: string | null): AgentsInboxPreferences {
  const saved = safeJsonParseObject<Record<string, unknown>>(raw, {});
  return {
    groupBy: saved.groupBy === 'status' || saved.groupBy === 'none' ? saved.groupBy : 'workspace',
    collapsed: Array.isArray(saved.collapsed) ? saved.collapsed.filter((id): id is string => typeof id === 'string') : [],
    hideThreads: saved.hideThreads === true,
    tileAllWorkspaces: saved.tileAllWorkspaces === true,
  };
}
