<script lang="ts">
  import { onMount, onDestroy } from 'svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { addComment, getIssue, listIssueAccounts } from '../../lib/api/issues';
  import { confirmer } from '../../lib/confirm.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { toasts } from '../../lib/toast.svelte';
  import { sanitizedPlan } from './sanitized-plan';
  import type { DbQueryPlan, IssueAccount } from '../../lib/api/types';

  let { plan, onclose }: { plan: DbQueryPlan; onclose: () => void } = $props();
  let accounts = $state.raw<IssueAccount[]>([]);
  let loading = $state(true);
  let loadError = $state('');
  let account = $state('');
  let key = $state('');
  let busy = $state(false);
  let error = $state('');
  const body = $derived(sanitizedPlan(plan));
  const issueKey = $derived(key.trim().toUpperCase());
  const valid = $derived(/^[A-Z][A-Z0-9_]{0,40}-[1-9][0-9]{0,14}$/.test(issueKey));
  const ctl = new AbortController();
  onDestroy(() => ctl.abort());

  async function load() {
    loading = true;
    loadError = '';
    try {
      accounts = await listIssueAccounts(ctl.signal);
      if (accounts.length === 1) account = accounts[0]!.id;
    } catch (e) { loadError = loadErrorText(e); }
    finally { loading = false; }
  }
  onMount(() => { void load(); });

  async function share() {
    const selected = accounts.find(a => a.id === account);
    if (!selected || !valid || busy) return;
    const snapshot = body;
    const target = issueKey;
    busy = true;
    error = '';
    let posting = false;
    try {
      const issue = await getIssue(selected.id, target, ctl.signal);
      if (ctl.signal.aborted) return;
      if (issue.key !== target) {
        error = 'The tracker returned another key. Check the task before posting.';
        return;
      }
      const approved = await confirmer.ask(
        'Post the previewed query plan to ' + issue.key + ' · ' + issue.summary + ' on ' + selected.label +
          ' (' + selected.base_url + ')? Everyone with access to the task can see the engine, operators and estimated row counts.',
        {title:'Post plan as a comment?',confirmLabel:'Post comment'},
      );
      if (!approved || ctl.signal.aborted || body !== snapshot || issueKey !== target || account !== selected.id) return;
      posting = true;
      await addComment(selected.id, target, snapshot);
      toasts.info('Plan posted to ' + target);
      onclose();
    } catch (e) {
      error = posting ? 'Couldn’t confirm delivery. Check the task before trying again.' : loadErrorText(e);
    } finally { busy = false; }
  }
</script>
<Modal title="Share plan with a performance task" width={520} dismissable={!busy} {onclose}>
  <div class="share">
    <p>This preview omits SQL, parameters, object names and conditions. Estimated row counts can still be sensitive.</p>
    <pre dir="ltr">{body}</pre>
    <LoadState what="issue accounts" empty={loading || !!loadError} {loading} error={loadError || null} onretry={load}>
      {#if accounts.length}
        <label>Tracker
          <select disabled={busy} class="input" bind:value={account}>
            <option value="">Choose a tracker…</option>
            {#each accounts as item (item.id)}<option value={item.id}>{item.label} · {item.provider}</option>{/each}
          </select>
        </label>
        <label>Task key
          <input disabled={busy} class="input" dir="ltr" bind:value={key} placeholder="PERF-123"/>
        </label>
        <button class="btn primary" onclick={share} disabled={!account || !valid || busy}>{busy ? 'Checking task…' : 'Review destination…'}</button>
      {:else}
        <p>Connect a Jira or Linear account in Settings first.</p>
      {/if}
    </LoadState>
    <span role="alert">{error}</span>
  </div>
</Modal>
<style>
  .share { display: grid; grid-template-columns: minmax(0,1fr); gap: 10px; font-size: var(--fs-s); overflow-wrap: anywhere; }
  p, pre { margin: 0; }
  pre { padding: 10px; background: var(--surface-2); max-height: 32dvh; overflow: auto; }
  label { display: grid; gap: 4px; }
  span { color: var(--danger); }
</style>
