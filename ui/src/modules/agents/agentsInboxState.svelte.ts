// Module-level UI state for AgentsInbox so switching away from Agents (e.g. to
// Git) and returning keeps the active filter query and fold states intact.

class AgentsInboxState {
  query = $state('');
  historyOpen = $state(false);
  telegramOpen = $state(false);
  slackOpen = $state(false);
}

export const agentsInboxState = new AgentsInboxState();
