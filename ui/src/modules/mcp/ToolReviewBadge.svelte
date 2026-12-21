<script lang="ts">
  // Review state of one discovered MCP tool. A server's tools are reviewed
  // when it is added; a tool that appears later starts disabled ("New"), and
  // a tool whose description / input schema changed since review needs
  // approval on every call ("Changed") until a person acknowledges it here —
  // a server can't quietly rewrite what a tool says it does.
  import Badge from '../../lib/components/Badge.svelte';
  import type { BadgeTone } from '../../lib/status';
  import type { McpToolView } from '../../lib/api/types';
  import {
    formatDiffValue,
    severityBadge,
    shortHash,
    type CapabilityDiff,
  } from './toolCapabilityDiff';

  let {
    tool,
    capabilityDiff = null,
    busy = false,
    canConfigure = false,
    onacknowledge,
  }: {
    tool: McpToolView;
    capabilityDiff?: CapabilityDiff | null;
    busy?: boolean;
    canConfigure?: boolean;
    onacknowledge: () => void;
  } = $props();

  let diffOpen = $state(false);

  /** The badge for a tool's review state, or `null` when it is reviewed. */
  function reviewState(t: Pick<McpToolView, 'unreviewed' | 'changed_since_review'>): { label: string; tone: BadgeTone; hint: string } | null {
    if (t.changed_since_review) {
      return {
        label: 'Changed since reviewed',
        tone: 'warn',
        hint: 'The server changed this tool’s description or input schema after it was reviewed. Every call needs approval until you acknowledge the new version.',
      };
    }
    if (t.unreviewed) {
      return {
        label: 'New — not reviewed',
        tone: 'info',
        hint: 'This tool appeared after the server was reviewed, so it starts disabled. Enabling or acknowledging it marks it reviewed.',
      };
    }
    return null;
  }

  const review = $derived(
    reviewState(
      capabilityDiff?.standing_permissions_suspended
        ? { ...tool, changed_since_review: true }
        : tool,
    ),
  );
</script>

{#if review}
  <div class="review-wrap">
    <span class="review">
      <Badge tone={review.tone} label={review.label} title={capabilityDiff?.summary ?? review.hint} dot />
      {#if capabilityDiff?.standing_permissions_suspended}
        <Badge tone="warn" label="Standing permissions held" title={capabilityDiff.summary} />
      {/if}
      {#if capabilityDiff && capabilityDiff.changes.length > 0}
        <button
          type="button"
          class="btn small ghost"
          aria-expanded={diffOpen}
          onclick={() => (diffOpen = !diffOpen)}
        >
          {diffOpen ? 'Hide diff' : `Review diff (${capabilityDiff.changes.length})`}
        </button>
      {/if}
      {#if canConfigure}
        <button
          type="button"
          class="btn small"
          disabled={busy}
          onclick={onacknowledge}
          title={`Mark the current description and schema of ${tool.name} as reviewed`}
        >
          {capabilityDiff ? 'Approve changes' : 'Acknowledge'}
        </button>
      {/if}
    </span>

    {#if diffOpen && capabilityDiff}
      <div class="cap-diff" data-testid="mcp-capability-diff">
        <div class="cap-diff-meta">
          <span>Capability fingerprint: <code>{shortHash(capabilityDiff.old_hash)}</code> → <code>{shortHash(capabilityDiff.new_hash)}</code></span>
        </div>
        <ul class="cap-diff-list">
          {#each capabilityDiff.changes as ch (ch.kind + ':' + ch.field)}
            {@const sev = severityBadge(ch.severity)}
            <li class="cap-diff-item">
              <div class="cap-diff-head">
                <Badge tone={sev.tone} label={sev.label} />
                <code class="cap-field">{ch.field}</code>
                <span class="cap-summary">{ch.summary}</span>
              </div>
              {#if ch.before !== undefined || ch.after !== undefined}
                <div class="cap-values">
                  <span class="cap-before">Before: <code>{formatDiffValue(ch.before)}</code></span>
                  <span class="cap-after">After: <code>{formatDiffValue(ch.after)}</code></span>
                </div>
              {/if}
            </li>
          {/each}
        </ul>
      </div>
    {/if}
  </div>
{/if}

<style>
  .review-wrap {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin-block-start: 2px;
  }
  .review {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
  }
  .cap-diff {
    border: 1px solid var(--border);
    border-inline-start: 2px solid var(--warning);
    border-radius: var(--radius-s);
    background: var(--bg);
    padding: 8px 10px;
    display: flex;
    flex-direction: column;
    gap: 6px;
    font-size: var(--fs-xs);
  }
  .cap-diff-meta {
    color: var(--text-dim);
  }
  .cap-diff-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .cap-diff-item {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .cap-diff-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
  }
  .cap-field {
    font-family: var(--font-mono);
    color: var(--text);
  }
  .cap-summary {
    color: var(--text);
  }
  .cap-values {
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding-inline-start: 8px;
    color: var(--text-dim);
  }
  .cap-before code,
  .cap-after code {
    font-family: var(--font-mono);
    word-break: break-all;
  }
</style>
