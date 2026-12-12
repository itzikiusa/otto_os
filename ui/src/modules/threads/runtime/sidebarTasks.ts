import type { BackgroundTask, TurnItem } from '../../../lib/api/types';
import { withSwarm } from './swarmTasks';
import { nativeTaskRows, type NativeTaskStatus } from './nativeTaskRows';
import { swarmRoster } from './swarmRoster.svelte';

export { loadSwarmRoster } from './swarmRoster.svelte';

const words: Record<NativeTaskStatus, string> = { queued: 'Queued', running: 'Working', 'needs-you': 'Needs you', done: 'Done', failed: 'Failed', stopped: 'Stopped' };
const itemByTaskBySession = new Map<string, Map<string, string>>();

function sessionItemByTask(sessionId: string): Map<string, string> {
  let map = itemByTaskBySession.get(sessionId);
  if (!map) {
    if (itemByTaskBySession.size >= 256) {
      const oldest = itemByTaskBySession.keys().next().value;
      if (oldest) itemByTaskBySession.delete(oldest);
    }
    map = new Map<string, string>();
    itemByTaskBySession.set(sessionId, map);
  }
  return map;
}

function rows(items: readonly TurnItem[], background: readonly BackgroundTask[], sessionId: string, agyId?: string) {
  const links = sessionItemByTask(sessionId);
  const tasks = nativeTaskRows(items, background, links);
  while (links.size > 512) links.delete(links.keys().next().value!);
  if (!agyId) return tasks;
  const board = withSwarm({ running: [], finished: [] }, swarmRoster(agyId), items);
  const members = [...board.running, ...board.finished];
  if (!members.length) return tasks;
  // A roster is authoritative for a board-only member's status.
  const boardIds = new Set(members.map((m) => m.id));
  return [...tasks.filter((t) => !boardIds.has(t.id)), ...members];
}

export function sidebarTasks(items: readonly TurnItem[], background: readonly BackgroundTask[], sessionId: string, agyId?: string) {
  return rows(items, background, sessionId, agyId).map((task) => ({ ...task, word: words[task.status] }));
}
