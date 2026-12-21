<script lang="ts">
  import type { SecurityFinding } from '../../../lib/api/types';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import type { ExtractedSnippet } from './securitySnippet';
  import { repoDisplayName } from './securityViewModel';

  let {
    finding, commit, repoLabels, snip, loading, error, revealed, onretry, onreveal, onopen,
  }: {
    finding: SecurityFinding;
    commit: string | null;
    repoLabels?: ReadonlyMap<string, string>;
    snip: ExtractedSnippet | undefined;
    loading: boolean;
    error: string | undefined;
    revealed: boolean;
    onretry: () => void;
    onreveal: () => void;
    onopen: () => void;
  } = $props();
</script>

<div class="sec-snippet" data-testid="security-code-snippet">
  {#if loading}
    <LoadState what="code snippet" variant="compact" loading empty />
  {:else if error}
    <LoadState variant="compact" what="current file" error={error} empty
      {onretry} />
  {:else}
    {#if snip}
      {#if commit}
        <p class="sec-muted">Current checkout · The reported line belongs to commit {commit}. Its contents may have changed.</p>
      {/if}
      <div class="sec-snippet-bar">
        <span class="sec-muted" dir="ltr">
          {repoDisplayName(finding.root, repoLabels)} · {finding.path}{snip.highlightStart ? `:${snip.highlightStart}` : ''}
          {#if snip.inferredLine} (matched dependency){/if}
        </span>
        <div class="sec-inline-actions">
          {#if snip.isSecret && !commit}
            <button type="button" class="btn small ghost" onclick={onreveal}>
              <Icon name={revealed ? 'eyeOff' : 'eye'} size={12} />
              {revealed ? 'Hide line' : 'Reveal line'}
            </button>
          {/if}
          <button type="button" class="btn small ghost" onclick={onopen}>
            Open in IDE
          </button>
        </div>
      </div>
      {#if snip.binary}
        <p class="sec-muted">Binary file preview is unavailable.</p>
      {:else if snip.lines.length === 0}
        <p class="sec-muted">File is empty.</p>
      {:else}
        <pre class="sec-code" dir="ltr">{#each snip.lines as line (line.lineNumber)}<span
              class="sec-code-line"
              class:sec-code-hit={line.highlighted}
            ><span class="sec-code-ln">{line.lineNumber}</span><span class="sec-code-text">{line.text}</span></span>{/each}</pre>
      {/if}
    {/if}
  {/if}
</div>

<style>
  .sec-inline-actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-3);
  }
  .sec-muted {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    margin: 0;
  }
  .sec-snippet {
    display: grid;
    gap: var(--sp-3);
    padding: var(--sp-4);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
    min-inline-size: 0;
  }
  .sec-snippet-bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-3);
  }
  .sec-code {
    margin: 0;
    padding: var(--sp-3) 0;
    overflow-x: auto;
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    line-height: 1.5;
    color: var(--text);
  }
  .sec-code-line {
    display: flex;
    gap: var(--sp-4);
    padding-inline: var(--sp-4);
    white-space: pre;
  }
  .sec-code-hit {
    background: var(--warning-soft);
    border-inline-start: 2px solid var(--warning);
  }
  .sec-code-ln {
    min-inline-size: 36px;
    text-align: end;
    color: var(--text-dim);
    user-select: none;
    flex-shrink: 0;
  }
  .sec-code-text {
    color: var(--text);
  }
</style>
