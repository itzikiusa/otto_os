// The open Athena view keeps up with queries run elsewhere (the console, a
// teammate, an agent) and with new databases and tables. Listing calls only:
// no query is ever started by a timer. The query being run has its own poll.
import { untrack } from 'svelte';
import { usePageActive } from '../../lib/pageActive.svelte';
import { pagePollWhileVisible } from '../../lib/pagePoll.svelte';

const HISTORY_MS = 45_000;
const CATALOG_MS = 5 * 60_000;

/** Call during component init. */
export function followAthena(o: {
  historyShown: () => boolean;
  history: () => Promise<boolean>;
  catalog: () => Promise<boolean>;
}): void {
  const active = usePageActive();
  $effect(() => {
    const pollers = untrack(() => [
      pagePollWhileVisible(o.history, { ms: HISTORY_MS, immediate: false }, () => active() && o.historyShown()),
      pagePollWhileVisible(o.catalog, { ms: CATALOG_MS, immediate: false, maxBackoff: 2 }, active),
    ]);
    return () => pollers.forEach((p) => p.stop());
  });
}
