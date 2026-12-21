<script module lang="ts">
  import { getDateTimeFormat } from '../../lib/intlCache';
  // Hoisted once per module so typing or message renders don't allocate encoders/formatters.
  const utf8Encoder = new TextEncoder();
  const chatTimeFmt = getDateTimeFormat(undefined, { hour: '2-digit', minute: '2-digit' });
  function formatChatTime(iso: string): string {
    const d = new Date(iso);
    return Number.isNaN(d.getTime()) ? iso : chatTimeFmt.format(d);
  }
</script>

<script lang="ts">
  import { newId } from '../../lib/id';
  import { tick, untrack } from 'svelte';
  import type { RoomMessage, RoomAction } from '../../lib/api/room-types';
  import Icon from '../../lib/components/Icon.svelte';
  let {
    messages, memberId, mention, onread, speechOnly = false,
    send,
    connected,
    recapState = null,
    draft: initialDraft = '',
    ondraft,
    pending: initialPending = null,
    onpending,
  }: {
    messages: RoomMessage[];
    memberId: string;
    mention: number | null;
    onread: (seq: number) => void;
    speechOnly?: boolean;
    send: (action: RoomAction) => boolean;
    connected: boolean;
    recapState?: string | null;
    draft?: string;
    ondraft?: (next: string) => void;
    pending?: { text: string; nonce: string } | null;
    onpending?: (next: { text: string; nonce: string } | null) => void;
  } = $props();
  let draft = $state(untrack(() => initialDraft));
  // Codex UX #128: pending unconfirmed message stays independent from the active
  // composer draft so Retry / Discard never clobber newly typed text.
  let pending = $state<{ text: string; nonce: string } | null>(untrack(() => initialPending));
  $effect(() => { ondraft?.(draft); });
  $effect(() => { onpending?.(pending); });
  const delivered = $derived(pending && messages.some(m => m.member_id === memberId && m.nonce === pending?.nonce));
  const bytes = $derived(utf8Encoder.encode(draft).length);
  let formEl = $state<HTMLFormElement | null>(null);
  let inputEl = $state<HTMLTextAreaElement | null>(null);
  let refocus = false;

  // Codex UX #127: state-aware privacy copy (accurate for both live agent and consented recap).
  const privacyHint = $derived.by(() => {
    if (speechOnly) return 'Shared with the room. Microphone-only capture excludes chat.';
    if (recapState === 'capturing') {
      return 'Shared with this room — not sent to the live agent. Recap capture is active, so messages are saved in the host’s local archive.';
    }
    if (recapState === 'pending_consent' || recapState === 'ready' || recapState === 'paused') {
      return 'Shared with this room — not sent to the live agent. Included in a room recap only while capture is active with everyone’s consent.';
    }
    return 'Shared with this room — not sent to the live agent. Included in a room recap only if everyone consents to capture.';
  });

  function submit() {
    if (!connected || pending) return;
    if (!draft.trim() || bytes > 4096) return;
    refocus = !!formEl?.contains(document.activeElement);
    const next = { text: draft, nonce: newId() };
    pending = next;
    draft = '';
    send({ type: 'chat', ...next });
  }
  function retryPending() {
    if (!connected || !pending) return;
    send({ type: 'chat', ...pending });
  }
  function discardPending() {
    pending = null;
    void tick().then(() => inputEl?.focus());
  }
  function onDraftKey(event: KeyboardEvent): void {
    if (event.key === 'Enter' && (event.metaKey || event.ctrlKey) && !event.isComposing && event.keyCode !== 229) {
      event.preventDefault();
      submit();
    }
  }
  $effect(() => {
    if (delivered && pending) {
      pending = null;
      if (refocus) { refocus = false; void tick().then(() => inputEl?.focus()); }
    }
  });

  let listEl = $state<HTMLDivElement | null>(null);
  let atBottom = $state(true);
  function onScroll(): void {
    const el = listEl;
    if (el) atBottom = el.scrollHeight - el.scrollTop - el.clientHeight < 48;
  }
  function toBottom(): void {
    const el = listEl;
    if (!el) return;
    el.scrollTop = el.scrollHeight;
    atBottom = true;
  }
  let paintedFor = -1;
  $effect(() => {
    const last = messages.at(-1)?.seq ?? -1;
    const first = paintedFor < 0;
    paintedFor = last;
    if (first || untrack(() => atBottom)) void tick().then(toBottom);
  });
