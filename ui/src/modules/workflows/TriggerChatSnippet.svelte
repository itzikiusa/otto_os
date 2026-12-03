<script lang="ts">
  // Copy-paste chat (Slack/Telegram) message that starts a workflow by name.
  import { onDestroy } from 'svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { copyTextOrThrow } from '../../lib/clipboard';
  import { toasts } from '../../lib/toast.svelte';
  import { chatSnippetFor } from './triggerHelpers';

  let { workflowName = '' }: { workflowName?: string } = $props();

  const chatSnippet = $derived(chatSnippetFor(workflowName));
  let copied = $state(false);
  let copiedTimer: ReturnType<typeof setTimeout> | null = null;
  onDestroy(() => {
    if (copiedTimer) {
      clearTimeout(copiedTimer);
      copiedTimer = null;
    }
  });

  async function copyChat(): Promise<void> {
    try {
      await copyTextOrThrow(chatSnippet);
      copied = true;
      if (copiedTimer) clearTimeout(copiedTimer);
      copiedTimer = setTimeout(() => {
        copied = false;
        copiedTimer = null;
      }, 1500);
    } catch {
      toasts.error('Couldn’t copy to the clipboard', 'Select the text and copy it manually.');
    }
  }
</script>

<div class="chat-trig">
  <div class="st-head">
    <span class="tp-title">Trigger from chat</span>
    <button class="btn ghost small" onclick={copyChat}>
      <Icon name={copied ? 'check' : 'copy'} size={12} /> {copied ? 'Copied' : 'Copy'}
    </button>
  </div>
  <p class="st-hint">
    Post this in a Slack/Telegram channel where the Otto bot is configured for
    this workspace, then <strong>pin it</strong> to reuse it. The bot matches the
    workflow by <strong>Name</strong> and starts a run (case, spacing and dash style
    don’t matter; an unknown name gets a “Did you mean” reply).
  </p>
  <pre class="st-snip">{chatSnippet}</pre>
  <p class="st-hint">
    Reply <code>help</code> in the thread for all commands;
    <code>status</code> / <code>skip</code> / <code>abort</code> control a running run.
  </p>
</div>

<style>
  .chat-trig {
    margin-top: 8px;
    padding-top: 10px;
    border-top: 1px solid var(--border);
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .st-head {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .tp-title {
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text-dim);
    flex: 1;
  }
  .st-hint {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    line-height: 1.5;
  }
  .st-snip {
    margin: 0;
    padding: 8px 10px;
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    line-height: 1.5;
    white-space: pre-wrap;
    color: var(--text);
    overflow-x: auto;
  }
  code {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    background: var(--surface);
    padding: 1px 4px;
    border-radius: var(--radius-s);
  }
</style>
