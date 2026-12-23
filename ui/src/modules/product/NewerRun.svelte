<script lang="ts">
  // One quiet line above a past analysis the person chose: a newer one was
  // started in another window.
  import Icon from '../../lib/components/Icon.svelte';
  import { announceShown } from '../../lib/announce.svelte';

  let { onshow }: { onshow: () => void } = $props();
  const text = 'A newer analysis was started in another window.';
</script>

<p class="newer" data-testid="newer-analysis" use:announceShown={{ text }}>
  <Icon name="info" size={12} /> <span>{text}</span>
  <button class="btn small" onclick={onshow}>Show it</button>
</p>

<style>
  .newer {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-2);
    margin: 0;
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
</style>
