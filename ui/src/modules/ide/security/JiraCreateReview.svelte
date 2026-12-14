<script lang="ts">
  import { onMount } from 'svelte';
  import { jiraCreateRequirements } from '../../../lib/api/issues';
  import type { JiraCreateRequirements } from '../../../lib/api/types';

  let { account, project, kind, description, title, busy, retry, onreview, rejectedFields = $bindable() }: {
    rejectedFields: string;
    account: string; project: string; kind: string; description: string; title: string;
    busy: boolean; retry: boolean; onreview: () => void;
  } = $props();

  // The parent keys this component by destination and issue type. Changing
  // the draft needs no new Jira read. Older daemons return a type list here.
  let fields = $state.raw<JiraCreateRequirements>();
  let checking = $state(true);
  const cancel = new AbortController();
  onMount(() => {
    if (rejectedFields) checking = false;
    else void load();
    return () => cancel.abort();
  });

  async function load() {
    checking = true;
    try {
      const value = await jiraCreateRequirements(account, project, kind, cancel.signal);
      if (!cancel.signal.aborted && typeof value?.description_allowed === 'boolean'
        && typeof value.description_required === 'boolean' && Array.isArray(value.additional_required)
        && value.additional_required.every(field => typeof field === 'string')) {
        fields = value;
        rejectedFields = '';
      }
    } catch {
      // A failed preview cannot replace the server's mandatory create checks.
      fields = undefined;
    } finally {
      checking = false;
    }
  }

  const missing = $derived(fields?.description_required && !description.trim());
  const unsupported = $derived(fields && !fields.description_allowed && !!description.trim());
  const extra = $derived(fields?.additional_required ?? []);
</script>

<div class="requirements" aria-live="polite">
  {#if checking}
    <p dir="auto">Checking Jira fields…</p>
  {:else if rejectedFields}
    <p dir="auto">Required fields missing · <bdi>{rejectedFields}</bdi></p>
    <p dir="auto">Choose another issue type or copy the draft and create the issue in Jira.</p>
    <button type="button" class="btn small" disabled={busy} onclick={load}>Recheck fields</button>
  {:else if !fields}
    <p dir="auto">Jira will check required fields when you submit.</p>
    <button type="button" class="btn small" disabled={busy} onclick={load}>Recheck fields</button>
  {:else}
    <p dir="auto">Required · {fields.description_required ? 'Title and description' : 'Title'}{extra.length ? ' and additional Jira fields' : ''}</p>
    {#if missing}<p dir="auto">Add a description to continue.</p>{/if}
    {#if unsupported}
      <p dir="auto">This issue type does not accept a description. Choose another type or use Copy draft before clearing the description.</p>
    {/if}
    {#if extra.length}
      <p dir="auto">Complete these fields in Jira using Copy draft, or choose another issue type.</p>
      <ul>{#each extra as field}<li dir="auto">{field}</li>{/each}</ul>
    {/if}
  {/if}
  {#if !title.trim()}<p dir="auto">Add a title to continue.</p>{/if}
</div>
<button type="button" class="btn primary" dir="auto"
  disabled={busy || checking || !!rejectedFields || !title.trim() || missing || unsupported || extra.length > 0}
  onclick={onreview}>{retry ? 'Review retry…' : 'Review Jira issue…'}</button>

<style>
  .requirements { display: grid; gap: var(--sp-2); justify-items: start; overflow-wrap: anywhere; }
  p, ul { margin: 0; color: var(--text-dim); }
  ul { padding-inline-start: 0; list-style-position: inside; }
</style>
