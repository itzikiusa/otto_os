<script module lang="ts">
  import { lazyComponent } from '../lib/lazy-component.svelte';

  const Sheet = lazyComponent(() => import('../lib/components/signin/SigninSheet.svelte'));
  const Form = lazyComponent(() => import('../lib/components/signin/SigninForm.svelte'));
  const LiveView = lazyComponent(() => import('../modules/browser/live/RemoteLiveView.svelte'));
</script>

<script lang="ts">
  // The one place the sign-in sheet and form render, mounted while one is asked
  // for (TaskDialogs). A page only calls `signins.open(…)`, `signins.add(…)` or
  // `signins.edit(…)`. The page itself is the Browser's live view, handed in
  // here because lib/ imports no module.
  import LazyMount from '../lib/components/LazyMount.svelte';
  import { signinRequests } from '../lib/stores/signinRequests.svelte';

  const closeSheet = () => (signinRequests.sheet = null);
  const closeForm = () => (signinRequests.form = null);
</script>

{#if signinRequests.sheet}
  {#key signinRequests.sheet}
    <LazyMount lazy={Sheet} what="the sign-in" quiet onerror={closeSheet} props={{ request: signinRequests.sheet, liveView: LiveView, onclose: closeSheet }} />
  {/key}
{/if}
{#if signinRequests.form}
  {#key signinRequests.form}
    <LazyMount lazy={Form} what="the sign-in form" quiet onerror={closeForm} props={{ request: signinRequests.form, onclose: closeForm }} />
  {/key}
{/if}
