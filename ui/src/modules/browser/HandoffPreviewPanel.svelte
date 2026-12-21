<script lang="ts">
  import { plural } from '../../lib/plural';
  import Icon from '../../lib/components/Icon.svelte';
  import type { AuthExpiryPreflight, HandoffPreviewSummary } from './handoffPreview';

  let {
    preview,
    authPreflight,
    ontogglefragment,
    onclose,
  }: {
    preview: HandoffPreviewSummary;
    authPreflight: AuthExpiryPreflight;
    ontogglefragment: (id: string) => void;
    onclose: () => void;
  } = $props();
</script>

<div class="hp-panel" data-testid="handoff-preview-panel" data-source-url={preview.activePageUrl}>
  <div class="hp-head">
    <div class="hp-title">
      <Icon name="eye" size={12} />
      <span>Handoff preview · {plural(preview.includedCount, 'fragment')} ({preview.totalChars} chars)</span>
    </div>
    <button
      type="button"
      class="icon-btn"
      aria-label="Close handoff preview"
      title="Close handoff preview"
      onclick={onclose}
    >
      <Icon name="x" size={12} />
    </button>
  </div>

  <div class="hp-source">
    Bound source: <code dir="ltr">{preview.activePageUrl}</code>
  </div>

  {#if authPreflight.severity !== 'ok'}
    <div class="hp-alert" class:expired={authPreflight.expired} data-testid="handoff-auth-warning">
      <Icon name="warning" size={12} />
      <div>
        <strong>{authPreflight.expired ? 'Login expired before reading' : 'Login expiring soon'}:</strong>
        <span>{authPreflight.reason} {authPreflight.actionHint}</span>
      </div>
    </div>
  {/if}

  {#if preview.staleSelectionDropped && preview.staleSelectionReason}
    <div class="hp-note" data-testid="handoff-stale-dropped">
      <Icon name="shield" size={12} />
      <span>{preview.staleSelectionReason}</span>
    </div>
  {/if}

  {#if preview.omittedByBudgetCount > 0}
    <div class="hp-note" data-testid="handoff-budget-omitted">
      <Icon name="warning" size={12} />
      <span>{plural(preview.omittedByBudgetCount, 'fragment')} omitted to stay within the handoff size budget. Exclude earlier items to include them.</span>
    </div>
  {/if}

  <div class="hp-section">
    <div class="hp-sec-label trusted">Human-authored guidance (trusted)</div>
    <p class="hp-guidance" dir="auto">
      {preview.humanGuidance || 'No question typed yet — only selected fragments below will attach.'}
    </p>
  </div>

  <div class="hp-section">
    <div class="hp-sec-label untrusted">Untrusted web page content (fenced data only)</div>
    {#if preview.directiveWarnings.length > 0}
      <div class="hp-alert expired" data-testid="handoff-directive-warning">
        <Icon name="shield" size={12} />
        <span>
          {plural(preview.directiveWarnings.length, 'instruction-like line')} detected in web content — isolated inside data fence so the agent will not follow them.
        </span>
      </div>
    {/if}

    {#if preview.fragments.length === 0}
      <p class="hp-dim">No fragments selected on this page yet.</p>
    {:else}
      <ul class="hp-list">
        {#each preview.fragments as frag (frag.id)}
          <li class="hp-item" class:excluded={!frag.included}>
            <label class="hp-check">
              <input
                type="checkbox"
                checked={frag.included}
                disabled={!!frag.omittedByBudget}
                onchange={() => ontogglefragment(frag.id)}
              />
              <span class="hp-frag-label">{frag.label}</span>
              <span class="hp-dim">({frag.chars} chars)</span>
              {#if frag.omittedByBudget}
                <span class="hp-dim" data-testid="handoff-frag-omitted">· {frag.omittedReason || 'Omitted (size budget)'}</span>
              {/if}
            </label>
            <p class="hp-frag-text" dir="auto">{frag.text.slice(0, 180)}</p>
            {#if frag.note && frag.included}
              <p class="hp-frag-note" dir="auto">Human note: {frag.note}</p>
            {/if}
          </li>
        {/each}
      </ul>
    {/if}
  </div>
</div>

<style>
  .hp-panel {
    margin-block: 0;
    margin-inline: 12px;
    padding-block: 8px;
    padding-inline: 10px;
    border: 1px solid var(--border);
    border-block-end: 0;
    border-start-start-radius: var(--radius-m);
    border-start-end-radius: var(--radius-m);
    background: var(--bg);
    display: flex;
    flex-direction: column;
    gap: 8px;
    max-block-size: 240px;
    overflow-y: auto;
    font-size: var(--fs-xs);
  }
  .hp-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .hp-title {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-weight: 600;
    color: var(--text);
  }
  .hp-source {
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }
  .hp-source code {
    font-family: var(--font-mono);
    color: var(--text);
  }
  .hp-alert {
    display: flex;
    align-items: flex-start;
    gap: 6px;
    padding-block: 6px;
    padding-inline: 8px;
    border-radius: var(--radius-s);
    background: var(--info-soft);
    color: var(--info);
  }
  .hp-alert.expired {
    background: var(--warning-soft);
    color: var(--warning);
  }
  .hp-note {
    display: flex;
    align-items: center;
    gap: 6px;
    padding-block: 4px;
    padding-inline: 8px;
    border-radius: var(--radius-s);
    background: var(--surface);
    color: var(--text-dim);
  }
  .hp-section {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .hp-sec-label {
    font-weight: 600;
    letter-spacing: 0.06em;
    text-transform: uppercase;
  }
  .hp-sec-label.trusted {
    color: var(--success);
  }
  .hp-sec-label.untrusted {
    color: var(--warning);
  }
  .hp-guidance,
  .hp-dim,
  .hp-frag-text,
  .hp-frag-note {
    margin: 0;
  }
  .hp-guidance {
    color: var(--text);
    padding-block: 4px;
    padding-inline: 8px;
    border-radius: var(--radius-s);
    background: var(--surface);
  }
  .hp-dim {
    color: var(--text-dim);
  }
  .hp-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .hp-item {
    padding-block: 6px;
    padding-inline: 8px;
    border: 1px solid var(--separator);
    border-radius: var(--radius-s);
    background: var(--surface);
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .hp-item.excluded {
    opacity: var(--disabled-opacity);
  }
  .hp-check {
    display: flex;
    align-items: center;
    gap: 6px;
    cursor: pointer;
  }
  .hp-frag-label {
    font-weight: 500;
    color: var(--text);
  }
  .hp-frag-text {
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }
  .hp-frag-note {
    color: var(--accent-text);
  }
</style>
