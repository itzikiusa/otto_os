// Files other people and programs put on the host: sftp has no push, so the
// folder on screen is read again slowly while its page shows.
import { sftp } from '../../lib/stores/sftp.svelte';
import { holdScroll } from '../../lib/scrollAnchor';
import { pagePollWhileVisible } from '../../lib/pagePoll.svelte';
import { usePageActive } from '../../lib/pageActive.svelte';

/** A listing is one more command over SSH to somebody's host. */
const SFTP_REFRESH_MS = 45_000;

/** Call during init. `idle`: nothing is open or running on top of the list. */
export function followFolder(connId: () => string, idle: () => boolean, list: () => HTMLElement | null): void {
  const showing = usePageActive();
  $effect(() => {
    const id = connId();
    const p = pagePollWhileVisible(
      () => (idle() ? sftp.refreshQuietly(id, (swap) => holdScroll(list(), '.sftp-row.entry', swap)) : true),
      { ms: SFTP_REFRESH_MS, immediate: false },
      showing,
    );
    return () => p.stop();
  });
}
