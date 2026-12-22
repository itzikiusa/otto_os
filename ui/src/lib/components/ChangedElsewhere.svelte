<script lang="ts">
  // One quiet line inside an open form: the saved version behind it changed (or
  // was deleted) in another window. The typed text is never touched.
  import type { SavedChange } from '../heldRow';
  import Icon from './Icon.svelte';
  import { announceShown } from '../announce.svelte';

  interface Props {
    change: SavedChange;
    /** What the form edits: "note", "question", "draft". */
    noun: string;
    /** What Save does with the other version, when it isn't simply replaced. */
    onsave?: string;
  }
  let { change, noun, onsave = 'Saving replaces that version with yours.' }: Props = $props();
  const text = $derived(
    change === 'deleted'
      ? `This ${noun} was deleted in another window. Copy your text if you still need it.`
      : `This ${noun} changed in another window. ${onsave}`,
  );
</script>

{#if change}
  <p class="changed" data-testid="changed-elsewhere" use:announceShown={{ text }}>
    <Icon name="info" size={12} /> <span dir="auto">{text}</span>
  </p>
{/if}

<style>
  .changed {
    display: flex;
    align-items: baseline;
    gap: var(--sp-2);
    margin: 0;
    color: var(--text-dim);
    font-size: var(--fs-s);
    line-height: 1.45;
  }
</style>
