<script lang="ts">
  // The right panel's "Side chat" tab: ask about the focused thread without
  // interrupting it. Empty: one question box. Running: the side conversation
  // (its own composer for follow-ups) with two quiet actions — open it as a
  // normal thread, or dismiss it. Loaded lazily by ThreadInspector.
  import { enterSends } from '../../lib/enterSends';
  import { fetchTranscript, transcript } from '../../lib/stores/transcript.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { toastError } from '../../lib/toastError';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import ConversationView from '../agents/conversation/ConversationView.svelte'; // ui-guards: allow — the side chat renders the shared conversation
  import { relayToThread } from './threadRelay';
  import { dismissSideChat, promoteSideChat, sideChatFor, startSideChat } from './threadSideChat';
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
  // Keep unsent side-chat drafts scoped per thread so switching threads never
  // submits thread A's unsent question against thread B's context (#35).
  const questionByThread = new Map<string, string>();
  let activeThreadKey = $state<string | null>(null);
  let question = $state('');
  let busy = $state(false);
  let acting = $state(false);

  $effect(() => {
    const nextKey = mainId ?? null;
    if (nextKey !== activeThreadKey) {
      if (activeThreadKey) {
        if (question.trim()) questionByThread.set(activeThreadKey, question);
        else questionByThread.delete(activeThreadKey);
      }
      activeThreadKey = nextKey;
      question = nextKey ? (questionByThread.get(nextKey) ?? '') : '';
    }
  });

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

  async function ask(q: string): Promise<void> {
    const targetMain = main;
    if (!targetMain || busy || !q.trim()) return;
    const targetId = targetMain.id;
    // Keep the pending question in this thread's draft until startSideChat succeeds.
    questionByThread.set(targetId, q);
    if (mainId === targetId && !question.trim()) question = q;
    busy = true;
    try {
      const created = await startSideChat(targetMain, q);
      if (created) {
        questionByThread.delete(targetId);
        if (mainId === targetId && question === q) question = '';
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
        onkeydown={onKey}
      ></textarea>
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
