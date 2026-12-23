<script lang="ts">
  // The Usage page's sheets, opened from ⋯, a budget's Edit or ⌘K. Each loads
  // on first use; system load asks for its samples only while it is open.
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { usage } from '../../lib/api/usage.svelte';
  import { usageUi } from './usageUiState.svelte';

  const UnattendedEditor = lazyComponent(() => import('./UnattendedEditor.svelte'));
  const BudgetsEditor = lazyComponent(() => import('./BudgetsEditor.svelte'));
  const StorageSettings = lazyComponent(() => import('./StorageSettings.svelte'));
  const SystemLoad = lazyComponent(() => import('./SystemLoad.svelte'));
  const status = $derived(usage.status);
</script>

{#if usageUi.unattendedOpen}<LazyMount lazy={UnattendedEditor} what="unattended work" quiet onerror={() => (usageUi.unattendedOpen = false)} props={{ onclose: () => (usageUi.unattendedOpen = false) }} />{/if}
{#if usageUi.budgetsOpen}<LazyMount lazy={BudgetsEditor} what="the budgets editor" quiet onerror={() => (usageUi.budgetsOpen = false)} props={{ onclose: () => (usageUi.budgetsOpen = false) }} />{/if}
{#if usageUi.configOpen && status}<LazyMount lazy={StorageSettings} what="storage settings" quiet onerror={() => (usageUi.configOpen = false)} props={{ status, onclose: () => (usageUi.configOpen = false) }} />{/if}
{#if usageUi.systemSheet && status}
  <Modal title="System load" width={460} onclose={() => (usageUi.systemSheet = false)}>
    <LazyMount lazy={SystemLoad} what="system load" variant="compact" props={{ intervalSecs: status.metrics_interval_secs }} />
  </Modal>
{/if}
