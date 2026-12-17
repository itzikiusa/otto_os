<script lang="ts">
  import { plural } from '../plural';
  // Shared "Send to agent" dialog — B2a.
  //
  // Workflow:
  //   1. On mount (or when open becomes true) → POST /preview → show the
  //      operator the redacted packet + a "Redacted: N secrets, M PII" badge.
  //   2. If the operator clicks Send → POST /send → closes the dialog with a
  //      toast confirmation.
  //
  // Props:
  //   workspaceId  — workspace that owns both the source data and the target session.
  //   sessionId    — the agent session to inject into (null = let user pick).
  //   kind         — 'api' | 'db' | 'broker' (label + icon only; payload shape is free).
  //   payload      — the raw JSON value to redact and inject.
  //   onclose      — called when the dialog should be dismissed (cancel or after send).
  import { onDestroy, untrack } from 'svelte';
  import { api } from '../api/client';
  import { ws } from '../stores/workspace.svelte';
  import { toasts } from '../toast.svelte';
  import { toastError } from '../toastError';
  import Modal from './Modal.svelte';
  import Badge from './Badge.svelte';
  import LoadState from './LoadState.svelte';
  import { loadErrorText } from '../loadError';
  import type {
    ContextPacketKind,
    ContextPacketPreviewResp,
    RedactionHit,
    Session,
  } from '../api/types';

  interface Props {
    workspaceId: string;
    sessionId: string | null;
    kind: ContextPacketKind;
    payload: unknown;
    onclose: () => void;
  }
  let { workspaceId, sessionId, kind, payload, onclose }: Props = $props();

  // ── State ─────────────────────────────────────────────────────────────────
  // The session the operator wants to target. Defaults to the prop, falls back
  // to the currently-focused workspace session, or lets the user pick.
  let pickedSessionId = $state<string | null>(untrack(() => sessionId));

  // Preview result (null = not yet loaded, 'loading' = in-flight).
  type PreviewState = 'loading' | ContextPacketPreviewResp | null;
  let preview = $state<PreviewState>(null);
  let previewErr = $state<string | null>(null);

  let sending = $state(false);
  let previewSeq = 0;
  let previewAbort: AbortController | null = null;
  let destroyed = false;

  onDestroy(() => {
    destroyed = true;
    previewSeq++;
    previewAbort?.abort();
    previewAbort = null;
  });

  // Derive the running agent sessions so the operator can pick one.
  const agentSessions = $derived(
    ws.plainAgentSessions.filter((s: Session) => s.status !== 'exited'),
  );

  // ── Preview logic ─────────────────────────────────────────────────────────
  async function loadPreview(sid: string) {
    const seq = ++previewSeq;
    previewAbort?.abort();
    const ctl = new AbortController();
    previewAbort = ctl;
    preview = 'loading';
    previewErr = null;
    try {
      const resp = await api.post<ContextPacketPreviewResp>(
        `/workspaces/${encodeURIComponent(workspaceId)}/agents/${encodeURIComponent(sid)}/context-packet/preview`,
        { kind, payload },
        ctl.signal,
      );
      if (seq !== previewSeq || ctl.signal.aborted || destroyed || pickedSessionId !== sid) return;
      preview = resp;
    } catch (e) {
      if (seq !== previewSeq || ctl.signal.aborted || destroyed || pickedSessionId !== sid) return;
      previewErr = loadErrorText(e);
      preview = null;
    }
  }

  // Trigger a preview whenever the target session resolves.
  $effect(() => {
    const sid = pickedSessionId;
    if (sid) {
      void loadPreview(sid);
    } else {
      previewSeq++;
      previewAbort?.abort();
      previewAbort = null;
      preview = null;
      previewErr = null;
    }
  });

  // ── Send ──────────────────────────────────────────────────────────────────
  async function sendPacket() {
    const sid = pickedSessionId;
    if (!sid || sending) return;
    sending = true;
    try {
      const resp = await api.post<{ ok: boolean; size_bytes: number; redactions: RedactionHit[] }>(
        `/workspaces/${encodeURIComponent(workspaceId)}/agents/${encodeURIComponent(sid)}/context-packet/send`,
        { kind, payload },
      );
      const total = resp.redactions.reduce((s, h) => s + h.count, 0);
      const label = kindLabel(kind);
      toasts.success(
        total > 0
          ? `${label} sent — ${plural(total, 'secret')} redacted`
          : `${label} sent to agent`,
      );
      if (!destroyed) onclose();
    } catch (e) {
      toastError('Couldn’t send the context to the agent', e);
    } finally {
      sending = false;
    }
  }

  // ── Helpers ───────────────────────────────────────────────────────────────
  function kindLabel(k: ContextPacketKind): string {
    return k === 'api' ? 'API response' : k === 'db' ? 'DB result' : 'Broker message';
  }

  function redactionSummary(hits: RedactionHit[]): string {
    if (hits.length === 0) return 'No secrets detected';
    const parts = hits.map((h) => `${h.count} ${h.kind}`);
    return `Redacted: ${parts.join(', ')}`;
  }

  function previewJson(value: unknown): string {
    try { return JSON.stringify(value, null, 2); }
    catch { return String(value); }
  }
