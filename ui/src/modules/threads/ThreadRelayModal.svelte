<script lang="ts">
  // Multiline relay review modal (OT-03.26): keeps the multiline source excerpt
  // separate from the author's note and renders line-level excerpt diffs when
  // the source turn changes before send. Loaded lazily by relatedMessage.ts.
  import { announceShown } from '../../lib/announce.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import type { LinkedExcerptDiff } from './childQuoteRelay';
  import { composeRelayMessage, type RelayReviewModalResult } from './relayContext';

  interface Props {
    title: string;
    message: string;
    confirmLabel: string;
    excerpt: string;
    authorNote: string;
    placeholder: string;
    diff: LinkedExcerptDiff | null;
    onresolve: (result: RelayReviewModalResult | null) => void;
  }

  let {
    title,
    message,
    confirmLabel,
    excerpt,
    authorNote: initialNote,
    placeholder,
    diff,
    onresolve,
  }: Props = $props();

  let note = $state('');
  $effect(() => {
    note = initialNote;
  });
  let error = $state<string | null>(null);
  const noteId = $props.id();

  function submit(): void {
    const composedText = composeRelayMessage(excerpt, note);
    if (!composedText.trim()) {
      error = 'Write a message first';
      return;
    }
    onresolve({ authorNote: note, composedText });
  }

  function onKeydown(e: KeyboardEvent): void {
    if ((e.metaKey || e.ctrlKey) && e.key === 'Enter') {
      e.preventDefault();
      submit();
    }
  }
</script>

<Modal {title} width={560} onclose={() => onresolve(null)}>
  <div class="trm-body" data-testid="thread-relay-modal">
    <p class="trm-msg" dir="auto">{message}</p>

    {#if diff?.changed}
      <section class="trm-diff" aria-label="Source excerpt changes" data-testid="thread-relay-diff">
        <div class="trm-sec-head">
          <Icon name="columns" size={12} />
          <span>Source updated · {diff.summary}</span>
        </div>
        <div class="trm-diff-lines" dir="auto">
          {#each diff.lines as line, idx (`${idx}:${line.kind}`)}
            {#if line.kind !== 'unchanged'}
              <div class="trm-diff-line trm-diff-{line.kind}">
                <span class="trm-diff-sign" aria-hidden="true">{line.kind === 'added' ? '+' : '−'}</span>
                <span class="trm-diff-text">{line.text}</span>
              </div>
            {/if}
          {/each}
        </div>
      </section>
    {/if}

    {#if excerpt.trim()}
      <section class="trm-excerpt" aria-label="Quoted source excerpt">
        <div class="trm-sec-head">
          <Icon name="comment" size={12} />
          <span>Linked source excerpt (preserved verbatim)</span>
        </div>
        <pre class="trm-excerpt-pre" dir="auto" data-testid="thread-relay-excerpt">{excerpt.trim()}</pre>
      </section>
    {/if}

    <div class="trm-field">
      <label class="trm-label" for={noteId}>{excerpt.trim() ? 'Your note (optional)' : 'Message'}</label>
      <textarea
        id={noteId}
        class="trm-textarea"
        bind:value={note}
        rows={excerpt.trim() ? 3 : 4}
        dir="auto"
        {placeholder}
        data-testid="thread-relay-note"
        oninput={() => { if (error) error = null; }}
        onkeydown={onKeydown}
      ></textarea>
      {#if error}<p class="trm-error" use:announceShown={{ text: error, assertive: true }}>{error}</p>{/if}
    </div>

    <div class="trm-actions">
      <button type="button" class="btn small ghost" onclick={() => onresolve(null)}>Cancel</button>
      <button type="button" class="btn small primary" data-testid="thread-relay-confirm" onclick={submit}>
        {confirmLabel}
      </button>
    </div>
  </div>
</Modal>

<style>
  .trm-body { display: flex; flex-direction: column; gap: var(--sp-3); min-inline-size: 0; }
  .trm-msg { margin: 0; font-size: var(--fs-s); color: var(--text-dim); }
  .trm-sec-head { display: flex; align-items: center; gap: 6px; font-size: var(--fs-xs); font-weight: 600; color: var(--text-dim); margin-block-end: 4px; }
  .trm-diff { padding: 8px 10px; border: 1px solid var(--warning); border-radius: var(--radius-m); background: var(--warning-soft); }
  .trm-diff-lines { display: flex; flex-direction: column; gap: 2px; max-block-size: 140px; overflow-y: auto; font-family: var(--font-mono); font-size: var(--fs-xs); }
  .trm-diff-line { display: flex; gap: 6px; padding: 1px 4px; border-radius: var(--radius-s); white-space: pre-wrap; overflow-wrap: anywhere; }
  .trm-diff-added { background: var(--success-soft); color: var(--success); }
  .trm-diff-removed { background: var(--danger-soft); color: var(--danger); }
  .trm-diff-sign { flex-shrink: 0; font-weight: 600; }
  .trm-excerpt { padding: 8px 10px; border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--surface-2); }
  .trm-excerpt-pre { margin: 0; max-block-size: 180px; overflow-y: auto; white-space: pre-wrap; overflow-wrap: anywhere; font: inherit; font-size: var(--fs-s); color: var(--text); }
  .trm-field { display: flex; flex-direction: column; gap: 4px; }
  .trm-label { font-size: var(--fs-xs); font-weight: 600; color: var(--text-dim); }
  .trm-textarea { inline-size: 100%; padding: 8px 10px; border: 1px solid var(--border-strong); border-radius: var(--radius-m); background: var(--surface); color: var(--text); font: inherit; font-size: var(--fs-m); resize: vertical; }
  .trm-textarea:focus { outline: 2px solid var(--accent-text); outline-offset: -1px; }
  .trm-error { margin: 0; font-size: var(--fs-xs); color: var(--danger); }
  .trm-actions { display: flex; justify-content: flex-end; gap: var(--sp-2); }
</style>
