<script lang="ts">
  import type { ManifestDialogs } from './manifestDialogs.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import IdeTidyPreview from './IdeTidyPreview.svelte';

  let { manifests }: { manifests: ManifestDialogs } = $props();
  const tidy = $derived(manifests.tidy);
  const manifestTreeModal = $derived(manifests.output);
</script>

{#if tidy}
  <IdeTidyPreview {...tidy} onclose={() => (manifests.tidy = null)} />
{/if}

{#if manifestTreeModal}
  <Modal title={manifestTreeModal.title} width={720} onclose={() => (manifests.output = null)}>
    <pre class="dep-tree-pre mono" dir="ltr" style:max-block-size="{typeof window !== 'undefined' ? Math.max(240, Math.floor(window.innerHeight * 0.6)) : 420}px">{manifestTreeModal.output}</pre>
  </Modal>
{/if}

<style>
  .dep-tree-pre { overflow: auto; padding: 10px; background: var(--surface-2); border-radius: var(--radius-s); font-size: var(--fs-xs); white-space: pre; }
</style>
