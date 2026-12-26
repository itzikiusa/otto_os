<script lang="ts">
  // The two dialogs the run menu opens, loaded when they are.
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { runOnMacDialog } from '../../../lib/remoteWork/runOnMacDialog.svelte';
  import { attachDialog } from '../debug/ideAttachState.svelte';

  const Attach = lazyComponent(() => import('../debug/IdeAttachModal.svelte'));
  const RunOnMac = lazyComponent(() => import('../../../lib/remoteWork/RunOnMac.svelte'));
</script>

{#if attachDialog.open}
  <LazyMount lazy={Attach} what="attach to process" quiet props={{ onclose: () => (attachDialog.open = false) }} onerror={() => (attachDialog.open = false)} />
{/if}
{#if runOnMacDialog.open}
  <LazyMount lazy={RunOnMac} what="run on another Mac" quiet
    props={{ seed: { folder: runOnMacDialog.folder, command: runOnMacDialog.command }, onclose: () => (runOnMacDialog.open = false) }}
    onerror={() => (runOnMacDialog.open = false)} />
{/if}
