<script lang="ts">
  import { api } from '../../lib/api/client';
  import type { ScheduledTaskRun, Transcript } from '../../lib/api/types';
  import { auth } from '../../lib/stores/auth.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { formatDateTime } from '../../lib/intlCache';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { outputSummary } from './attention';

  let { session, task, run, title }: { session?: string; task?: string; run?: string; title: string } = $props();
  let open = $state(false);
  let loading = $state(false);
  let error = $state(false);
  let retry = $state(0);
  let failure = $state.raw<ReturnType<typeof outputSummary>['failure']>();
  let partial = $state(false);
  let pages = $state(4);

  async function inspect(signal: AbortSignal, workspace: string | null, max: number, id?: string) {
    try {
      if (!id && task && run && auth.can('scheduled_tasks', 'view')) {
        const runs = await api.bg.get<ScheduledTaskRun[]>(`/scheduled-tasks/${encodeURIComponent(task)}/runs`, signal);
        id = runs.find(r => r.id === run && r.workspace_id === workspace && r.task_id === task)?.session_id ?? undefined;
      }
      if (!id) throw new Error();
      let before = '';
      for (let i = 0; i < max && !signal.aborted; i++) {
        const query = new URLSearchParams({ limit: '40' });
        if (before) query.set('before', before);
        const page = await api.bg.get<Transcript>(`/sessions/${encodeURIComponent(id)}/transcript?${query}`, signal);
        if (signal.aborted) return;
        if (page.unavailable_reason) throw new Error();
        failure = outputSummary(page.turns).failure ?? failure;
        partial = page.has_earlier;
        if (!partial || !page.cursor || before === page.cursor) break;
        before = page.cursor;
      }
    } catch { if (!signal.aborted) error = true; }
    finally { if (!signal.aborted) loading = false; }
  }
  $effect(() => {
    void retry;
    failure = undefined;
    partial = error = false;
    if (!open || !auth.can('agents', 'view')) return;
    const controller = new AbortController();
    loading = true;
    void inspect(controller.signal, ws.currentId, pages, session);
    return () => controller.abort();
  });
</script>

{#if auth.can('agents', 'view') && (session || task && run)}
  <button class="btn small ghost" title={'Find the first failed tool call in ' + title}
    onclick={() => { pages = 4; open = true; }}>First failed tool</button>
  {#if open}
    <Modal title={'Tool failure · ' + title} onclose={() => open = false} width={640}>
      {#if loading || error}
        <LoadState what="tool history" variant="compact" {loading} empty error={error ? 'Couldn’t read a recorded session for this run.' : null} onretry={() => retry++} />
      {:else}
        {#if partial}
          <p>Only recent turns were checked.</p>
          <button class="btn small" onclick={() => pages += 4}>Include earlier turns</button>
        {/if}
        {#if failure}
          <p><strong>{partial ? 'Earliest failure checked' : 'First failed call'} · {failure.name}</strong> {failure.at ? formatDateTime(failure.at) : ''}</p>
          <pre dir="auto">{failure.result || 'No output recorded.'}</pre>
        {:else}<p>No failed tool call in the turns checked.</p>{/if}
      {/if}
    </Modal>
  {/if}
{/if}
<style>
  pre { white-space: pre-wrap; overflow-wrap: anywhere; font-size: var(--fs-s); }
</style>
