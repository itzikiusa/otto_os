/** A broadcast has exactly one workspace, including the hidden scratch one.
 * Missing sessions and mixed scopes must never silently reduce the recipients. */
export function broadcastScope(ids: string[], sessions: { id: string; workspace_id: string }[]): string | null {
  if (!ids.length) return null;
  const byId = new Map<string, string>();
  for (const s of sessions) byId.set(s.id, s.workspace_id);
  const first = byId.get(ids[0]);
  if (!first) return null;
  for (let i = 1; i < ids.length; i++) {
    if (byId.get(ids[i]) !== first) return null;
  }
  return first;
}

export interface FilterableItem { session_id?: string; id: string; repo?: string; cost_usd?: number }
export interface FilterableSession { id: string; provider: string; cwd: string }

export function matchesSavedView(item: FilterableItem, filter: Record<string, unknown>, sessions: FilterableSession[]): boolean {
  const session = sessions.find((s) => s.id === (item.session_id ?? item.id));
  if (typeof filter.provider === 'string' && filter.provider && session?.provider !== filter.provider) return false;
  if (typeof filter.repo === 'string' && filter.repo && (item.repo ?? session?.cwd) !== filter.repo) return false;
  return typeof filter.min_cost_usd !== 'number' || (item.cost_usd ?? 0) >= filter.min_cost_usd;
}
