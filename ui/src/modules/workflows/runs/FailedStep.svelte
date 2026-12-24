<script lang="ts">
  // A failed step, open in place under its row: what went wrong, the end of
  // its log, Copy error and the whole log. A run's list read carries no log
  // bodies, so the step's own is read once when it has lines.
  import { copyWithToast } from '../../../lib/clipboard';
  import { workflowNodeDetail } from '../../../lib/api/workflows';
  import { loadErrorText } from '../../../lib/loadError';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import type { NodeRunState } from '../../../lib/api/types';
  import { errorParts } from './runWords';
  import { logTail } from './runSummary';
  import StepLogView from './StepLogView.svelte';

  let { runId, node, error }: { runId: string; node: NodeRunState; error: string } = $props();

  const said = $derived(errorParts(error));
  let fetched = $state.raw<readonly string[]>([]);
  let failed = $state<string | null>(null);
  let again = $state(0);
  let full = $state(false);
  const own = $derived(node.logs ?? []);
  const missing = $derived(!own.length && (node.log_count ?? 0) > 0);
  const version = $derived(node.detail_version ?? '');
  $effect(() => {
    void again;
    void version;
    if (!missing) return;
    const ac = new AbortController();
    failed = null;
    workflowNodeDetail(runId, node.node_id, ac.signal).then(
      (d) => { if (!ac.signal.aborted) fetched = d.body.logs ?? []; },
      (e) => { if (!ac.signal.aborted) failed = loadErrorText(e); },
    );
    return () => ac.abort();
  });
  const logs = $derived(own.length ? own : fetched);
  const tail = $derived(logTail(logs));
</script>

<div class="open" data-testid="inbox-failed-step">
  <p class="why" dir="auto">{said.title}</p>
  {#if said.body}<p class="more" dir="auto">{said.body}</p>{/if}
  {#if failed}
    <LoadState what="the step’s log" variant="compact" error={failed} empty onretry={() => again++} />
  {:else if full}
    <StepLogView {logs} />
  {:else if tail}
    <pre class="log" dir="ltr">{tail}</pre>
  {/if}
  <div class="acts">
    <button type="button" class="btn small" onclick={() => void copyWithToast(error, 'Error')}><Icon name="copy" size={12} />Copy error</button>
    {#if logs.length}
      <button type="button" class="btn small ghost" aria-expanded={full} onclick={() => (full = !full)}>{full ? 'Hide full log' : 'Full log'}</button>
    {/if}
  </div>
</div>

<style>
  .open {
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
    min-inline-size: 0;
    padding-block: 0 var(--sp-5);
    padding-inline-start: 22px;
  }
  .why, .more { margin: 0; font-size: var(--fs-m); overflow-wrap: anywhere; white-space: pre-line; }
  .why { color: var(--danger); }
  .more { color: var(--text-dim); }
  .log {
    margin: 0;
    padding: var(--sp-4) var(--sp-5);
    overflow-x: auto;
    border-radius: var(--radius-m);
    background: var(--surface-2);
    color: var(--text);
    font-family: var(--font-mono);
    font-size: var(--fs-s);
    line-height: 1.55;
  }
  .acts { display: flex; flex-wrap: wrap; gap: var(--sp-3); }
</style>
