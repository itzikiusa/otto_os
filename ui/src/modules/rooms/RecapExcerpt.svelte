<script lang="ts">
  import {untrack} from 'svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import {ws} from '../../lib/stores/workspace.svelte';
  import {scheduledTasksApi} from '../../lib/api/scheduledTasks';
  import {redactExcerpt, excerptTask} from './recap-review';
  import {loadErrorText} from '../../lib/loadError';
  let {seq, text, onclose}: {seq:number; text:string; onclose:()=>void} = $props();
  let excerpt = $state(untrack(() => redactExcerpt(text)));
  let target = $state(untrack(() => ws.currentId ?? ''));
  let saving = $state(false), error = $state(''), saved = $state(false);
  const workspace = $derived(ws.workspaceById.get(target));
  async function attach() {
    if (!workspace || saving || saved) return;
    saving = true; error = '';
    try {
      await scheduledTasksApi.create(workspace.id,excerptTask(seq,excerpt));
      saved = true;
    } catch(e) {error = loadErrorText(e);}
    finally {saving = false;}
  }
</script>
<Modal title="Attach to a paused task" {onclose} dismissable={!saving}>
  {#if saved}<p>Saved in Scheduled Tasks. Review the task before enabling it.</p>
  {:else}
    <label>Workspace <select bind:value={target} disabled={saving}><option value="">Choose a workspace</option>{#each ws.workspaces as w (w.id)}<option value={w.id}>{w.name}</option>{/each}</select></label>
    <label>Excerpt from event #{seq}<textarea dir="auto" rows="7" maxlength="3000" bind:value={excerpt} disabled={saving}></textarea></label>
    <p>Common credentials, links and email addresses are masked. Check for other private details. Everyone with access to {workspace?.name ?? 'this workspace'} can read this excerpt. The task stays disabled and has no delivery destination.</p>
    {#if error}<p class="error">Couldn’t create the task. {error}</p>{/if}
  {/if}
  {#snippet footer()}
    <button class="btn" disabled={saving} onclick={onclose}>{saved ? 'Done' : 'Cancel'}</button>
    {#if !saved}<button class="btn primary" disabled={saving || !workspace || !excerpt.trim()} onclick={attach}>{saving ? 'Saving…' : 'Save paused task'}</button>{/if}
  {/snippet}
</Modal>
<style>
  label {display:grid;gap:8px;margin-block:12px;} textarea {resize:vertical;min-height:100px;}
  p {font-size:var(--fs-s); line-height:1.5;} .error {color:var(--danger);}
</style>
