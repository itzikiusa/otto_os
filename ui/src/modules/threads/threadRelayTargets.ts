import type { Session } from '../../lib/api/types';
import { ws } from '../../lib/stores/workspace.svelte';
import { runtimeThreads } from './runtime/runtimeThreads.svelte';
import { threadOrigin } from './threadOrigins';
import { isThreadSession } from './threadsHelpers';

/** Live threads a relay from `fromId` can reach: terminal threads and the
 *  person's own runtime threads (not agent runs or other modules' helpers). */
export function relayTargets(fromId: string | null): Session[] {
  return [
    ...ws.sessions.filter((s) => !s.archived && isThreadSession(s)),
    ...runtimeThreads.rows().filter((s) => threadOrigin(s) === 'main'),
  ].filter((s) => s.id !== fromId);
}
