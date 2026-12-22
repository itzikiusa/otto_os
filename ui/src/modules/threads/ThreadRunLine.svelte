<script lang="ts">
  // One quiet line over a thread that belongs to a Factory run (the run's lead
  // thread or one of its agents): which run, how it is going, and the way to
  // it. The run itself is followed in Factory.
  import { getFlowRun } from '../../lib/api/thread-flows';
  import type { FlowRunStatus, ThreadFlowRun } from '../../lib/api/types';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { openRunInFactory } from '../../lib/factoryLinks';
  import { RUN_STATUS } from '../../lib/flowRunStatus';
  import { appLive, onLive } from '../../lib/live';
  import { badgeTone } from '../../lib/status';

  let { runId, workspaceId }: { runId: string; workspaceId: string } = $props();

  let run = $state.raw<ThreadFlowRun | null>(null);
  let gone = $state(false);
  let opening = $state(false);
  const status = $derived(run ? RUN_STATUS[run.status] : null);

  $effect(() => {
    const id = runId;
    let stopped = false;
    const load = async () => {
      try {
        const snap = await getFlowRun(id);
        if (!stopped) run = snap.run;
      } catch (e) {
        // Without the run's details the line still leads to it.
        if (!stopped) gone = (e as { status?: unknown } | null)?.status === 404;
      }
    };
    run = null;
    gone = false;
    void load();
    const offs = [
      onLive(['thread_flow_updated'], (ev) => {
        if (ev.run_id !== id || ev.kind !== 'run' || !run) return;
        const next = (ev.payload as { status?: FlowRunStatus } | undefined)?.status;
        if (next && next !== run.status) run = { ...run, status: next };
      }),
      appLive.onResync(() => void load()),
    ];
    return () => {
      stopped = true;
      for (const off of offs) off();
    };
  });

  async function open(): Promise<void> {
    opening = true;
    try {
      await openRunInFactory({ id: runId, workspace_id: run?.workspace_id ?? workspaceId, title: run?.title ?? '' });
    } finally {
      opening = false;
    }
  }
</script>

{#if !gone}
  <div class="trl" data-testid="thread-run-line">
    <Icon name="layers" size={13} />
    <span class="trl-text ellipsis" title={run?.title}>{#if run}Part of <bdi>{run.title}</bdi>{:else}Part of a Factory run{/if}</span>
    {#if status}<Badge tone={badgeTone(status.tone === 'muted' ? 'neutral' : status.tone)} label={status.label} live={status.pulse} testid="thread-run-status" />{/if}
    <button type="button" class="btn small ghost trl-open" disabled={opening} data-testid="thread-run-open" onclick={() => void open()}>
      Open in Factory<Icon name="chevronRight" size={12} />
    </button>
  </div>
{/if}

<style>
  .trl {
    flex: none;
    display: flex;
    align-items: center;
    gap: var(--sp-3);
    min-inline-size: 0;
    padding-block: var(--sp-1);
    padding-inline: var(--sp-5) var(--sp-3);
    border-block-end: 1px solid var(--separator);
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .trl > :global(svg) { flex: none; }
  .trl-text { flex: 0 1 auto; min-inline-size: 0; }
  .trl-open { flex: none; margin-inline-start: auto; }
  @media (pointer: coarse) {
    .trl-open { min-block-size: var(--hit-min); }
  }
</style>
