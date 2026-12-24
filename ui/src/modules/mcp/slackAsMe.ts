// "As you: send without asking" — the one broad permission that lets agents
// post or react AS THE PERSON in Slack. Two places offer it (the tool's
// own pane in Access and a waiting request), with the same confirm and the same save.
import { api } from '../../lib/api/client';
import { confirmer } from '../../lib/confirm.svelte';
import type { Id, McpAutoApproveRule, SlackMeTeam } from '../../lib/api/types';
import { mcpCpExtraApi } from './cp-api';
import { asMeEverywhere } from './toolCatalog';

/** The signed-in person's connected Slack accounts. */
export const slackAccounts = (): Promise<SlackMeTeam[]> => api.get<SlackMeTeam[]>('/integrations/slack/me');

export const isReaction = (tool: string): boolean => tool.endsWith('slack_react');

export function confirmAsMe(tool: string, account: SlackMeTeam): Promise<boolean> {
  const action = isReaction(tool) ? 'react to any message' : 'message anyone';
  return confirmer.ask(
    `Any eligible agent session, in every workspace, can then ${action} as you (${account.user} in ${account.team}) without asking first. Direct messages are included, and people see it as coming from you. Otto records every call under Requests → History. To turn this off, open MCP → Access → ${tool}.`,
    {
      title: isReaction(tool) ? 'Let agents react as you without asking?' : 'Let agents send as you without asking?',
      confirmLabel: isReaction(tool) ? 'React without asking' : 'Send without asking',
      danger: true,
    },
  );
}

/** Create the rule, or turn the person's own one back on. */
export async function allowAsMe(tool: string, account: SlackMeTeam, me: Id): Promise<McpAutoApproveRule> {
  const { rules } = await mcpCpExtraApi.autoApproveRules();
  const existing = rules.find((r) => asMeEverywhere(r, tool, me, account));
  if (existing) return existing.enabled ? existing : mcpCpExtraApi.updateAutoApprove(existing.id, { enabled: true });
  return mcpCpExtraApi.createAutoApprove({
    scope: 'global', target_kind: 'tool', target: tool, slack_as_me: { team: account.team_id },
  });
}
