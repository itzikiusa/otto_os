<script lang="ts">
  import { formatNumber } from '../../../lib/intlCache';
  // The full console has its own stage numbers and can have many stages
  // named "Build". Ask Graph View for the exact node recorded by JUnit.
  import { jenkinsApi } from '../../../lib/api/jenkins';
  import type { JenkinsStageLog } from '../../../lib/api/types';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  interface Props {
    controller: string;
    job: string;
    number: number;
    node: string;
  }
  let { controller, job, number, node }: Props = $props();
  let result = $state.raw<JenkinsStageLog | null>(null);
  let error = $state('');
  let retry = $state(0);

  $effect(() => {
    void retry;
    const ac = new AbortController();
    result = null;
    error = '';
    void jenkinsApi.stageLog(controller, job, number, node, ac.signal)
      .then((log) => { if (!ac.signal.aborted) result = log; })
      .catch((e) => { if (!ac.signal.aborted) error = loadErrorText(e); });
    return () => ac.abort();
  });
</script>

{#if result}
  {#if result.dropped_lines}<span>{formatNumber(result.dropped_lines)} earlier lines omitted</span>{/if}
  <pre dir="ltr">{result.text || 'This stage has no output.'}</pre>
{:else}
  <LoadState variant="compact" what="the stage log" loading={!error} {error} empty onretry={() => retry++} />
{/if}

<style>
  pre {
    margin-block: 4px 8px;
    padding: 8px;
    max-block-size: 32dvh;
    overflow: auto;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    font-size: var(--fs-s);
    border: 1px solid var(--separator);
  }
</style>
