// A single conversation can appear in several split panes. A new view may
// start where the last view left off, but a pane keeps its own reading place.
// Both callers already bound their per-conversation caches to eight entries.
type Surface = 'agents' | 'threads' | 'tiled' | 'embed' | 'child';

export function conversationScope(identity: (string | null | undefined)[], el: HTMLElement | null, surface: Surface): string {
  const leaf = el?.closest<HTMLElement>('[data-pane-key]');
  const view = leaf ? 'agents' : el?.closest('.tile-slot') ? 'tiled' : surface;
  // JSON escapes line breaks inside identity fields and pane keys.
  return [JSON.stringify(identity), view, JSON.stringify(leaf?.dataset.paneKey ?? null)].join('\n');
}

export function initialPosition<P, T>(
  panes: ReadonlyMap<string, P> | undefined, scope: string, read: (pane: P) => T | null | undefined,
): T | null {
  if (!panes || scope.endsWith(':reading')) return null;
  const [owner, target] = scope.split('\n');
  const normal = (s: string) => s === 'threads' || s === 'agents' || s === 'tiled';
  if (!normal(target)) return null;
  // A user's independent reading layout takes precedence over another surface.
  const reading = panes.get(scope + ':reading');
  const alternate = reading && read(reading);
  if (alternate != null) return alternate;
  let latest: T | null = null;
  for (const [key, pane] of panes) {
    if (key.endsWith(':reading') || key === scope) continue;
    const [source, view] = key.split('\n');
    if (source !== owner || !normal(view)) continue;
    const saved = read(pane);
    if (saved !== undefined) latest = target === view ? null : saved;
  }
  return latest;
}
