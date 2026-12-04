<script lang="ts">
  // Toolbar toggle for the live session's opt-in SPA Fetch/XHR mutation guard.
  // Sends `{ type: "set_guard", guard_spa_mutations }` over the active live WS.
  // The pressed state is the SERVER's flag only: a request waits (button busy)
  // for the broadcast `state` that confirms it; a refusal broadcasts nothing,
  // so an unconfirmed request is dropped after a few seconds.
  import { announce } from '../../../lib/announce.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import type { BrowserLiveSession } from '../../../lib/api/types';
  import { toasts } from '../../../lib/toast.svelte';
  import { readSpaGuardFlag } from './spaGuard';

  interface Props {
    tabId: string;
    session: BrowserLiveSession | null | undefined;
    disabled?: boolean;
    onsetguard: (enabled: boolean) => boolean;
  }
  let { tabId, session, disabled = false, onsetguard }: Props = $props();

  const CONFIRM_MS = 4000;
  /** The value asked for and not yet confirmed by the server. */
  let pending = $state<boolean | null>(null);
  let timer: ReturnType<typeof setTimeout> | undefined;
  const serverFlag = $derived(readSpaGuardFlag(session));
  const enabled = $derived(serverFlag ?? false);

  function settle(): void {
    clearTimeout(timer);
    pending = null;
  }

  // A tab switch or a lost connection forgets an unconfirmed request.
  $effect(() => {
    void tabId;
    void disabled;
    settle();
  });
  $effect(() => () => clearTimeout(timer));
  // The server's confirmation.
  $effect(() => {
    if (pending === null || serverFlag !== pending) return;
    announce(pending ? 'SPA mutation guard on. Agent Fetch/XHR writes pause for your approval.' : 'SPA mutation guard off. Only form submissions are held for approval.');
    settle();
  });

  function toggle(): void {
    if (disabled || serverFlag === null || pending !== null) return;
    const next = !serverFlag;
    if (!onsetguard(next)) {
      toasts.info('Live session reconnecting', 'Wait for the live browser connection, then try again.');
      return;
    }
    pending = next;
    timer = setTimeout(() => {
      settle();
      toasts.warn('SPA mutation guard unchanged', 'The live session didn’t apply it. You may need to be the one driving this page.');
    }, CONFIRM_MS);
  }
</script>

<button
  type="button"
  class="icon-btn tool"
  class:active={enabled}
  disabled={disabled || serverFlag === null}
  aria-busy={pending !== null}
  onclick={toggle}
  aria-label="Guard SPA mutations"
  aria-pressed={enabled}
  title={enabled
    ? 'SPA mutation guard on — holds agent Fetch/XHR writes for approval'
    : 'Guard SPA mutations — intercept agent Fetch/XHR writes for approval'}
  data-testid="live-spa-guard-toggle"
>
  <Icon name="shield" size={14} />
</button>
