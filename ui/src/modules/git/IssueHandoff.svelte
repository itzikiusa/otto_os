<script lang="ts">
  import { getIssue } from '../../lib/api/issues';
  import type { IssueDetail } from '../../lib/api/types';
  import Icon from '../../lib/components/Icon.svelte';

  let { issue, accountId, label }: { issue: IssueDetail; accountId: string; label: string } = $props();
  function issueText(row: IssueDetail) {
    return [`${row.key} · ${row.summary}`, `${row.issue_type} · ${row.status}`, row.description].filter(Boolean).join('\n\n');
  }

  async function prepare(button: HTMLButtonElement) {
    const selected = issue;
    const id = accountId;
    const text = issueText(selected);
    const { openHandoff } = await import('../../lib/openHandoff');
    openHandoff({
      title: `${label} · ${selected.key}`, text,
      scope: 'Includes the issue key, summary, type, status and description. Excludes the assignee field, comments and attachments.',
      current: () => button.isConnected && accountId === id && selected === issue && issueText(issue) === text,
      async verify(signal) {
        const fresh = await getIssue(id, selected.key, signal, { noDedupe: true });
        return fresh.key === selected.key && fresh.url === selected.url && issueText(fresh) === text;
      },
    });
  }
</script>

<button class="icon-btn" onclick={e => void prepare(e.currentTarget)} title="Prepare this issue for an agent" aria-label="Prepare this issue for an agent">
  <Icon name="send" size={14} />
</button>
