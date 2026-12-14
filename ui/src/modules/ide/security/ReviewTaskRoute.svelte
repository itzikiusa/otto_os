<script lang="ts">
  import { onMount } from 'svelte';
  import { api, ApiError } from '../../../lib/api/client';
  import type { ReviewTaskTarget, ReviewTaskView } from '../../../lib/api/types';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { ide } from '../ideStore.svelte';
  import { projectSecurityPath } from './projectSecurityData';
  import { taskPath } from './reviewTaskModel';
  import ReviewHistoryDialog from './ReviewHistoryDialog.svelte';

  let { id, onclose }: { id: string; onclose: () => void } = $props();
  const stop = new AbortController();
  let record = $state.raw<{ target: ReviewTaskTarget; view: ReviewTaskView }>();
  let loading = $state(true);
  let error = $state('');
  const unavailable = 'This reminder expired or you no longer have access to the assignment.';

  async function load() {
    error = '';
    loading = true;
    try {
      if (!/^[a-zA-Z0-9_-]+$/.test(id)) { error = unavailable; return; }
      const target = await api.get<ReviewTaskTarget>('/ide/security/review-tasks/' + encodeURIComponent(id), stop.signal);
      const view = await api.get<ReviewTaskView>(taskPath(projectSecurityPath(target.project_id), target.scan_id, target.fingerprint), stop.signal);
      // Every change rotates the id. A handoff between requests must not
      // open another person's task or show the old title.
      if (view.task?.id !== id) { error = unavailable; return; }
      if (!stop.signal.aborted) record = { target, view };
    } catch (e) {
      if (!stop.signal.aborted) error = e instanceof ApiError && [403, 404, 409].includes(e.status) ? unavailable : loadErrorText(e);
    } finally { loading = false; }
  }
  onMount(() => { void load(); return () => stop.abort(); });
</script>

{#if record}
  <ReviewHistoryDialog base={projectSecurityPath(record.target.project_id)}
    scanId={record.target.scan_id} fingerprint={record.target.fingerprint} title={record.target.title}
    taskProject={ide.namedProjects.find(p => p.id === record?.target.project_id)?.name ?? record.target.project_id}
    initialTask={record.view} {onclose} onchanged={async () => {}} />
{:else}
  <Modal title="Review task" {onclose}>
    <LoadState what="review task" variant="compact" empty {loading} {error} onretry={() => void load()} />
    {#snippet footer()}<button type="button" class="btn" onclick={onclose}>Close</button>{/snippet}
  </Modal>
{/if}
