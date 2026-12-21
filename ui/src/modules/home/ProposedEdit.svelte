<script lang="ts">
  import type { ImprovementEdit } from '../../lib/api/types';
  import AgentByline from '../../lib/components/AgentByline.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import DiffView from '../../lib/components/DiffView.svelte';
  import { router } from '../../lib/router.svelte';

  let { edit, onclose }: { edit: ImprovementEdit; onclose: () => void } = $props();
</script>

<Modal title={'Proposed edit · ' + edit.target_ref} width={760} {onclose}>
  <AgentByline name="Otto" at={edit.created_at} />
  <p>{edit.kind} · {edit.target} · {edit.risk} risk</p>
  <p dir="auto">{edit.rationale}</p>
  <DiffView before={edit.before_content ?? ''} after={edit.after_content} mode="word" contextLines={4} />
  {#snippet footer()}
    <button class="btn" onclick={onclose}>Close</button>
    <button class="btn primary" onclick={() => { onclose(); router.go('settings/self-improvement'); }}>Review in Settings</button>
  {/snippet}
</Modal>
<style>
  p { overflow-wrap: anywhere; }
</style>
