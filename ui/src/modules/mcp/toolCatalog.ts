// The Tools view's rows (pure; unit/mcpHome.test.ts): the Otto tool catalog
// collapsed to one row per category ("Git · 5 of 10 on"), the tools of the
// open categories under it, a search that opens every category it matches,
// and each tool's state in words. One flat list, so the view can window it.
import { personalSlackTool, slackBotTool } from '../../lib/mcpApprovals.ts';

export interface CatalogTool {
  name: string;
  description: string;
  category?: string | null;
  enabled: boolean;
  mutating: boolean;
  approval_exempt?: boolean;
  person_only?: boolean;
  auto_approved_by?: { scope: string; narrowed?: boolean }[];
}

export type CatalogRow<T extends CatalogTool> =
  | { kind: 'cat'; key: string; cat: string; on: number; total: number; open: boolean; tools: T[]; subset: readonly T[]; subsetOn: number }
  | { kind: 'tool'; key: string; cat: string; tool: T };

/** Categories in catalog order with every tool of each (unfiltered). */
export function byCategory<T extends CatalogTool>(tools: readonly T[]): { cat: string; tools: T[] }[] {
  const order: string[] = [];
  const map = new Map<string, T[]>();
  for (const t of tools) {
    const cat = t.category || 'Other';
    if (!map.has(cat)) {
      map.set(cat, []);
      order.push(cat);
    }
    map.get(cat)!.push(t);
  }
  return order.map((cat) => ({ cat, tools: map.get(cat)! }));
}

/** A bulk action and the visible catalog must match exactly the same rows. */
export function matchingTools<T extends CatalogTool>(tools: readonly T[], query: string): readonly T[] {
  const q = query.trim().toLowerCase();
  return q ? tools.filter(t => `${t.name} ${t.description}`.toLowerCase().includes(q)) : tools;
}

export function catalogRows<T extends CatalogTool>(tools: readonly T[], open: ReadonlySet<string>, query: string): CatalogRow<T>[] {
  const q = query.trim().toLowerCase();
  const rows: CatalogRow<T>[] = [];
  for (const g of byCategory(tools)) {
    const shown = matchingTools(g.tools, q);
    if (shown.length === 0) continue;
    const isOpen = !!q || open.has(g.cat);
    let on = 0;
    for (const t of g.tools) if (t.enabled) on += 1;
    let subsetOn = 0;
    if (shown === g.tools) subsetOn = on;
    else for (const t of shown) if (t.enabled) subsetOn += 1;
    rows.push({ kind: 'cat', key: `cat:${g.cat}`, cat: g.cat, on, total: g.tools.length, open: isOpen, tools: g.tools, subset: shown, subsetOn });
    if (isOpen) for (const t of shown) rows.push({ kind: 'tool', key: `tool:${t.name}`, cat: g.cat, tool: t });
  }
  return rows;
}

// The workflow editor accepts an explicit per-tool rule even if ordinary
// approvals are off. Its graph save still needs a decision in that case.
export const toolApprovalApplies = (name: string, approvalsOn: boolean) =>
  approvalsOn || name === 'otto.update_workflow';

/** Rules are listed across all scopes. A grant on a single thread, workspace
 *  or argument set must never read like a global exemption. */
export function toolState(t: CatalogTool, approvalsOn: boolean): string {
  if (!t.enabled) return 'Off';
  if (!t.mutating) return 'Allowed';
  if (t.person_only || personalSlackTool(t.name)) return 'Asks first';
  const rules = t.auto_approved_by ?? [];
  const bot = slackBotTool(t.name);
  if (!toolApprovalApplies(t.name, approvalsOn) || t.approval_exempt || rules.some((r) => r.scope === 'global' && !r.narrowed)) {
    return bot ? 'Bot auto-approved' : 'Runs without asking';
  }
  if (rules.length) return bot ? 'Scoped Slack rules' : 'Scoped rules';
  return 'Asks first';
}

/** An incomplete filter must block the save, never become a broader rule.
 *  Split on the first equals sign so a value such as a URL stays intact. */
export function parseRuleFilter(input: string): Record<string, string> | null | undefined {
  if (!input.trim()) return undefined;
  const pairs = new Map<string, string>();
  for (const item of input.split(',')) {
    const sep = item.indexOf('=');
    const key = item.slice(0, sep).trim();
    const value = item.slice(sep + 1).trim();
    if (sep < 1 || !key || !value || pairs.has(key)) return null;
    pairs.set(key, value);
  }
  return Object.fromEntries(pairs);
}

/** The description's first sentence (the rest is behind Details). */
export function firstSentence(text: string | null | undefined): string {
  const s = (text ?? '').trim();
  const m = s.match(/^[\s\S]*?[.!?](?=\s|$)/);
  const first = (m ? m[0] : s).split('\n')[0];
  return first.length > 160 ? `${first.slice(0, 157)}…` : first;
}
