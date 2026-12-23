<script lang="ts">
  // The editor's calm end state: the snip was deleted, here or in another window.
  import Icon from '../../lib/components/Icon.svelte';
  import { announceShown } from '../../lib/announce.svelte';

  let { onclose }: { onclose: () => void } = $props();
</script>

<div class="snip-missing" use:announceShown={{ text: 'This snip no longer exists. It was deleted, or its image file is gone.', assertive: true }}>
  <Icon name="image" size={26} />
  <p class="snip-missing-title">This snip no longer exists</p>
  <p>It was deleted, or its image file is gone. Take a new one with ⌘⇧S.</p>
  <button class="btn" data-act="close" onclick={onclose}>Close</button>
</div>

<style>
  .snip-missing { display: flex; flex-direction: column; gap: 8px; align-items: center; text-align: center; max-width: 360px; color: var(--text-dim); font-size: var(--fs-m); }
  .snip-missing p { margin: 0; }
  .snip-missing .snip-missing-title { color: var(--text); font-weight: 600; }
</style>
