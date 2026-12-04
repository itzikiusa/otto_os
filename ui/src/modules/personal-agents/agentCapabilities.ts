// Pure at-a-glance capability chips for a Personal Agent (E-15):
// Read-only / Directed / Autonomous · Slack-as-me · Browser · N rules.
import type { PersonalAgent, PersonalAgentAutonomy, PersonalAgentSchedule } from '../../lib/api/types';

export interface CapabilityChip {
  id: string;
  label: string;
  tone: 'neutral' | 'accent' | 'warning';
  title: string;
  tab: string;
}

export function agentCapabilityChips(
  agent: Pick<PersonalAgent, 'browser' | 'enabled'>,
  autonomy: PersonalAgentAutonomy | undefined,
  schedules: readonly PersonalAgentSchedule[],
): CapabilityChip[] {
  const chips: CapabilityChip[] = [];
  const enabledSchedules = schedules.filter((s) => s.enabled);
  const allReadOnly =
    enabledSchedules.length > 0 && enabledSchedules.every((s) => s.permission === 'read_only');

  if (autonomy?.proactive.enabled) {
    chips.push({
      id: 'mode',
      // A paused agent starts nothing on its own: say so, not its budget.
      label: agent.enabled ? `Autonomous · ${autonomy.proactive.runs_per_day}/day` : 'Autonomous · paused',
      tone: agent.enabled ? 'accent' : 'neutral',
      title: agent.enabled
        ? `Can start up to ${autonomy.proactive.runs_per_day} proactive runs per day on its standing goals`
        : 'Background work is paused with the agent; resume it to start proactive runs again',
      tab: 'autonomy',
    });
  } else if (allReadOnly) {
    chips.push({
      id: 'mode',
      label: 'Routines read-only',
      tone: 'neutral',
      title: 'Its active routines only read and report; chat and Run now can still be directed',
      tab: 'routines',
    });
  } else {
    chips.push({
      id: 'mode',
      label: 'Directed',
      tone: 'neutral',
      title: 'Runs on your routines and chat messages; asks before sensitive changes',
      tab: 'autonomy',
    });
  }

  const slackTeams = autonomy?.slack_as_me_teams?.length ?? 0;
  if (slackTeams > 0) {
    chips.push({
      id: 'slack-as-me',
      label: slackTeams === 1 ? 'Slack-as-me' : `Slack-as-me (${slackTeams})`,
      tone: 'warning',
      title: `Can read and act as you in ${slackTeams} Slack ${slackTeams === 1 ? 'workspace' : 'workspaces'}`,
      tab: 'autonomy',
    });
  }

  if (agent.browser) {
    chips.push({
      id: 'browser',
      label: 'Browser',
      tone: 'neutral',
      title: 'Browser automation is enabled for this agent',
      tab: 'about',
    });
  }

  const ruleCount = autonomy?.rules.length ?? 0;
  if (ruleCount > 0) {
    chips.push({
      id: 'rules',
      label: `${ruleCount} ${ruleCount === 1 ? 'rule' : 'rules'}`,
      tone: 'neutral',
      title: `${ruleCount} standing ${ruleCount === 1 ? 'rule governs' : 'rules govern'} this agent’s actions`,
      tab: 'autonomy',
    });
  }

  return chips;
}
