import type { McpToolView } from '../../lib/api/types';

/** Search keys live as long as the tool objects in this catalog. */
export function createToolFilter() {
  const toolHayCache = new WeakMap<McpToolView, string>();
  function toolHay(t: McpToolView): string {
    let hay = toolHayCache.get(t);
    if (hay === undefined) {
      hay = `${t.name}\0${t.title ?? ''}\0${t.description ?? ''}\0${t.risk_label}`.toLowerCase();
      toolHayCache.set(t, hay);
    }
    return hay;
  }
  return (tools: McpToolView[], query: string): McpToolView[] => {
    const q = query.trim().toLowerCase();
    return q ? tools.filter((t) => toolHay(t).includes(q)) : tools;
  };
}
