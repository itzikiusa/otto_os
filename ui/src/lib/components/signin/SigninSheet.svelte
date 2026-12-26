<script lang="ts">
  // One sign-in, over the page that needs it: the status card, and the page
  // itself (the live view) when only the person can go on. Closing it does not
  // stop the run; the notification and Settings > Sign-ins still show it.
  import { onMount, untrack } from 'svelte';
  import type { BrowserTab } from '../../api/types';
  import type { Component } from 'svelte';
  import type { LazyComponent } from '../../lazy-component.svelte';
  import { toasts } from '../../toast.svelte';
  import { isRunning } from '../../signinModel';
  import type { SigninSheetRequest } from '../../stores/signinRequests.svelte';
  import { followSignins, signins } from '../../stores/signins.svelte';
  import LazyMount from '../LazyMount.svelte';
  import LoadState from '../LoadState.svelte';
  import Modal from '../Modal.svelte';
  import SigninCard from './SigninCard.svelte';

  interface Props {
    request: SigninSheetRequest;
    /** The Browser's live view of one page (`{ tab }`). */
    liveView: LazyComponent<Component<any>>;
    onclose: () => void;
  }
  let { request, liveView, onclose }: Props = $props();
  const init = untrack(() => request);

  followSignins();
  const signin = $derived(signins.get(init.id));
  let showPage = $state(init.page);
  const pageId = $derived(showPage ? (signin?.page_id ?? null) : null);
  // The live view reads the page's own address; Otto never sends it one.
  const tab = $derived<BrowserTab | null>(
    pageId && signin ? { id: pageId, workspace_id: signin.credential?.workspace_id ?? '', url: '', title: signin.name, mode: 'live', created_at: signin.created_at } : null,
  );

  onMount(() => {
    void (async () => {
      await signins.ensure();
      const s = signins.get(init.id);
      if (s && init.start && !isRunning(s)) await signins.start(s.id);
    })();
  });

  // Signed in while the sheet was open: say so, repeat what asked for it, close.
  let before = signins.get(init.id)?.state;
  $effect(() => {
    const now = signin?.state;
    if (now === before) return;
    const arrived = now === 'signed_in' && before !== undefined;
    before = now;
    if (!arrived) return;
    untrack(() => {
      toasts.success('Signed in', signin?.name);
      init.onsignedin?.();
      onclose();
    });
  });
</script>

<Modal title={signin ? `Sign in to ${signin.name}` : 'Sign in'} width={tab ? 980 : 440} {onclose}>
  <div class="sheet" data-testid="signin-sheet">
    <LoadState
      what="the sign-in"
      variant="compact"
      loading={!signin && signins.loading}
      error={signin ? '' : signins.error || (signins.loaded ? 'It no longer exists.' : '')}
      empty={!signin}
      onretry={() => void signins.load()}
    >
      {#if signin}
        <SigninCard {signin} pageOpen={!!tab} onpage={() => (showPage = true)} />
        {#if tab}
          <div class="page" data-testid="signin-page">
            <LazyMount lazy={liveView} what="the page" props={{ tab }} />
          </div>
          <p class="note">Otto only watches while you use this page. It keeps the session once you are in.</p>
        {/if}
      {/if}
    </LoadState>
  </div>
  {#snippet footer()}
    <span class="spacer"></span>
    <button type="button" class="btn" onclick={onclose}>{signin && isRunning(signin) ? 'Hide' : 'Close'}</button>
  {/snippet}
</Modal>

<style>
  .sheet {
    display: flex;
    flex-direction: column;
    gap: var(--sp-5);
    min-inline-size: 0;
  }
  .page {
    display: flex;
    flex-direction: column;
    block-size: min(620px, 56vh);
    min-block-size: 260px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    overflow: hidden;
  }
  .page > :global(*) {
    flex: 1;
    min-block-size: 0;
  }
  .note {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .spacer {
    flex: 1;
  }
</style>
