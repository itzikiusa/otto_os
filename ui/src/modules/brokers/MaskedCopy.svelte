<script lang="ts">
  import { copyWithToast } from '../../lib/clipboard';
  import { maskValue } from './inspection';
  import { loadErrorText } from '../../lib/loadError';
  let { text }: { text: string } = $props();
  let paths = $state('');
  const masked = $derived.by(() => {
    try { return { value: maskValue(text, paths), error: '' }; }
    catch (e) { return { error: loadErrorText(e), value: '' }; }
  });
</script>
<details>
  <summary>Copy a masked JSON value</summary>
  <textarea dir="ltr" rows="2" bind:value={paths} aria-label="JSON Pointers to mask, one per line" placeholder="/customer/email"></textarea>
  {#if masked.error}<p>{masked.error}</p>
  {:else}
    <pre dir="ltr">{masked.value}</pre>
    <button type="button" class="btn small" onclick={() => void copyWithToast(masked.value, 'masked JSON')}>Copy masked value only</button>
  {/if}
</details>
<style>
  details { margin-block: 6px; font-size: var(--fs-s); }
  summary { cursor: pointer; }
  textarea { inline-size: 100%; margin-block-start: 4px; }
  pre { max-block-size: 20vh; overflow: auto; }
</style>
