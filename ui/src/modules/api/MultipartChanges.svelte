<script lang="ts">
  import { apiClient } from '../../lib/stores/apiClient.svelte';
  import { snapshotFiles } from '../../lib/stores/apiClient/model';
  import type { FormRow } from './formRows';
  import { fileChanges } from './requestReview';
  let { rows }: { rows: FormRow[] } = $props();
  const previous = $derived(apiClient.tabSet.slot(apiClient.draft.tabId)?.files);
  let message = $state('');
  $effect(() => {
    const before = previous, files = rows;
    message = '';
    if (!before) return;
    let active = true;
    const timer = setTimeout(async () => {
      try {
        const next = await snapshotFiles(files);
        if (!active) return;
        const changes = fileChanges(before, next);
        message = changes.length ? 'Since last send · ' + changes.join(' · ') : 'No file changes since last send.';
      } catch {
        if (active) message = 'File comparison unavailable.';
      }
    }, 180);
    return () => { active = false; clearTimeout(timer); };
  });
</script>
<span role="status">{message}</span>
<style>
  span { overflow-wrap: anywhere; font-size: var(--fs-s); color: var(--text-dim); }
  span:empty { display: none; }
</style>
