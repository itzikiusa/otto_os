<script lang="ts">
  import { agentProviders } from '../../lib/providers';
  import type { ProductAttachment } from './types';

  let {
    branchChoices,
    storyAttachments,
    selectedBranch = $bindable(),
    approvedAttachmentSet,
    approvedAttachmentCount,
    toggleApprovedAttachment,
    inputText = $bindable(),
    composerEl = $bindable(),
    provider = $bindable(),
    sending,
    stopping,
    loading,
    loadError,
    handleKeydown,
    send,
  }: {
    branchChoices: readonly string[];
    storyAttachments: ProductAttachment[];
    selectedBranch: string;
    approvedAttachmentSet: ReadonlySet<string>;
    approvedAttachmentCount: number;
    toggleApprovedAttachment: (id: string) => void;
    inputText: string;
    composerEl: HTMLTextAreaElement | null;
    provider: string;
    sending: boolean;
    stopping: boolean;
    loading: boolean;
    loadError: string | null;
    handleKeydown: (event: KeyboardEvent) => void;
    send: () => Promise<void>;
  } = $props();
</script>

<!-- ── Grounding controls (OT-32.26): explicit branch + approved attachments ── -->
{#if branchChoices.length > 0 || storyAttachments.length > 0}
  <div class="grounding-controls" aria-label="Chat grounding context">
    {#if branchChoices.length > 0}
      <label class="gc-branch">
        <span class="dim">Branch</span>
        <select
          class="input gc-sel"
          aria-label="Repository branch for grounding"
          bind:value={selectedBranch}
          disabled={sending || stopping || loading}
        >
          {#each branchChoices as b (b)}
            <option value={b}>{b}</option>
          {/each}
        </select>
      </label>
    {/if}
    {#if storyAttachments.length > 0}
      <div class="gc-attachments" role="group" aria-label="Approved attachments for grounding">
        <span class="dim">Approved mockups ({approvedAttachmentCount}/{storyAttachments.length})</span>
        <div class="gc-att-list">
          {#each storyAttachments as att (att.id)}
            <label class="gc-att-pill" class:checked={approvedAttachmentSet.has(att.id)}>
              <input
                type="checkbox"
                checked={approvedAttachmentSet.has(att.id)}
                onchange={() => toggleApprovedAttachment(att.id)}
                disabled={sending || stopping || loading}
              />
              <span>{att.filename}</span>
            </label>
          {/each}
        </div>
      </div>
    {/if}
  </div>
{/if}

<!-- ── Input ─────────────────────────────────────────────────────────────── -->
<div class="input-area">
  <textarea dir="auto" aria-label="Message"
    bind:this={composerEl}
    class="msg-input"
    placeholder="Describe the idea or ask for a change… (Enter to send, Shift+Enter for newline)"
    bind:value={inputText}
    onkeydown={handleKeydown}
    disabled={sending || stopping || loading || Boolean(loadError)}
    rows={3}
  ></textarea>
  <label class="rc-provider" title="The agent that answers the next message">
    <span class="dim">Agent</span>
    <select bind:value={provider} aria-label="Chat agent" disabled={sending || stopping || loading || Boolean(loadError)}>
      {#each agentProviders() as p (p)}<option value={p}>{p}</option>{/each}
    </select>
  </label>
  <button
    class="send-btn"
    onclick={() => void send()}
    disabled={sending || stopping || loading || Boolean(loadError) || !inputText.trim()}
  >
    {stopping ? 'Stopping…' : sending ? 'Sending…' : 'Send'}
  </button>
</div>

<style>
  /* ── Input area ─────────────────────────────────────────────────────────── */
  .input-area {
    flex-shrink: 0;
    display: flex;
    gap: 8px;
    padding: 8px 8px 0;
    border-top: 1px solid var(--border);
    flex-wrap: wrap;
  }
  .rc-provider {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-s);
    margin-inline-end: auto;
    min-width: 0;
  }
  .rc-provider .dim {
    color: var(--text-dim);
  }
  .rc-provider select {
    padding: 2px 6px;
  }

  .msg-input {
    flex: 1 1 100%;
    min-width: 0;
    resize: none;
    padding: 6px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface);
    color: var(--text);
    font-size: var(--fs-m);
    font-family: inherit;
    line-height: 1.5;
    transition: border-color var(--dur-fast);
    outline: none;
  }
  .msg-input:focus {
    border-color: var(--accent-text); box-shadow: 0 0 0 3px var(--accent-soft-strong)
  }
  .msg-input:disabled {
    opacity: var(--disabled-opacity);
    cursor: not-allowed;
  }

  .send-btn {
    flex-shrink: 0;
    align-self: flex-end;
    padding: 6px 14px;
    border: 1px solid var(--accent);
    border-radius: var(--radius-s);
    background: var(--accent-solid);
    color: var(--accent-contrast);
    font-size: var(--fs-s);
    font-weight: 600;
    cursor: pointer;
    white-space: nowrap;
    transition: opacity var(--dur-fast);
  }
  .send-btn:hover:not(:disabled) {
    opacity: 0.88;
  }
  .send-btn:disabled {
    opacity: var(--disabled-opacity);
    cursor: not-allowed;
  }

  /* ── Grounding controls (OT-32.26) ─────────────────────────────────────── */
  .grounding-controls {
    display: flex;
    align-items: center;
    gap: var(--sp-3);
    flex-wrap: wrap;
    padding-block: var(--sp-2);
    padding-inline: var(--sp-3);
    border-top: 1px solid var(--border);
    background: var(--surface-2);
    font-size: var(--fs-xs);
  }
  .gc-branch,
  .gc-attachments,
  .gc-att-list {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    flex-wrap: wrap;
  }
  .gc-sel {
    font-size: var(--fs-xs);
    padding-block: 2px;
    padding-inline: var(--sp-2);
  }
  .gc-att-pill {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-1);
    padding-block: 2px;
    padding-inline: var(--sp-2);
    border: 1px solid var(--border);
    border-radius: 999px;
    background: var(--surface);
    color: var(--text-dim);
    cursor: pointer;
    user-select: none;
  }
  .gc-att-pill.checked {
    border-color: var(--accent-line);
    background: var(--accent-soft);
    color: var(--text);
  }
</style>
