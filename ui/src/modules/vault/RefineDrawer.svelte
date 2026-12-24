<script lang="ts">
  import { toastError } from '../../lib/toastError';
  import { loadErrorText } from '../../lib/loadError';
  import { announceShown } from '../../lib/announce.svelte';
  // "Refine with Otto" — the Refine view of the Vault's Detail pane.
  // One refine session per note (server-side): the first Send spawns it (the
  // POST is LONG — it resolves when the agent's turn completes), and ~800ms
  // after POSTing we poll GET refine-session until the session id lands so the
  // live terminal attaches while the agent is still typing. Once a session
  // exists the provider is locked (follow-up prompts reuse the same session).
  // The drawer is remounted per workspace, vault and note in NoteView, so
  // on mount we reattach to any session an earlier open of this note started.
  import { onMount } from 'svelte';
  import type { Poller } from '../../lib/poll';
  import { liveQuery } from '../../lib/live';
  import { now } from '../../lib/stores/now.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import DiffView from '../../lib/components/DiffView.svelte';
  import LazyTerminal from '../../lib/components/LazyTerminal.svelte';
  import AgentByline from '../../lib/components/AgentByline.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { refineNote, refineSession, resetRefineSession, vaultNote, writeVaultNote } from '../../lib/api/vault';
  import { agentProviders, defaultAgentProvider, harnessLabel } from '../../lib/providers';
  import { toasts } from '../../lib/toast.svelte';
  import { vault } from './vault.svelte';

  let { path }: { path: string } = $props();

  let provider = $state(defaultAgentProvider());
  let prompt = $state('');
  let sending = $state(false);
  let sessionId = $state<string | null>(null);
  let epoch = 0;

  // Live elapsed timer tracked via $effect so `send()` stays unit-test pure.
  let startedAt = $state(0);
  $effect(() => {
    if (sending) {
      startedAt = Date.now();
      resetError = '';
    } else startedAt = 0;
  });
  const elapsedSec = $derived(sending && startedAt ? Math.max(0, Math.floor((now() - startedAt) / 1000)) : 0);
  const elapsedLabel = $derived(elapsedSec >= 60 ? `${Math.floor(elapsedSec / 60)} min ${elapsedSec % 60} s` : `${elapsedSec} s`);

  const QUICK_PROMPTS = [
    { label: 'Tighten & clarify', text: 'Tighten the wording and improve clarity while preserving all technical details.' },
    { label: 'Check citations', text: 'Verify all code references, paths, and claims against the source repository and fix any stale details.' },
    { label: 'Add examples', text: 'Add concrete request/response or usage examples grounded in the actual codebase.' },
    { label: 'Fix formatting', text: 'Improve headings, tables, and formatting without losing any information.' },
  ];

  const providers = $derived(agentProviders());

  interface RefineResult {
    before: string;
    after?: string;
    hash: string;
    added: number;
    removed: number;
    summary: string;
    provider: string;
    at: number;
  }
  let result = $state.raw<RefineResult | null>(null);
  let showDiff = $state(false);
  let undoing = $state(false);
  let resetting = $state(false);
  let resetError = $state('');
  let queued = $state(false);
  let promptEl = $state<HTMLTextAreaElement | null>(null);
  function resizePrompt(): void {
    if (!promptEl) return;
    promptEl.style.height = 'auto';
    promptEl.style.height = `${Math.min(160, Math.max(36, promptEl.scrollHeight))}px`;
  }
  $effect(() => {
    void prompt;
    const raf = requestAnimationFrame(resizePrompt);
    return () => cancelAnimationFrame(raf);
  });

  /** Rough line delta (multiset diff) — enough for a "+N / −M lines" summary. */
  function lineDelta(before: string, after: string): { added: number; removed: number } {
    const count = new Map<string, number>();
    for (const l of before.split('\n')) count.set(l, (count.get(l) ?? 0) + 1);
    let added = 0;
    for (const l of after.split('\n')) {
      const n = count.get(l) ?? 0;
      if (n > 0) count.set(l, n - 1);
      else added += 1;
    }
    let removed = 0;
    for (const n of count.values()) removed += n;
    return { added, removed };
  }

  // -- session polling (starts ~800ms after the POST goes out) -----------------
  // Event-fed: the refine agent's session announces itself (`session_created`);
  // a disciplined 1 s poll (in-flight guard, hidden pause) only while the
  // event socket is down, a 10 s safety net otherwise.
  let pollDelay: ReturnType<typeof setTimeout> | null = null;
  let pollTimer: Poller | null = null;

  function stopPolling(): void {
    if (pollDelay) clearTimeout(pollDelay);
    pollTimer?.stop();
    pollDelay = null;
    pollTimer = null;
  }

  function startSessionPoll(): void {
    stopPolling();
    pollDelay = setTimeout(() => {
      pollTimer = liveQuery({ run: () => checkSession(), on: ['session_created'], fallbackMs: 1000, safetyMs: 10_000 });
    }, 800);
  }

  async function checkSession(): Promise<void> {
    if (!vault.current) return;
    const myEpoch = epoch, workspace = vault.wsId, id = vault.current.id;
    try {
      const s = await refineSession(workspace, id, path);
      if (myEpoch !== epoch || vault.wsId !== workspace || vault.current?.id !== id) return; // reset raced this poll
      if (s.session_id) {
        sessionId = s.session_id;
        stopPolling();
      }
    } catch {
      /* transient — next tick retries */
    }
  }

  async function send(): Promise<void> {
    const p = prompt.trim();
    if (!p || sending || !vault.current) return;
    sending = true;
    queued = false;
    result = null;
    const myEpoch = epoch;
    const wsId = vault.wsId;
    const vaultId = vault.current.id;
    const current = () => epoch === myEpoch && vault.wsId === wsId && vault.current?.id === vaultId;
    // Snapshot the note as it is on disk BEFORE the agent touches it (Undo).
    let before: string | null = null;
    try {
      before = (await vaultNote(wsId, vaultId, path)).raw;
    } catch {
      /* no snapshot → the turn still runs, just without Undo */
    }
    if (!current()) return;
    startSessionPoll();
    try {
      const r = await refineNote(wsId, vaultId, { path, prompt: p, provider });
      if (!current()) return; // reset or selection changed mid-turn — stale result
      sessionId = r.session_id;
      stopPolling();
      prompt = '';
      toasts.success('Refined', (r.reply.split('\n')[0] || 'done').slice(0, 200));
      if (before !== null) {
        try {
          const after = await vaultNote(wsId, vaultId, path);
          if (!current()) return;
          if (after.raw !== before) {
            result = {
              before,
              after: after.raw,
              hash: after.meta.hash,
              ...lineDelta(before, after.raw),
              summary: (r.reply.split('\n')[0] || '').slice(0, 200),
              provider,
              at: Date.now(),
            };
          }
        } catch {
          /* summary is best-effort */
        }
      }
      // Reload the agent's changes — safe even in Edit/Split mode when clean, never clobber dirty local edits.
      if (!vault.dirty && vault.notePath === path) {
        void vault.open(path);
      }
    } catch (e) {
      if (!current()) return;
      stopPolling();
      toastError('Couldn’t refine', e);
    } finally {
      if (current()) sending = false;
    }
  }

  /** Put the pre-turn text back (the agent's edit is the thing being undone). */
  async function undoRefine(): Promise<void> {
    const r = result;
    if (!r || undoing || !vault.current) return;
    if (vault.dirty) {
      toasts.error('Couldn’t undo the refine', 'Save or discard your own edits to this note first.');
      return;
    }
    undoing = true;
    try {
      await writeVaultNote(vault.wsId, vault.current.id, { path, content: r.before, if_hash: r.hash });
      result = null;
      toasts.success('Refine undone', 'The note is back to what it was before the agent’s edit.');
      if (!vault.dirty && vault.notePath === path) void vault.open(path);
    } catch (e) {
      toastError('Couldn’t undo the refine', e);
    } finally {
      undoing = false;
    }
  }

  /** Detach the note's session: unblocks a stuck/exited agent — the next Send
   *  starts a FRESH session with whatever provider is selected. */
  async function reset(): Promise<void> {
    if (!vault.current || resetting) return;
    // Mid-edit the agent may have half-written the note — say so before
    // detaching its session (an idle session can be dropped without asking).
    if (sending) {
      const ok = await confirmer.ask(
        'The agent is still editing this note. Stopping detaches its session and the edit may be left half-done; Send starts a fresh agent. Your note stays as it is on disk.',
        { title: 'Stop and start over?', confirmLabel: 'Stop and start over', danger: true },
      );
      if (!ok) return;
    }
    resetting = true;
    resetError = '';
    try {
      await resetRefineSession(vault.wsId, vault.current.id, path);
    } catch (e) {
      resetError = loadErrorText(e);
      toastError('Couldn’t reset', e);
      return;
    } finally {
      resetting = false;
    }
    epoch += 1;
    stopPolling();
    sessionId = null;
    sending = false;
    result = null;
  }

  onMount(() => {
    // Reattach an existing refine session for this note (survives drawer close).
    void checkSession();
    // "Review + fix" from the tree: consume the queued prompt but wait for an
    // explicit Send — the agent edits the note on disk, so it never starts on mount.
    const pending = vault.pendingRefine;
    if (pending && pending.path === path) {
      vault.pendingRefine = null;
      prompt = pending.prompt;
      queued = true;
    }
    return () => { epoch++; stopPolling(); };
  });
