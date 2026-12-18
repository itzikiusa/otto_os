<script lang="ts">
  import { formatDateTime } from '../../../lib/intlCache';
  import { onDestroy } from 'svelte';
  import { getIssue } from '../../../lib/api/issues';
  import { ApiError } from '../../../lib/api/client';

  // Mounted only for the selected account's linked receipt. Checking the
  // issue is an explicit read, independent of the local review decision.
  let { account, issueKey }: { account: string; issueKey: string } = $props();
  let status = $state('');
  let error = $state('');
  let checked = $state('');
  let loading = $state(false);
  const cancel = new AbortController();
  onDestroy(() => cancel.abort());

  async function check() {
    if (loading) return;
    loading = true;
    status = error = checked = '';
    try {
      const issue = await getIssue(account, issueKey, cancel.signal, { noDedupe: true });
      if (cancel.signal.aborted) return;
      if (issue.key !== issueKey) {
        error = 'Jira returned a different key. Check the saved link in Jira.';
      } else if (!issue.status?.trim()) {
        error = 'Jira did not provide an issue status.';
      } else {
        status = issue.status;
        checked = formatDateTime(Date.now());
      }
    } catch (e) {
      if (cancel.signal.aborted) return;
      error = e instanceof ApiError && [403, 404].includes(e.status)
        ? 'Jira issue unavailable. It may have moved, been deleted or require different permissions.'
        : 'Couldn’t check the issue. Try again when Jira is available.';
    } finally {
      loading = false;
    }
  }
</script>

<div class="issue-status" aria-live="polite" aria-atomic="true">
  {#if loading}
    Checking Jira…
  {:else if error}
    <p dir="auto">{error} The saved link is unchanged.</p>
  {:else if status}
    <p dir="auto">Jira status · <bdi>{status}</bdi></p>
    <p dir="auto">Checked <bdi>{checked}</bdi> · Review unchanged</p>
  {:else}
    <p dir="auto">This saved link doesn’t confirm current access or issue status.</p>
  {/if}
</div>
<button type="button" class="btn small" disabled={loading} onclick={check}>Check issue status</button>

<style>
  .issue-status { color: var(--text-dim); overflow-wrap: anywhere; }
  p { margin: 0; }
  button { justify-self: start; }
  @media (pointer: coarse) {
    button:global(.btn.small) { min-block-size: 44px; }
    button:global(.btn.small)::after { inset: 0; }
  }
</style>
