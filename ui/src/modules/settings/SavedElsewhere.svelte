<script lang="ts">
  // The form on screen has unsaved edits and what it edits was saved (or
  // deleted) in another window: the edits stay, and this says so. One notice
  // for every Settings form.
  import Notice from '../../lib/components/Notice.svelte';

  interface Props {
    /** "This group", "The workspace context"… */
    what: string;
    /** Gone, not changed: nothing to show, so saving makes it again. */
    deleted?: boolean;
    disabled?: boolean;
    onshow?: () => void;
  }
  let { what, deleted = false, disabled = false, onshow }: Props = $props();
</script>

{#if deleted}
  <Notice title={`${what} was deleted elsewhere`} testid="saved-elsewhere">Your edits are kept. Create it again, or pick another one.</Notice>
{:else}
  <Notice title={`${what} was changed elsewhere`} testid="saved-elsewhere" action={onshow && { label: 'Show saved version', onclick: onshow, disabled }}>
    Your edits are kept. Showing the saved version discards them.
  </Notice>
{/if}
