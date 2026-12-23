// A waiting request in words (pure; unit/toolEffect.test.ts): what a person
// decides on, before the ids and the raw arguments.
import type { McpApproval } from '../../lib/api/types.ts';
import { toolTitle } from './toolEffect.ts';

/** The daemon's own title when it says something ("Post as you in Slack to
 *  #daily", a question). A title that only names the tool ("otto MCP server →
 *  otto.create_pr") becomes "Create pull request", or "Run delete_repo on github". */
export function requestHeading(a: Pick<McpApproval, 'kind' | 'tool' | 'title' | 'server_id' | 'server_name'>): string {
  if (a.kind === 'human_ask' || !a.tool || (a.title && !a.title.includes(a.tool))) return a.title;
  return a.server_id ? `Run ${a.tool} on ${a.server_name ?? 'a server'}` : toolTitle(a.tool);
}
