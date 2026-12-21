<script lang="ts">
  import { api } from '../../lib/api/client';
  import type { GrpcDescribeReq, GrpcDescribeResp } from '../../lib/api/types';
  import { apiClient } from '../../lib/stores/apiClient.svelte';
  import { loadErrorText } from '../../lib/loadError';
  const draft = $derived(apiClient.draft);
  const workspace = $derived(apiClient.wsId());
  let validation = $state.raw<{owner: typeof draft; message: string; failed: boolean; busy: boolean}>();
  const current = $derived(validation?.owner === draft ? validation : null);
  async function validate() {
    const owner = draft, wid = workspace;
    if (!wid || !owner.proto || !owner.grpc_method || current?.busy) return;
    validation = { owner, busy: true, failed: false, message: 'Checking the pinned descriptor…' };
    try {
      const input: GrpcDescribeReq = { proto: owner.proto, validation: {method:owner.grpc_method,body:owner.body} };
      const result = await api.post<GrpcDescribeResp>(`/workspaces/${wid}/api-client/grpc/describe`, input);
      if (draft !== owner || workspace !== wid) return;
      if (!result.validated || !result.revision) throw new Error('This daemon cannot validate a pinned descriptor.');
      validation = {owner, busy: false, failed: false, message: `Message matches pinned revision ${result.revision.slice(0, 12)}.`};
    } catch (error) {
      if (draft === owner && workspace === wid) validation = {owner, busy: false, failed: true, message: loadErrorText(error) || 'Couldn’t validate the message. Check the field names and types.'};
    }
  }
</script>

<div class="validation">
  <button class="btn small" disabled={current?.busy || !draft.grpc_method || !workspace} onclick={validate}>Validate message</button>
  <span class:failed={current?.failed} role="status">{current?.message || 'Uses the uploaded .proto without calling the server. Variables stay literal.'}</span>
</div>

<style>
  .validation { display: flex; align-items: center; flex-wrap: wrap; gap: 8px; }
  span { color: var(--text-dim); font-size: var(--fs-s); overflow-wrap: anywhere; }
  .failed { color: var(--danger); }
</style>
