<script lang="ts">
  // "Security reviews": the Security Review flow runs over this project's
  // repositories, each opening its flow thread. Optional context: a failed
  // load leaves the line out rather than blocking the page.
  import { listSecurityTargets } from '../../../lib/api/security-review';
  import { listFlowRuns } from '../../../lib/api/thread-flows';
  import type { ThreadFlowRun } from '../../../lib/api/types';
  import { router } from '../../../lib/router.svelte';
  import { ws } from '../../../lib/stores/workspace.svelte';
  import { reviewsForRoots } from './securityReviews';

  let { roots }: { roots: string[] } = $props();
  let reviews = $state.raw<ThreadFlowRun[]>([]);
  const day = (d: string): string => new Date(d).toLocaleDateString(undefined, { day: 'numeric', month: 'short' });

  $effect(() => {
    const wid = ws.currentId;
    const r = roots;
    if (!wid || !r.length) return;
    let alive = true;
    void Promise.all([listSecurityTargets(wid), listFlowRuns(wid, { limit: 100 })])
      .then(([targets, { runs }]) => { if (alive) reviews = reviewsForRoots(runs, targets, r).slice(0, 5); })
      .catch(() => undefined);
    return () => { alive = false; };
  });
</script>

{#if reviews.length}
  <p class="srl" data-testid="ide-security-reviews">Security reviews:
    {#each reviews as r (r.id)}
      <button type="button" disabled={!r.root_session_id} onclick={() => router.go(`threads/${encodeURIComponent(r.root_session_id ?? '')}`)}>{r.title || r.preset_name} · {day(r.created_at)} · {r.status}</button>
    {/each}
  </p>
{/if}

<style>
  .srl { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-2) var(--sp-4); margin: 0; font-size: var(--fs-s); color: var(--text-dim); }
  button { padding: 0; border: 0; background: none; color: var(--accent-text); font: inherit; cursor: pointer; text-align: start; overflow-wrap: anywhere; }
  button:hover { text-decoration: underline; }
</style>
