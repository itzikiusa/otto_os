<script lang="ts">
  import { formatDate } from '../../../lib/intlCache';
  import { listSecurityTargets } from '../../../lib/api/security-review';
  import { listFlowRuns } from '../../../lib/api/thread-flows';
  import type { SecurityTarget, ThreadFlowRun } from '../../../lib/api/types';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { RUN_STATUS } from '../../../lib/flowRunStatus';
  import { cueSource } from '../../../lib/liveCues';
  import { loadErrorText } from '../../../lib/loadError';
  import { useResourceSync } from '../../../lib/resourceSync.svelte';
  import { openRunInFactory } from '../../../lib/factoryLinks';
  import { ws } from '../../../lib/stores/workspace.svelte';
  import { reviewsForRoots } from './securityReviews';

  let { roots }: { roots: string[] } = $props();
  const limit = 100;
  // Polling the scan can replace the roots array on each tick. Fetch the two
  // workspace lists once and match locally when project membership changes.
  const workspaceId = $derived(roots.length ? ws.currentId : null);
  let retry = $state(0);
  let history = $state.raw<{ targets: SecurityTarget[]; runs: ThreadFlowRun[] } | null>(null);
  let error = $state<string | null>(null);
  const reviews = $derived(history ? reviewsForRoots(history.runs, history.targets, roots) : []);
  const day = (d: string): string => formatDate(d, { day: 'numeric', month: 'short', year: 'numeric' });

  $effect(() => {
    const wid = workspaceId;
    void retry;
    history = null;
    error = null;
    if (!wid) return;
    const controller = new AbortController();
    const { signal } = controller;
    void Promise.all([listSecurityTargets(wid, signal), listFlowRuns(wid, { limit }, signal)])
      .then(([targets, { runs }]) => { if (!signal.aborted) history = { targets, runs }; })
      .catch(cause => { if (!signal.aborted) error = loadErrorText(cause); });
    return () => controller.abort();
  });

  // A review started or ended, or a target changed, anywhere: the line stays
  // while it is read again. A run's steps send many events.
  let rereads = 0;
  useResourceSync({
    kinds: ['security_target'],
    workspaceId: () => workspaceId,
    source: cueSource({ thread_flow_updated: (ev) => (ev.kind === 'run' ? 'security_target' : null) }),
    debounceMs: 1000,
    maxWaitMs: 5000,
    refetch: () => reread(),
  });
  async function reread(): Promise<void> {
    const wid = workspaceId;
    if (!wid || (!history && !error)) return; // the first read is on its way
    const n = ++rereads;
    try {
      const [targets, { runs }] = await Promise.all([listSecurityTargets(wid), listFlowRuns(wid, { limit })]);
      if (n !== rereads || wid !== workspaceId) return;
      history = { targets, runs };
      error = null;
    } catch { /* what is on screen stays */ }
  }
</script>

{#if workspaceId}
  <LoadState what="recent security reviews" loading={!history && !error} {error} empty={!reviews.length}
    variant="compact" onretry={() => retry++}>
    <details class="srl" data-testid="ide-security-reviews">
      <summary>Recent security reviews ({reviews.length}) · {RUN_STATUS[reviews[0].status].label} on {day(reviews[0].created_at)}</summary>
      <p>Matches for this project among the latest {limit} runs in the active workspace.</p>
      <ul>
        {#each reviews as r (r.id)}
          <li>
            <button type="button" title="Open in Factory" onclick={() => void openRunInFactory(r)}>
              {r.title || r.preset_name} · {day(r.created_at)} · {RUN_STATUS[r.status].label}
            </button>
          </li>
        {/each}
      </ul>
    </details>
  </LoadState>
{/if}

<style>
  .srl { font-size: var(--fs-s); color: var(--text-dim); overflow-wrap: anywhere; }
  summary { color: var(--text); cursor: pointer; }
  p { margin-block: var(--sp-2); }
  ul { list-style: none; margin: 0; padding: 0; max-block-size: 35vh; overflow-y: auto; }
  button { padding: var(--sp-2); border: 0; background: none; color: var(--accent-text); font: inherit; cursor: pointer; text-align: start; overflow-wrap: anywhere; }
  button:hover { text-decoration: underline; }
</style>