</script>

<div class="refine-drawer">
  <div class="bar">
    <span class="spark"><Icon name="zap" size={13} /></span>
    <select
      bind:value={provider}
      disabled={sending}
      title={sessionId
        ? 'Picking a different provider starts a fresh agent session on the next Send'
        : 'Agent provider'}
    >
      {#each providers as p (p)}
        <option value={p}>{harnessLabel(p)}</option>
      {/each}
    </select>
    <textarea dir="auto"
      bind:this={promptEl}
      bind:value={prompt}
      rows="1"
      aria-label="Refinement request"
      placeholder="Refine this note… (Enter sends, Shift+Enter newline)"
      disabled={sending}
      oninput={resizePrompt}
      onkeydown={(e) => {
        if (e.isComposing || e.keyCode === 229) return;
        if (e.key === 'Enter' && !e.shiftKey) {
          e.preventDefault();
          void send();
        }
      }}
    ></textarea>
    <button type="button" class="send" disabled={sending || !prompt.trim()} onclick={() => void send()}>
      {#if sending}<span class="spinner" style="--spinner-size: 10px" aria-hidden="true"></span> Refining… {elapsedLabel}{:else}Send{/if}
    </button>
    {#if sessionId || sending}
      <button
        type="button"
        class="btn small"
        disabled={resetting}
        title="Detach this note’s agent session — unblocks a stuck or exited agent; the next Send starts a fresh one"
        onclick={() => void reset()}
      >
        <Icon name="refresh" size={12} /> {resetting ? 'Stopping…' : 'Stop and start over…'}
      </button>
    {/if}
  </div>

  {#if resetError}
    <div class="notice-err">
      <LoadState variant="compact" what="session" errorTitle="Couldn’t reset session" error={resetError} empty onretry={() => void reset()} />
    </div>
  {/if}

  {#if !sending && !prompt.trim()}
    <div class="quick-row" role="group" aria-label="Quick refine prompts">
      {#each QUICK_PROMPTS as qp (qp.label)}
        <button type="button" class="qp-btn" onclick={() => { prompt = qp.text; promptEl?.focus(); }}>{qp.label}</button>
      {/each}
    </div>
  {/if}

  {#if queued && !sending}
    <div class="notice" use:announceShown={'Review and fix is ready — press Send to start.'}>Review + fix is ready — press Send to start. The agent edits this note in place; you can undo it afterwards.</div>
  {/if}
  {#if result}
    <div class="notice result" data-testid="refine-result" use:announceShown={`Refined this note: ${result.added} lines added, ${result.removed} removed.`}>
      <AgentByline provider={result.provider} at={result.at} label="Refined this note" />
      <span class="delta">+{result.added} / −{result.removed} lines{result.summary ? ` · ${result.summary}` : ''}</span>
      {#if result.after !== undefined}
        <button type="button" class="btn small ghost" aria-pressed={showDiff} onclick={() => (showDiff = !showDiff)}>{showDiff ? 'Hide diff' : 'Show diff'}</button>
      {/if}
      <button type="button" class="btn small" disabled={undoing} onclick={() => void undoRefine()}>
        {#if undoing}<span class="spinner" style="--spinner-size: 10px" aria-hidden="true"></span> Undoing…{:else}Undo refine{/if}
      </button>
    </div>
    {#if showDiff && result.after !== undefined}
      <div class="diff-wrap">
        <DiffView before={result.before} after={result.after} mode="line" contextLines={3} />
      </div>
    {/if}
  {/if}

  {#if sessionId}
    <div class="term">
      {#key sessionId}
        <LazyTerminal sessionId={sessionId} preferDom />
      {/key}
    </div>
  {:else}
    <div class="placeholder">
      {sending
        ? 'Starting the agent — its terminal will attach here…'
        : 'The agent works in a live session on this note; its terminal appears here after the first prompt.'}
    </div>
  {/if}
</div>

<style>
  .refine-drawer {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    padding-block: 8px;
    padding-inline: 16px 12px;
    border-block-end: 1px solid var(--separator);
  }
  .spark {
    display: inline-flex;
    color: var(--accent-text);
    flex-shrink: 0;
  }
  .bar select {
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    color: var(--text);
    font-size: var(--fs-s);
    padding: 6px 8px;
    flex: 0 0 auto;
  }
  .bar select:disabled {
    opacity: var(--disabled-opacity);
  }
  .bar textarea {
    flex: 1;
    min-width: 140px;
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    color: var(--text);
    font: inherit;
    font-size: var(--fs-m);
    padding: 6px 10px;
    resize: none;
    line-height: 1.4;
    max-height: 160px;
  }
  .bar textarea:disabled {
    opacity: var(--disabled-opacity);
  }
  .quick-row {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    padding: 6px 12px;
    border-bottom: 1px solid var(--border);
    background: var(--surface);
  }
  .qp-btn {
    border: 1px solid var(--border);
    border-radius: 999px;
    background: var(--surface-2);
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-xs);
    padding: 2px 8px;
    cursor: pointer;
  }
  .qp-btn:hover { color: var(--text); border-color: var(--accent-line); }
  .diff-wrap { max-height: 260px; overflow: auto; border-bottom: 1px solid var(--border); }
  .send {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    background: var(--accent-solid);
    border: none;
    color: var(--accent-contrast);
    border-radius: var(--radius-s);
    padding: 6px 14px;
    font-size: var(--fs-s);
    cursor: pointer;
    white-space: nowrap;
  }
  .send:disabled {
    opacity: var(--disabled-opacity);
    cursor: default;
  }
  .notice {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px 10px;
    padding: 6px 12px;
    border-bottom: 1px solid var(--border);
    background: var(--surface-2);
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .notice-err { padding: 4px 12px; border-bottom: 1px solid var(--border); }
  .notice .delta {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .term {
    flex: 1;
    min-height: 0;
    overflow: hidden;
    overscroll-behavior: contain;
  }
  .placeholder {
    flex: 1;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 12px 24px;
    text-align: center;
    color: var(--text-dim);
    font-size: var(--fs-s);
    line-height: 1.5;
  }
</style>
