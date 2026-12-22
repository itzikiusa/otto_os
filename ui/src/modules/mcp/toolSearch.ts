// The search over one server's tools: name, title, description and risk label.
import type { McpToolView } from '../../lib/api/types';

const hayCache = new WeakMap<McpToolView, string>();
function toolHay(t: McpToolView): string {
  let hay = hayCache.get(t);
  if (hay === undefined) {
    hay = `${t.name}\0${t.title ?? ''}\0${t.description ?? ''}\0${t.risk_label}`.toLowerCase();
    hayCache.set(t, hay);
  }
  return hay;
}

/** The tools `query` matches; the same array when it is blank. */
export function searchTools(tools: McpToolView[], query: string): McpToolView[] {
  const q = query.trim().toLowerCase();
  return q ? tools.filter((t) => toolHay(t).includes(q)) : tools;
}
