<script lang="ts">
  // New work item: the request (verbatim), repository + base branch, kind,
  // depth, autonomy, and the lead agent under "Advanced". TODO: estimate line
  // ("No estimate yet" until a run exists in history).
  import Modal from '../../lib/components/Modal.svelte';
  import { git } from '../../lib/stores/git.svelte';
  import { toastError } from '../../lib/toastError';
  import * as factoryApi from '../../lib/api/factory';
  import type { FactoryAutonomy, FactoryDepth, FactoryKind } from '../../lib/api/types';
  import { factory } from './factoryStore.svelte';
  import { AUTONOMY_LABEL, KIND_LABEL } from './factoryModel';

  let { workspaceId, onclose, oncreated }: { workspaceId: string; onclose: () => void; oncreated: (id: string) => void } = $props();
  const uid = $props.id();
  let request = $state('');
  let repoId = $state('');
  let base = $state('');
  let kind = $state<FactoryKind>('feature');
  let depth = $state<FactoryDepth>('standard');
  let autonomy = $state<FactoryAutonomy>('ask_before_ship');
  let provider = $state('');
  let model = $state('');
  let busy = $state(false);
  $effect(() => { void git.loadRepos(workspaceId, false, null, { fetchPrimaryStatus: false }); });
  $effect(() => { if (!repoId && git.repos.length) repoId = git.repos[0].id; });
  const DEPTHS: { id: FactoryDepth; label: string; hint: string }[] = [
    { id: 'quick', label: 'Quick', hint: 'One agent, no review loop. For small, clear changes.' },
    { id: 'standard', label: 'Standard', hint: 'Plan, build, verify and one review pass.' },
    { id: 'deep', label: 'Deep', hint: 'More reviewers and fix rounds. Slower and costlier.' },
  ];
  async function submit(e: SubmitEvent): Promise<void> {
    e.preventDefault();
    if (!request.trim() || !repoId || busy) return;
    busy = true;
    try {
      const d = await factoryApi.createFactoryItem(workspaceId, {
        request, repo_id: repoId, kind, depth, autonomy,
        ...(base.trim() ? { base_branch: base.trim() } : {}),
        ...(provider.trim() ? { provider: provider.trim() } : {}),
        ...(model.trim() ? { model: model.trim() } : {}),
      });
      factory.put(d);
      oncreated(d.id);
    } catch (err) {
      toastError('Couldn’t create the work item', err);
    } finally {
      busy = false;
    }
  }
</script>

<Modal title="New work item" width={560} {onclose} dirty={!!request.trim()} dismissable={!busy}>
  <form id="{uid}-f" onsubmit={submit} data-testid="factory-new-form">
    <div class="field"><label for="{uid}-r">What should change?</label>
      <textarea id="{uid}-r" class="input" rows="5" dir="auto" required bind:value={request} placeholder="Describe the change in your own words"></textarea></div>
    <div class="field"><label for="{uid}-repo">Repository</label>
      <select id="{uid}-repo" class="input" bind:value={repoId} required>
        {#each git.repos as r (r.id)}<option value={r.id}>{r.name}</option>{:else}<option value="" disabled>No repositories in this workspace</option>{/each}
      </select></div>
    <div class="field"><label for="{uid}-b">Base branch</label>
      <input id="{uid}-b" class="input" dir="ltr" placeholder="The repository’s current branch" bind:value={base} /></div>
    <div class="field"><label for="{uid}-k">Kind</label>
      <select id="{uid}-k" class="input" bind:value={kind}>{#each Object.entries(KIND_LABEL) as [k, l] (k)}<option value={k}>{l}</option>{/each}</select></div>
    <fieldset class="field"><legend class="field-label">Depth</legend>
      {#each DEPTHS as dp (dp.id)}<label class="opt"><input type="radio" name="{uid}-d" value={dp.id} bind:group={depth} /> <span><b>{dp.label}</b> — {dp.hint}</span></label>{/each}
    </fieldset>
    <div class="field"><label for="{uid}-a">Autonomy</label>
      <select id="{uid}-a" class="input" bind:value={autonomy}>{#each Object.entries(AUTONOMY_LABEL) as [k, l] (k)}<option value={k}>{l}</option>{/each}</select>
      <span class="hint">Opening a pull request always asks you first.</span></div>
    <details><summary>Advanced</summary>
      <div class="field"><label for="{uid}-p">Lead agent provider</label><input id="{uid}-p" class="input" dir="ltr" placeholder="Default" bind:value={provider} /></div>
      <div class="field"><label for="{uid}-m">Model</label><input id="{uid}-m" class="input" dir="ltr" placeholder="Default" bind:value={model} /></div>
    </details>
    <p class="hint">No estimate yet</p>
  </form>
  {#snippet footer()}
    <button type="button" class="btn" onclick={onclose} disabled={busy}>Cancel</button>
    <button type="submit" form="{uid}-f" class="btn primary" disabled={busy || !request.trim() || !repoId}>Create work item</button>
  {/snippet}
</Modal>

<style>
  fieldset { border: 0; padding: 0; margin: 0 0 var(--sp-5); }
  .opt { display: flex; gap: var(--sp-3); font-size: var(--fs-m); padding-block: var(--sp-2); }
  .hint { font-size: var(--fs-s); color: var(--text-dim); }
  details { margin-block-end: var(--sp-4); font-size: var(--fs-m); }
</style>
