<script lang="ts" module>
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  const MessageResult = lazyComponent(() => import('./message/MessageResult.svelte'));
</script>

<script lang="ts">
  // What came back: a response, or a broker's answer about a message.
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { apiClient } from '../../lib/stores/apiClient.svelte';
  import ResponseViewer from './ResponseViewer.svelte';

  let { compact = false, onsettings, onscripts }: { compact?: boolean; onsettings?: () => void; onscripts?: () => void } = $props();
</script>

{#if apiClient.draft.kind === 'message'}
  <LazyMount lazy={MessageResult} what="the result" variant="panel" props={{ compact }} />
{:else}
  <ResponseViewer {compact} {onsettings} {onscripts} />
{/if}
