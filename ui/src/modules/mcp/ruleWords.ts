// An auto-approve rule in words, for its card beside the tool it affects
// (pure; unit/toolEffect.test.ts).
import { getDateTimeFormat } from '../../lib/intlCache.ts';
import type { McpAutoApproveRef, McpAutoApproveRule } from '../../lib/api/types.ts';

const DAY = getDateTimeFormat(undefined, { month: 'short', day: 'numeric' });
const DAY_YEAR = getDateTimeFormat(undefined, { month: 'short', day: 'numeric', year: 'numeric' });

/** "Dec 20", with the year once it is another one. */
export function ruleDay(iso: string, now = new Date()): string {
  const d = new Date(iso);
  if (Number.isNaN(d.getTime())) return '';
  return (d.getFullYear() === now.getFullYear() ? DAY : DAY_YEAR).format(d);
}

/** Where the rule holds: "Only in Release check" / "Everywhere". `full` (the
 *  rules list) carries the names; the catalog alone knows the ids. */
export function ruleWhere(rule: McpAutoApproveRef, full?: McpAutoApproveRule): string {
  if (rule.scope === 'session') return `Only in ${full?.session_title || `session ${(rule.session_id ?? '').slice(0, 8)}`}`;
  if (rule.scope === 'workspace') return `Only in ${full?.workspace_name || 'one workspace'}`;
  return 'Everywhere';
}

/** What it covers besides this tool, and which calls: one line each. */
export function ruleLimits(rule: McpAutoApproveRef, full?: McpAutoApproveRule): string[] {
  const out: string[] = [];
  if (rule.target_kind === 'category') out.push(`Covers eligible ${rule.target} changes, not only this tool`);
  if (rule.slack_as_me) {
    out.push(rule.slack_as_me.mine ? 'As you' : 'As another person');
    if (rule.slack_as_me.everywhere) return [...out, 'Every channel and direct message'];
  }
  if (full?.args_match) {
    for (const [key, value] of Object.entries(full.args_match)) {
      out.push(`${key === 'slack_bot_channel_id' ? 'Resolved channel' : key} = ${value}`);
    }
  } else if (rule.narrowed) out.push('Only calls that match its filter');
  return out;
}

/** "Added Dec 20. Ends with the session." */
export function ruleAge(rule: McpAutoApproveRef, full?: McpAutoApproveRule, now = new Date()): string {
  const day = full ? ruleDay(full.created_at, now) : '';
  return [day && `Added ${day}.`, rule.scope === 'session' && 'Ends with the session.'].filter(Boolean).join(' ');
}

/** The rules that cover `bare` but are switched off (the catalog lists only
 *  the ones in force). */
export function pausedRules(rules: readonly McpAutoApproveRule[], bare: string, category: string | null | undefined): McpAutoApproveRule[] {
  return rules.filter((r) => !r.enabled && (r.target_kind === 'tool' ? r.target === bare : !!category && r.target === category));
}
