// Keep the full catalog and MCP controls out of the startup bundle.
import type { UiCommandFrame } from '../lib/api/types';
import { focusDestination } from '../lib/uiCommands/frames';
import { BUILTIN_PAGES } from '../lib/sidebar';
import { sidePane } from '../lib/stores/sidePane.svelte';
import { announcePreFocusIntentBeforeDispatch, clearPreFocusIntent, isNavigationSuspendedBySelection } from '../modules/mcp/agentUiShellMount';
export { mountGlobalAgentUiSafety } from '../modules/mcp/agentUiShellMount';

// Matches the daemon's Risk::Read exception. Pinned to the contract in uiCommands.test.ts.
const reads = new Set([
  'state',
  'db_list_connections',
  'db_run_query',
  'db_get_result',
  'db_page',
  'db_explain',
  'api_state',
  'api_get_response',
  'git_list_repos',
  'git_status',
  'git_diff',
  'git_fetch',
  'browser_state',
  'browser_get_page',
  'browser_summarize',
  'k8s_list_clusters',
  'k8s_list_resources',
  'k8s_describe',
  'k8s_logs',
  'aws_list_accounts',
  'aws_s3_browse',
  'aws_s3_preview',
  'aws_sqs_list_queues',
  'aws_ec2_list',
  'brokers_list_clusters',
  'brokers_list_topics',
  'brokers_list_groups',
  'brokers_peek',
  'vault_list',
  'vault_search',
  'wf_list',
  'wf_list_runs',
  'sched_list',
  'sched_show_runs',
  'pa_list',
  'home_state',
  'loops_list',
  'ide_debug_inspect',
  'ide_debug_db',
]);

export function suspended(command: string, pane: string): boolean {
  if (reads.has(command)) return false;
  const active = document.activeElement;
  if ((active instanceof HTMLInputElement || active instanceof HTMLTextAreaElement) &&
      active.selectionStart !== null && active.selectionEnd !== active.selectionStart) return true;
  return isNavigationSuspendedBySelection(true, pane);
}

export function disclose(frame: UiCommandFrame): (() => void) | undefined {
  const args = focusDestination(frame.command, frame.args, (m) => BUILTIN_PAGES.has(m), sidePane.visible);
  if (!args) return;
  const intent = announcePreFocusIntentBeforeDispatch({
    intentId: frame.id,
    sessionId: frame.session_id,
    agentName: frame.agent.title || frame.agent.provider,
    toolName: 'otto.ui_' + frame.command,
    args,
  });
  return () => clearPreFocusIntent(intent.intent_id);
}
