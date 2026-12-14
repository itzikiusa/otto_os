<script module lang="ts">
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  const History = lazyComponent(() => import('./ReviewHistoryDialog.svelte'));
</script>

<script lang="ts">
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  let { disabled, ...props }: {
    disabled: boolean;
    base: string;
    scanId: string;
    projectId: string;
    remember: () => () => void;
    fingerprint: string;
    title: string;
    onchanged: () => Promise<void>;
  } = $props();
  let open = $state(false);
  function close() { open = false; }
</script>

<button class="btn small ghost" type="button" {disabled} aria-haspopup="dialog" onclick={() => open = true}>Review history</button>
{#if open}
  <LazyMount lazy={History} what="review history" quiet onerror={close} props={{ ...props, onclose: close }} />
{/if}
