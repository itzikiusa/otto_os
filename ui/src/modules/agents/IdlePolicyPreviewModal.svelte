<script lang="ts">
  import type { ComponentProps } from 'svelte';
  import IdlePolicyPreviewModal from '../../lib/components/IdlePolicyPreviewModal.svelte';

  let props: ComponentProps<typeof IdlePolicyPreviewModal> = $props();
</script>

<IdlePolicyPreviewModal {...props} />
