// The one-click auto-approve rules (everywhere, for one tool or one category)
// behind the tool's pane and the category's ⋯: the confirms and the save.
import { confirmer } from '../../lib/confirm.svelte';
import { toastError } from '../../lib/toastError';
import type { McpAutoApproveRef, McpOttoToolInfo } from '../../lib/api/types';
import { mcpCpExtraApi } from './cp-api';

export const globalToolRule = (t: McpOttoToolInfo): McpAutoApproveRef | undefined =>
  t.auto_approved_by?.find((r) => r.scope === 'global' && r.target_kind === 'tool' && !r.narrowed);

export function globalCategoryRule(cat: string, list: readonly McpOttoToolInfo[]): McpAutoApproveRef | undefined {
  for (const t of list) {
    const rule = t.auto_approved_by?.find((r) => r.scope === 'global' && r.target_kind === 'category' && r.target === cat);
    if (rule) return rule;
  }
  return undefined;
}

async function confirmAuto(what: string, irreversible: boolean): Promise<boolean> {
  const first = await confirmer.ask(
    `Auto-approve ${what} in all workspaces? Agents and external clients can run matching calls without asking. Sensitive actions still require approval. Every call is audited.`,
    { title: 'Auto-approve', confirmLabel: 'Auto-approve', danger: true },
  );
  if (!first || !irreversible) return first;
  return confirmer.ask(`${what} is IRREVERSIBLE — nobody can undo it from Otto once it runs. Run it without asking in all workspaces anyway?`, {
    title: 'Irreversible tool',
    confirmLabel: 'Run without asking',
    danger: true,
  });
}

export interface GlobalRuleChange {
  kind: 'tool' | 'category';
  target: string;
  /** The rule in force, removed when `on` is false. */
  rule: McpAutoApproveRef | undefined;
  on: boolean;
  /** What the confirm names ("otto.create_pr", "eligible Git writes"). */
  what: string;
  irreversible: boolean;
}

/** Resolves true once saved; false when cancelled or failed (a toast says why),
 *  so a one-way checkbox can go back. */
export async function saveGlobalRule(change: GlobalRuleChange, reload: () => Promise<void>): Promise<boolean> {
  if (change.on && !(await confirmAuto(change.what, change.irreversible))) return false;
  try {
    if (change.on) {
      await mcpCpExtraApi.createAutoApprove({
        scope: 'global', target_kind: change.kind, target: change.target,
        allow_irreversible: change.irreversible ? true : undefined,
      });
    } else if (change.rule) await mcpCpExtraApi.deleteAutoApprove(change.rule.id);
    await reload();
    return true;
  } catch (e) {
    toastError('Couldn’t update the setting', e);
    return false;
  }
}
