<script lang="ts">
  // What an `otto.update_workflow` request would change, field by field.
  import type { workflowApproval } from '../../lib/mcpApprovals';

  let { workflow }: { workflow: NonNullable<ReturnType<typeof workflowApproval>> } = $props();
</script>

<div class="workflow-changes" data-testid="workflow-changes">
  <p class="detail">{workflow.message}</p>
  <strong>{workflow.diff.name} · version {workflow.diff.expected_version}</strong>
  <span class="by">{workflow.diff.workflow_id}</span>
  {#each workflow.diff.changes as change, i (`${i}:${change.node_id}:${change.field}`)}
    <p class="detail"><strong>{change.node_name || change.node_id}</strong>
      {change.node_name ? '(' + change.node_id + ')' : ''} · {change.field}</p>
    <span class="by">Before</span>
    <pre class="args">{change.old ?? '(unset)'}</pre>
    <span class="by">After</span>
    <pre class="args">{change.new}</pre>
  {/each}
</div>

<style>
  .workflow-changes {
    overflow-wrap: anywhere;
  }
  .detail {
    margin: 8px 0 0;
    font-size: var(--fs-m);
    color: var(--text);
  }
  .args {
    margin-block: 4px 8px;
    margin-inline: 0;
    font-family: var(--font-mono);
    font-size: var(--fs-s);
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    padding: 8px;
    max-height: 220px;
    overflow: auto;
    white-space: pre-wrap;
    word-break: break-word;
  }
</style>
