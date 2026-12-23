// The structured threads the Agents inbox lists (the Threads runtime store),
// loaded once per app load in their own chunk, after first paint: the list is
// read and its live feeds (and the MCP asks') started, then events and a
// reconnect's resync keep it current. A failed read is retried by the next
// caller, and an identity change (sign-out / sign-in) reads again.
import { getToken } from '../../lib/api/client';
import type { Session } from '../../lib/api/types';
import type { WaitingRequest } from '../../lib/sessionRow';

type Modules = [
  typeof import('../threads/runtime/runtimeThreads.svelte'), // ui-guards: allow — the inbox lists the Threads store's rows (one store)
  typeof import('../threads/threadNav.svelte'), // ui-guards: allow — their state, the Threads way (one derivation)
  typeof import('../threads/threadInbox.svelte'), // ui-guards: allow — the MCP asks (one store)
];

/** `settled`: the first list read has answered (either way) — the first-run coach waits for it. */
export const threadFeeds = $state({ settled: false });
// A pane and its inbox row must agree about what needs a reply. Keep
// the feed lazy so a terminal-only page doesn't have to load Threads.
let live = $state.raw<Modules[2]['inboxLive'] | null>(null);
export function ensurePendingKinds(id: string): void {
  live?.ensure(id);
}

export function pendingKinds(id: string): string[] {
  return live?.kindsOf(id) ?? [];
}

/** What a thread's row can say about itself: the request it waits on
 *  (lib/sessionRow.ts `sessionWants`), what it does and since when. */
export function threadNow(s: Session): { request: WaitingRequest | null; doing: string | null; since: number | null } {
  return {
    request: live?.requestOf(s.id) ?? null,
    doing: live?.doingOf(s.id) ?? null,
    since: live?.workingSince(s.id, s.meta as Record<string, unknown> | null) ?? null,
  };
}

let mods: Promise<Modules> | null = null;
let listedFor: string | null | undefined;
let settledFor: string | null | undefined;
let listing: Promise<void> | null = null;

export function startThreadFeeds(): Promise<Modules> {
  mods ??= Promise.all([
    import('../threads/runtime/runtimeThreads.svelte'), // ui-guards: allow — see Modules
    import('../threads/threadNav.svelte'), // ui-guards: allow — see Modules
    import('../threads/threadInbox.svelte'), // ui-guards: allow — see Modules
  ]).then((m) => {
    m[0].runtimeThreads.mount();
    live = m[2].inboxLive;
    live.mount();
    return m;
  }, (e) => {
    mods = null; // a failed chunk load is retried by the next caller
    throw e;
  });
  return mods.then((m) => {
    const token = getToken();
    if (listedFor !== token && !listing) {
      if (settledFor !== token) threadFeeds.settled = false; // another identity: not answered yet
      listing = m[0].runtimeThreads.loadAll().then(
        () => void (listedFor = token),
        () => {},
      ).finally(() => {
        listing = null;
        if (token !== getToken()) return void startThreadFeeds(); // another identity signed in meanwhile: read for it
        settledFor = token;
        threadFeeds.settled = true;
      });
    }
    return m;
  });
}
