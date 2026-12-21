<script lang="ts">
  // The right panel's "Side chat" tab: ask about the focused thread without
  // interrupting it. Empty: one question box. Running: the side conversation
  // (its own composer for follow-ups) with two quiet actions — open it as a
  // normal thread, or dismiss it. Loaded lazily by ThreadInspector.
  import { announceShown } from '../../lib/announce.svelte';
  import { enterSends } from '../../lib/enterSends';
  import { fetchTranscript, transcript } from '../../lib/stores/transcript.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { toastError } from '../../lib/toastError';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import ConversationView from '../agents/conversation/ConversationView.svelte'; // ui-guards: allow — the side chat renders the shared conversation
  import { relayToThread } from './threadRelay';
  import {
    dismissSideChat,
    loadSideChatMainContext,
    prepareSideChatContext,
    promoteSideChat,
    sideChatFor,
    startSideChat,
    type SideChatContextSnapshot,
  } from './threadSideChat';
  import {
    captureSideChatSubmission,
    evaluateSideChatRefresh,
    previewSideChatTokenBudget,
    type SideChatForwardPreview,
  } from './sideChatBudget';
  import { runtimeViews } from './runtime/runtimeView.svelte';
  import { isPlainShellSession } from './threadsHelpers';
  import { threads } from './threadsStore.svelte';
  import { asThreadSession, runtimeThreads } from './runtime/runtimeThreads.svelte';

  interface Props {
    mainId: string | null;
  }
  let { mainId }: Props = $props();

  const main = $derived.by(() => {
    const rt = runtimeThreads.get(mainId);
    return (mainId ? ws.getSession(mainId) : null) ?? (rt ? asThreadSession(rt) : null);
  });
  const side = $derived(sideChatFor(mainId));
  // Keep unsent side-chat drafts and budget controls scoped per thread so
  // switching threads never submits thread A's unsent question or mutates A's
  // pending budget from thread B (#35, OT-03.07).
  const questionByThread = new Map<string, string>();
  const budgetByThread = new Map<string, { includeChangedFiles: boolean; maxContextTurns: number }>();
  interface PendingSideChatConfirmation {
    threadId: string;
    question: string;
    includeChangedFiles: boolean;
    maxContextTurns: number;
    ctx: SideChatContextSnapshot;
    preview: SideChatForwardPreview;
    notice: string;
    blocked: boolean;
  }
  const confirmationByThread = new Map<string, PendingSideChatConfirmation>();
  let activeThreadKey = $state<string | null>(null);
  let question = $state('');
  let includeChangedFiles = $state(true);
  let maxContextTurns = $state(8);
  let pendingConfirm = $state.raw<PendingSideChatConfirmation | null>(null);
  let busy = $state(false);
  let acting = $state(false);
  let loadedSnapshot = $state.raw<{ threadId: string; ctx: SideChatContextSnapshot } | null>(null);

  // Load the thread's real context snapshot (branch, changed files, and runtime
  // or legacy transcript turns) so the token preview matches actual dispatch (OT-03.07).
  $effect(() => {
    const target = main;
    if (!target || side) {
      loadedSnapshot = null;
      return;
    }
    const targetId = target.id;
    let active = true;
    void loadSideChatMainContext(target)
      .then((ctx) => {
        if (active && main?.id === targetId) loadedSnapshot = { threadId: targetId, ctx };
      })
      .catch(() => {});
    return () => { active = false; };
  });

  const activeContextSnapshot = $derived.by<SideChatContextSnapshot | null>(() => {
    if (!main || side) return null;
    if (loadedSnapshot && loadedSnapshot.threadId === main.id) return loadedSnapshot.ctx;
    const rtItems = runtimeViews.projections[main.id]?.items ?? [];
    const turns = rtItems.flatMap((i) =>
      i.type === 'user_message' || i.type === 'assistant_message'
        ? [{ id: i.id, role: i.type === 'user_message' ? 'user' as const : 'assistant' as const, ts: i.started_at, blocks: [{ kind: 'text' as const, md: i.text }], duration_ms: null, model: null, system: [], reasoning_steps: 0 }]
        : [],
    );
    return { title: main.title, harness: main.provider, cwd: main.cwd, branch: null, changedFiles: [], turns };
  });

  const tokenPreview = $derived.by(() => {
    if (!main || side || !activeContextSnapshot) return null;
    const prepared = prepareSideChatContext(activeContextSnapshot, {
      includeChangedFiles,
      maxTurns: maxContextTurns,
    });
    return previewSideChatTokenBudget(
      question || 'Preview question',
      prepared,
      { sourceThreadId: main.id, includeChangedFiles, maxTurns: maxContextTurns },
    );
  });

  $effect(() => {
    const nextKey = mainId ?? null;
    if (nextKey !== activeThreadKey) {
      if (activeThreadKey) {
        if (question.trim()) questionByThread.set(activeThreadKey, question);
        else questionByThread.delete(activeThreadKey);
        budgetByThread.set(activeThreadKey, { includeChangedFiles, maxContextTurns });
        if (pendingConfirm && pendingConfirm.threadId === activeThreadKey) {
          confirmationByThread.set(activeThreadKey, pendingConfirm);
        }
      }
      activeThreadKey = nextKey;
      question = nextKey ? (questionByThread.get(nextKey) ?? '') : '';
      const savedBudget = nextKey ? budgetByThread.get(nextKey) : undefined;
      includeChangedFiles = savedBudget?.includeChangedFiles ?? true;
      maxContextTurns = savedBudget?.maxContextTurns ?? 8;
      pendingConfirm = nextKey ? (confirmationByThread.get(nextKey) ?? null) : null;
    }
  });

  function clearPendingConfirmation(tid: string | null = mainId): void {
    if (tid) confirmationByThread.delete(tid);
    if (!tid || pendingConfirm?.threadId === tid) pendingConfirm = null;
  }

  const STARTER_CHIPS = [
    'Summarize what this thread has done so far',
    'Spot any risks, bugs, or edge cases in these changes',
    'Explain the current plan and next steps',
  ] as const;

  async function sendLastReplyToMain(): Promise<void> {
    const sourceSide = side;
    const targetMain = main;
    if (!sourceSide || !targetMain) return;
    try {
      const t = await fetchTranscript({ sessionId: sourceSide.id }, { limit: 20 });
      // Cancel if the user switched threads or side chats while the transcript loaded.
      if (side?.id !== sourceSide.id || main?.id !== targetMain.id) return;
      const lastText = [...t.turns]
        .reverse()
        .filter((turn) => turn.role === 'assistant')
        .map((turn) =>
          turn.blocks
            .filter((b): b is Extract<typeof b, { kind: 'text' }> => b.kind === 'text')
            .map((b) => b.md.trim())
            .filter(Boolean)
            .join('\n\n'),
        )
        .find(Boolean);
      if (!lastText) {
        toasts.info('No reply to send yet', 'Wait for the side chat to answer, then try again.');
        return;
      }
      await relayToThread({
        fromSessionId: sourceSide.id,
        target: targetMain.id,
        text: lastText,
        workspaceId: targetMain.workspace_id,
      });
    } catch (e) {
      toastError('Couldn’t send reply to main thread', e);
    }
  }

  async function ask(q: string, opts?: { confirmed?: PendingSideChatConfirmation }): Promise<void> {
    const targetMain = main;
    if (!targetMain || busy || !q.trim()) return;
    const targetId = targetMain.id;

    // If the user explicitly confirmed a refreshed snapshot for this thread,
    // dispatch using that exact captured context and budget without re-reading
    // mutable controls from any other thread (OT-03.07).
    const confirmed = opts?.confirmed;
    if (confirmed && confirmed.threadId === targetId && !confirmed.blocked) {
      busy = true;
      try {
        const created = await startSideChat(targetMain, confirmed.question, {
          includeChangedFiles: confirmed.includeChangedFiles,
          maxTurns: confirmed.maxContextTurns,
          contextSnapshot: confirmed.ctx,
        });
        if (created) {
          clearPendingConfirmation(targetId);
          questionByThread.delete(targetId);
          if (mainId === targetId && question === confirmed.question) question = '';
        }
      } finally {
        busy = false;
      }
      return;
    }

    // Capture thread-bound budget and displayed preview BEFORE awaiting refresh.
    const captured = captureSideChatSubmission({
      sourceThreadId: targetId,
      question: q,
      includeChangedFiles,
      maxTurns: maxContextTurns,
      displayedPreview: tokenPreview,
    });
    questionByThread.set(targetId, q);
    if (mainId === targetId && !question.trim()) question = q;
    busy = true;
    try {
      const freshCtx = await loadSideChatMainContext(targetMain);
      if (main?.id === targetId) loadedSnapshot = { threadId: targetId, ctx: freshCtx };
      const evalResult = evaluateSideChatRefresh(captured, freshCtx, main?.id ?? null);
      if (evalResult.action !== 'dispatch') {
        const nextConfirm: PendingSideChatConfirmation = {
          threadId: targetId,
          question: captured.question,
          includeChangedFiles: captured.includeChangedFiles,
          maxContextTurns: captured.maxTurns,
          ctx: evalResult.refreshedCtx,
          preview: evalResult.refreshedPreview,
          notice: evalResult.notice ?? 'Review the updated token estimate before sending.',
          blocked: evalResult.action === 'blocked',
        };
        confirmationByThread.set(targetId, nextConfirm);
        if (main?.id === targetId) pendingConfirm = nextConfirm;
        return;
      }
      const created = await startSideChat(targetMain, captured.question, {
        includeChangedFiles: captured.includeChangedFiles,
        maxTurns: captured.maxTurns,
        contextSnapshot: evalResult.refreshedCtx,
      });
      if (created) {
        clearPendingConfirmation(targetId);
        questionByThread.delete(targetId);
        if (mainId === targetId && question === captured.question) question = '';
      }
    } finally {
      busy = false;
    }
  }

  async function runAction(fn: () => Promise<unknown>): Promise<void> {
    if (acting) return;
    acting = true;
    try {
      await fn();
    } finally {
      acting = false;
    }
  }

  // A `/btw <question>` from the main composer: ask it here (or, when a side
  // chat already runs, send it as its next message).
  $effect(() => {
    const req = threads.sideAsk;
    if (!req || req.mainId !== mainId || !main) return;
    threads.sideAsk = null;
    if (side) {
      const targetSideId = side.id;
      void ws.sendInput(targetSideId, req.question).catch((e) => {
        // Recover the failed /btw question into the side chat's draft if nothing newer was typed.
        if (!transcript.draft(targetSideId).trim()) transcript.setDraft(targetSideId, req.question);
        toastError('Couldn’t send to the side chat', e);
      });
    } else {
      question = req.question;
      questionByThread.set(req.mainId, req.question);
      void ask(req.question);
    }
  });

  function onKey(e: KeyboardEvent): void {
    if (enterSends(e)) {
      e.preventDefault();
      void ask(question);
    }
  }
