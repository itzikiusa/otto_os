import type { Session } from '../../lib/api/types';
import { ws } from '../../lib/stores/workspace.svelte';
import { asThreadSession, runtimeThreads } from './runtime/runtimeThreads.svelte';
import { threadAncestors } from './threadOrigins';
import { threadsChrome } from './threadsChrome.svelte';
import { threads } from './threadsStore.svelte';

export const THREAD_FOLDS = Symbol('thread folds');

export interface ThreadFolds {
  isFolded(id: string): boolean;
  toggleFamily(id: string): void;
  holdsFocus(id: string): boolean;
}

export function knownThread(id: string): Session | undefined {
  const runtime = runtimeThreads.get(id);
  return runtime ? asThreadSession(runtime) : ws.getAnySession(id) ?? ws.archivedSessions.find((s) => s.id === id);
}

export function threadSidebarFilters(): string {
  return JSON.stringify([threads.sidebarSearch, threads.projectFilters, threadsChrome.onlyNeedsYou, threadsChrome.onlyWorking]);
}

/** A navigation intent opens every ancestor, even if the person folded it
 *  before. Rows and sidebar groups consume the intent once they mount. */
export function revealThread(id: string): void {
  for (const parent of threadAncestors(id, knownThread)) {
    if (threads.foldedFamilies[parent] !== false) threads.setFoldedFamily(parent, false);
  }
  threadsChrome.threadReveal = { id, filters: threadSidebarFilters() };
}
