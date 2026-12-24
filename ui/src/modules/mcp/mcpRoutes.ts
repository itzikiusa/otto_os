// Where every #/mcp link lands (pure; unit/mcpRoutes.test.ts): three tabs, and
// the older addresses (overview, approvals, audit, activity, tools) that still
// name a part of one.
export type McpTab = 'requests' | 'access' | 'connections';

export const TABS = [
  { id: 'requests', label: 'Requests' },
  { id: 'access', label: 'Access' },
  { id: 'connections', label: 'Connections' },
] as const satisfies readonly { id: McpTab; label: string }[];

/** What to look at after "Show its calls" or a server's approvals / history. */
export type InspectionSource = { tool: string; rule: string; name: string } | { server: string };

export type McpView =
  | { tab: 'requests'; part: 'all' | 'queue' | 'history' }
  | { tab: 'access'; part: 'tools' | 'profiles' }
  | { tab: 'connections'; clients: boolean; server: string | null; rules: boolean; open: boolean };

/** `parts` is the route after "mcp"; an unknown word is the first tab. */
export function mcpView(parts: readonly (string | undefined)[]): McpView {
  const [section, id] = parts;
  switch (section) {
    case 'otto':
    case 'tools':
    case 'access':
      return { tab: 'access', part: 'tools' };
    case 'profiles':
      return { tab: 'access', part: 'profiles' };
    case 'servers': {
      const rules = id === 'rules';
      return { tab: 'connections', clients: false, server: rules || !id ? null : id, rules, open: !!id };
    }
    case 'connections':
      return { tab: 'connections', clients: true, server: null, rules: false, open: id === 'clients' };
    case 'approvals':
      return { tab: 'requests', part: 'queue' };
    case 'audit':
      return { tab: 'requests', part: 'history' };
    default:
      return { tab: 'requests', part: 'all' };
  }
}
