<script lang="ts">
  // The way out of "Signed out of “X”": beside an error that carries that
  // sentence it offers Sign in, and repeats the failed read once the person is
  // in. Someone else's sign-in can only be renewed by its owner: say that.
  import { announceShown } from '../../announce.svelte';
  import { signedOut } from '../../signedOut';
  import { signins } from '../../stores/signins.svelte';
  import { toastError } from '../../toastError';

  interface Props {
    /** The error on screen. Renders nothing when it is about something else. */
    error: string | null | undefined;
    /** Read again after signing in. */
    onsignedin?: () => void;
    small?: boolean;
  }
  let { error, onsignedin, small = false }: Props = $props();

  const OWNER_ONLY = 'Only the person who added this sign-in can sign in.';
  const out = $derived(signedOut(error));
  const ref = $derived(out?.ref);
  let looking = $state(false);
  let notYours = $state(false);
  $effect(() => {
    void ref;
    notYours = false;
  });

  async function go(): Promise<void> {
    if (!out || looking) return;
    looking = true;
    try {
      notYours = !(await signins.openFor(out, onsignedin));
    } catch (e) {
      toastError('Couldn’t open the sign-in', e);
    } finally {
      looking = false;
    }
  }
</script>

{#if out}
  {#if notYours}
    <span class="note" use:announceShown={{ text: OWNER_ONLY }}>{OWNER_ONLY}</span>
  {:else}
    <button type="button" class="btn primary" class:small disabled={looking} onclick={() => void go()} data-testid="sign-in-again">Sign in</button>
  {/if}
{/if}

<style>
  .note {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
</style>
