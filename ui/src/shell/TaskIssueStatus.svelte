<script lang="ts">
  import type { IssueAccount } from '../lib/api/types';
  import { getIssue, listIssueAccounts } from '../lib/api/issues';
  import { confirmer } from '../lib/confirm.svelte';
  import { auth } from '../lib/stores/auth.svelte';
  import type { TaskScope, WorkspaceTask } from '../lib/workspaceTasks';
  import { issuesOf } from '../lib/workspaceTasksActions';

  let { task, scope, current }: {
    task: WorkspaceTask; scope: TaskScope; current: () => boolean;
  } = $props();
  const keys = $derived(issuesOf(task));
  let key = $state('');
  let account = $state('');
  let accounts = $state<IssueAccount[]>([]);
  let busy = $state(false);
  let message = $state('');
  let active = true;
  $effect(() => () => { active = false; });

  async function check() {
    const original = task;
    const valid = () => active && current() && original === task && auth.can('issues', 'view');
    const selected = accounts.find(a => a.id === account);
    const id = key;
    if (!valid() || busy) return;
    busy = true;
    message = '';
    try {
      // Never guess an account from a key. Different sites can use the
      // same issue prefix. Loading configured accounts is a local read.
      if (!accounts.length) {
        const rows = await listIssueAccounts();
        if (!valid()) return;
        accounts = rows.filter(a => a.user_id === scope.user);
        if (!accounts.length) message = 'Add a Jira or Linear account in Settings first.';
        key = keys[0] || '';
        return;
      }
      if (!selected || !keys.includes(id)) return;
      const ok = await confirmer.ask('Read ' + id + ' from ' + selected.label + ' (' + selected.base_url +
        ')? The tracker receives the issue key. Task notes and links stay on this device.',
        { title: 'Check issue status?', confirmLabel: 'Check status' });
      if (!ok || !valid()) return;
      const issue = await getIssue(selected.id, id, undefined, { noDedupe: true });
      if (!valid()) return;
      if (issue.key.toUpperCase() !== id) {
        message = 'The tracker returned a different issue. Check the key before changing links.';
        return;
      }
      message = id + ' · ' + selected.label + ' · ' + issue.status;
      if (/^(closed|done|resolved|completed|cancelled|canceled)$/i.test(issue.status.trim())) {
        message += '. Review the links above and unlink obsolete builds, queries or pull requests. Nothing is removed automatically.';
      }
    } catch {
      if (valid()) message = 'Couldn’t check issue status. Check your account and retry.';
    } finally {
      busy = false;
    }
  }
</script>

{#if auth.can('issues', 'view') && keys.length}
  <div>
    {#if accounts.length}
      <select class="input" aria-label="Issue key" bind:value={key} disabled={busy} onchange={() => message = ''}>
        {#each keys as k}<option value={k}>{k}</option>{/each}
      </select>
      <select class="input" aria-label="Tracker account" bind:value={account} disabled={busy} onchange={() => message = ''}>
        <option value="">Choose tracker account</option>
        {#each accounts as a}<option value={a.id}>{a.label} · {a.base_url}</option>{/each}
      </select>
    {/if}
    <button class="btn small" disabled={busy || (!!accounts.length && (!account || !keys.includes(key)))} onclick={() => void check()}>
      {busy ? 'Checking…' : accounts.length ? 'Check status…' : 'Check issue status…'}
    </button>
  </div>
  <p role="status">{message}</p>
{/if}

<style>
  div { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; margin-block: 8px; }
  select { flex: 1 1 140px; min-width: 0; max-width: 100%; }
  p { font-size: var(--fs-s); overflow-wrap: anywhere; }
  @media (max-width: 640px) { button, select { min-height: 36px; } }
</style>