</script>
<section aria-label="Room chat">
  <h2>Chat</h2><p class="hint">{privacyHint}</p>
  {#if mention}<button class="btn small" onclick={() => {const target = listEl?.querySelector<HTMLElement>(`[data-seq="${mention}"]`); if (target && mention) {target.focus(); target.scrollIntoView({block:'nearest'}); onread(mention);}}}>Jump to latest unread mention</button>{/if}
  <div class="log">
    <div class="messages" bind:this={listEl} onscroll={onScroll} role="log" aria-label="Room messages" aria-relevant="additions">
      {#if !messages.length}<p class="hint">Say hello to the room.</p>{/if}
      {#each messages as message (message.seq)}<article data-seq={message.seq} tabindex="-1" class:mentioned={message.seq === mention}><header><strong>{message.name}</strong><time datetime={message.created_at}>{formatChatTime(message.created_at)}</time></header><p>{message.text}</p></article>{/each}
    </div>
    {#if !atBottom && messages.length > 0}
      <button class="btn small jump" type="button" onclick={toBottom}><Icon name="arrowDown" size={12} /> Jump to latest</button>
    {/if}
  </div>
  {#if pending}
    <div class="pending-bar">
      <div class="pending-meta">
        <span class="pending-label">{connected ? 'Sending message…' : 'Waiting to send:'}</span>
        <span class="pending-text" title={pending.text}>{pending.text}</span>
      </div>
      <div class="pending-actions">
        <button class="btn small" type="button" disabled={!connected} onclick={retryPending}>Resend</button>
        <button class="btn small ghost" type="button" onclick={discardPending}>Discard</button>
      </div>
    </div>
  {/if}
  <form bind:this={formEl} onsubmit={(event) => { event.preventDefault(); submit(); }}>
    <label for="room-message">Message everyone</label>
    <textarea dir="auto" id="room-message" bind:this={inputEl} bind:value={draft} onkeydown={onDraftKey} aria-keyshortcuts="Meta+Enter Control+Enter" rows="3" placeholder={connected ? 'Write a message…' : 'Reconnecting — your draft is saved here'}></textarea>
    <div class="send-row"><span class:too-long={bytes > 4096}>{bytes > 4096 ? 'Message exceeds 4 KiB' : ''}</span>
      <button class="btn" type="submit" title="Send (⌘↵)" disabled={!!pending || !connected || !draft.trim() || bytes > 4096}>Send</button>
    </div>
  </form>
</section>
<style>
  section { position: relative; padding: 16px; display: flex; flex: 1; min-height: 0; flex-direction: column; gap: 8px; }
  h2 { font-size: var(--fs-m); margin: 0; } .hint { color: var(--text-dim); font-size: var(--fs-s); margin: 0; }
  .log { position: relative; flex: 1; min-height: 0; display: flex; flex-direction: column; }
  .messages { flex: 1; overflow-y: auto; min-height: 0; }
  .jump { position: absolute; inset-inline-start: 50%; bottom: 8px; transform: translateX(-50%); box-shadow: var(--glass-shadow); }
  :global([dir='rtl']) .jump { transform: translateX(50%); }
  .pending-bar { display: flex; align-items: center; justify-content: space-between; gap: 8px; padding: 8px 10px; border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--warning-soft); font-size: var(--fs-s); }
  .pending-meta { display: flex; flex-direction: column; gap: 2px; min-width: 0; flex: 1; }
  .pending-label { font-size: var(--fs-xs); color: var(--text-dim); }
  .pending-text { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--text); }
  .pending-actions { display: flex; align-items: center; gap: 4px; flex-shrink: 0; }
  form { flex-shrink: 0; }
  article.mentioned, article:focus {background:var(--accent-soft);}
  article { padding-block: 12px; } header { display: flex; justify-content: space-between; gap: 8px; }
  time { color: var(--text-dim); font-size: var(--fs-s); } article p { white-space: pre-wrap; overflow-wrap: anywhere; margin-block: 4px 0; line-height: 1.5; }
  form { display: grid; gap: 8px; } textarea { resize: vertical; width: 100%; min-height: 64px; max-height: 180px; }
  label { font-size: var(--fs-s); } .send-row { display: flex; justify-content: space-between; align-items: center; gap: 8px; } .too-long { color: var(--danger); }
</style>