</script>

<div class="sc-wrap" data-testid="threads-side-chat">
  {#if !main || isPlainShellSession(main)}
    <EmptyState
      variant="panel"
      icon="comment"
      title="No thread to ask about"
      body="Open an agent thread, then ask a side question here or with /btw in its composer."
    />
  {:else if side}
    <div class="sc-bar">
      <span class="sc-about ellipsis" dir="auto" title="Side chat about {main.title}">About {main.title}</span>
      <button
        type="button"
        class="btn small ghost sc-relay"
        title="Send the latest side-chat reply to the main thread"
        data-testid="side-chat-send-main"
        disabled={acting}
        onclick={() => void runAction(sendLastReplyToMain)}
      >
        <Icon name="send" size={12} />Send to main
      </button>
      <button
        type="button"
        class="icon-btn"
        aria-label="Open the side chat as a thread"
        title="Open as a thread (beside this one)"
        data-testid="side-chat-promote"
        disabled={acting}
        onclick={() => void runAction(() => promoteSideChat(side))}
      >
        <Icon name="split" size={13} />
      </button>
      <button
        type="button"
        class="icon-btn"
        aria-label="Dismiss the side chat"
        title="Dismiss (archives the side chat)"
        data-testid="side-chat-dismiss"
        disabled={acting}
        onclick={() => void runAction(() => dismissSideChat(side))}
      >
        <Icon name="x" size={13} />
      </button>
    </div>
    <div class="sc-conv">
      {#key side.id}
        <ConversationView sessionId={side.id} workspaceId={side.workspace_id} surface="threads" />
      {/key}
    </div>
  {:else}
    <div class="sc-ask">
      <p class="sc-lead">
        Ask about <strong dir="auto">{main.title}</strong> without interrupting it. The side chat gets the thread’s
        recent turns, folder, branch and changed files, and runs read-only.
      </p>
      {#if !question.trim()}
        <div class="sc-starters" data-testid="side-chat-starters">
          {#each STARTER_CHIPS as chip (chip)}
            <button type="button" class="sc-chip" disabled={busy} onclick={() => void ask(chip)}>
              <Icon name="sparkle" size={12} /><span class="ellipsis">{chip}</span>
            </button>
          {/each}
        </div>
      {/if}
      <textarea
        bind:value={question}
        dir="auto"
        rows={3}
        placeholder="Ask a side question…"
        aria-label="Side question about this thread"
        data-testid="side-chat-input"
        disabled={busy}
        oninput={() => clearPendingConfirmation(main?.id ?? null)}
        onkeydown={onKey}
      ></textarea>
      {#if tokenPreview}
        <div class="sc-budget sc-budget-{tokenPreview.breakdown.severity}" data-testid="side-chat-token-preview">
          <span class="sc-budget-main">
            ~{tokenPreview.breakdown.totalTokens.toLocaleString('en-US')} tokens ({tokenPreview.breakdown.utilizationPct}%)
            · {tokenPreview.breakdown.includedTurnCount} turns
          </span>
          <label class="sc-budget-toggle">
            <input type="checkbox" bind:checked={includeChangedFiles} onchange={() => clearPendingConfirmation(main?.id ?? null)} />
            Files
          </label>
          <select class="sc-budget-select" aria-label="Forwarded turns" bind:value={maxContextTurns} onchange={() => clearPendingConfirmation(main?.id ?? null)}>
            <option value={8}>Last 8 turns</option>
            <option value={4}>Last 4 turns</option>
            <option value={2}>Last 2 turns</option>
            <option value={0}>No turns</option>
          </select>
        </div>
        {#if tokenPreview.breakdown.warning}
          <p class="sc-budget-warn" use:announceShown={{ text: tokenPreview.breakdown.warning, assertive: false }}>{tokenPreview.breakdown.warning}</p>
        {/if}
      {/if}
      {#if pendingConfirm && pendingConfirm.threadId === main.id}
        <div class="sc-confirm" data-testid="side-chat-refresh-confirm">
          <p class="sc-confirm-msg" use:announceShown={{ text: pendingConfirm.notice, assertive: false }}>{pendingConfirm.notice}</p>
          <div class="sc-confirm-actions">
            <button type="button" class="btn small ghost" disabled={busy} onclick={() => clearPendingConfirmation(main.id)}>
              Cancel
            </button>
            {#if !pendingConfirm.blocked}
              <button
                type="button"
                class="btn small primary"
                disabled={busy}
                data-testid="side-chat-confirm-send"
                onclick={() => void ask(pendingConfirm!.question, { confirmed: pendingConfirm! })}
              >
                {busy ? 'Starting…' : 'Confirm & ask'}
              </button>
            {/if}
          </div>
        </div>
      {/if}
      <div class="sc-row">
        <button
          type="button"
          class="btn small primary"
          disabled={busy || !question.trim()}
          data-testid="side-chat-send"
          onclick={() => void ask(question)}
        >
          {busy ? 'Starting…' : 'Ask'}
        </button>
      </div>
    </div>
  {/if}
</div>

<style>
  .sc-wrap {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .sc-bar {
    display: flex;
    align-items: center;
    gap: 2px;
    padding-block: 4px;
    padding-inline: 10px 6px;
    flex-shrink: 0;
  }
  .sc-about {
    flex: 1;
    min-width: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .sc-conv {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .sc-ask {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 12px;
  }
  .sc-lead {
    margin: 0;
    font-size: var(--fs-s);
    line-height: 1.5;
    color: var(--text-dim);
  }
  .sc-lead strong {
    font-weight: 500;
    color: var(--text);
  }
  .sc-ask textarea {
    inline-size: 100%;
    resize: vertical;
    min-block-size: 64px;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    color: var(--text);
    font: inherit;
    font-size: var(--fs-m);
  }
  .sc-ask textarea:focus-visible {
    outline: none;
    border-color: var(--accent-line-strong);
    box-shadow: 0 0 0 2px var(--accent-soft);
  }
  .sc-row {
    display: flex;
    justify-content: flex-end;
  }
  .sc-budget {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    padding-block: 4px;
    padding-inline: 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface);
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .sc-budget-high { border-color: color-mix(in srgb, var(--warning) 45%, var(--border)); background: var(--warning-soft); color: var(--text); }
  .sc-budget-over { border-color: color-mix(in srgb, var(--danger) 50%, var(--border)); background: var(--danger-soft); color: var(--danger); }
  .sc-budget-main { flex: 1; min-inline-size: 0; font-variant-numeric: tabular-nums; }
  .sc-budget-toggle { display: inline-flex; align-items: center; gap: 4px; cursor: pointer; }
  .sc-budget-select {
    padding-block: 2px;
    padding-inline: 4px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
    color: var(--text);
    font: inherit;
    font-size: var(--fs-xs);
  }
  .sc-budget-warn { margin: 0; font-size: var(--fs-xs); color: var(--warning); }
  .sc-confirm {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding-block: 8px;
    padding-inline: 10px;
    border: 1px solid color-mix(in srgb, var(--warning) 45%, var(--border));
    border-radius: var(--radius-m);
    background: var(--warning-soft);
  }
  .sc-confirm-msg {
    margin: 0;
    font-size: var(--fs-xs);
    line-height: 1.45;
    color: var(--text);
  }
  .sc-confirm-actions {
    display: flex;
    justify-content: flex-end;
    gap: 6px;
  }
  .sc-relay {
    flex: none;
  }
  .sc-starters {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .sc-chip {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    max-inline-size: 100%;
    padding: 6px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-xs);
    text-align: start;
    cursor: pointer;
  }
  .sc-chip:hover:not(:disabled) {
    background: var(--hover);
    color: var(--text);
    border-color: var(--border-strong);
  }
</style>
