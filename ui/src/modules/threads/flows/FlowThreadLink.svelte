<script lang="ts">
  import Icon from '../../../lib/components/Icon.svelte';
  import { openFlowThread } from './flowNav';

  interface Props {
    sessionId: string | null | undefined;
    label?: string;
    testid?: string;
    beforeopen?: () => void;
  }
  let { sessionId, label = 'Open thread', testid, beforeopen }: Props = $props();
</script>

<button
  type="button"
  class="btn small ghost flow-thread-link"
  disabled={!sessionId}
  title={sessionId ? undefined : 'Not started yet'}
  data-testid={testid}
  onclick={() => { if (sessionId) { beforeopen?.(); void openFlowThread(sessionId); } }}
>
  {label}<Icon name="chevronRight" size={12} />
</button>

<style>
  .flow-thread-link {
    align-self: flex-start;
  }
  @media (pointer: coarse) {
    .flow-thread-link {
      min-block-size: var(--hit-min);
    }
  }
</style>