</script>

<Modal title="Send {kindLabel(kind)} to agent" width={560} {onclose}>
  {#snippet children()}
    <!-- Session picker (shown when sessionId prop is null OR agent list non-empty) -->
    {#if agentSessions.length > 0}
      <div class="field">
        <label for="cp-session">Target agent session</label>
        <select
          id="cp-session"
          bind:value={pickedSessionId}
          disabled={sending}
        >
          <option value={null}>— pick a session —</option>
          {#each agentSessions as s (s.id)}
            <option value={s.id}>{s.title || s.id.slice(0, 8)} ({s.status})</option>
          {/each}
        </select>
      </div>
    {:else}
      <p class="no-sessions">No running agent sessions in this workspace.</p>
    {/if}

    <!-- Preview pane -->
    {#if pickedSessionId}
      {#if preview === 'loading'}
        <div class="preview-loading">Previewing redactions…</div>
      {:else if previewErr}
        <LoadState variant="compact" what="the preview" error={previewErr} empty onretry={() => pickedSessionId && void loadPreview(pickedSessionId)} />
      {:else if preview}
        <!-- Redaction badge -->
        {@const total = (preview as ContextPacketPreviewResp).redactions.reduce((s, h) => s + h.count, 0)}
        <div class="redactions">
          <Badge tone={total > 0 ? 'warn' : 'ok'} label={redactionSummary((preview as ContextPacketPreviewResp).redactions)} />
        </div>
        <!-- Redacted payload preview (read-only) -->
        <div class="preview-wrap">
          <pre class="preview-code">{previewJson((preview as ContextPacketPreviewResp).redacted)}</pre>
        </div>
        <div class="size-hint">{(preview as ContextPacketPreviewResp).size_bytes} bytes will be injected</div>
      {/if}
    {/if}
  {/snippet}

  {#snippet footer()}
    <button class="btn-ghost" onclick={onclose} disabled={sending}>Cancel</button>
    <button
      class="btn-primary"
      onclick={sendPacket}
      disabled={sending || !pickedSessionId || preview === 'loading' || preview === null}
    >
      {sending ? 'Sending…' : 'Send to agent'}
    </button>
  {/snippet}
</Modal>

<style>
  .field {
    display: flex;
    flex-direction: column;
    gap: 4px;
    margin-bottom: 12px;
  }
  label {
    font-size: var(--fs-s);
    font-weight: 500;
    color: var(--text-dim);
  }
  select {
    padding: 6px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    color: var(--text);
    font-size: var(--fs-m);
  }
  .no-sessions {
    font-size: var(--fs-m);
    color: var(--text-dim);
    margin-bottom: 12px;
  }
  .preview-loading {
    font-size: var(--fs-m);
    color: var(--text-dim);
    margin-bottom: 8px;
  }
  .redactions {
    margin-bottom: 8px;
  }
  .preview-wrap {
    max-height: 260px;
    overflow-y: auto;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  .preview-code {
    margin: 0;
    padding: 10px 12px;
    font-size: var(--fs-s);
    font-family: var(--font-mono);
    white-space: pre-wrap;
    word-break: break-all;
  }
  .size-hint {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    margin-top: 6px;
    text-align: end;
  }
  .btn-ghost {
    padding: 6px 14px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: transparent;
    color: var(--text);
    cursor: pointer;
    font-size: var(--fs-m);
  }
  .btn-primary {
    padding: 6px 14px;
    border: none;
    border-radius: var(--radius-m);
    background: var(--accent-solid);
    color: var(--accent-contrast);
    cursor: pointer;
    font-size: var(--fs-m);
    font-weight: 500;
  }
  .btn-primary:disabled,
  .btn-ghost:disabled {
    opacity: var(--disabled-opacity);
    cursor: not-allowed;
  }
</style>
