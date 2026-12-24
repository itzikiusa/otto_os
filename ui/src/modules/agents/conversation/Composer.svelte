<script module lang="ts">
  import { SvelteMap } from 'svelte/reactivity';

  /** Image uploads still in flight, per session. Module-level on purpose: the
   *  composer is keyed by session and remounts when you switch tabs, but an
   *  upload started in A keeps running and lands in A's draft — so A's Send
   *  must stay blocked after a remount until it finishes. */
  const pendingUploads = new SvelteMap<string, number>();
  function addPending(owner: string, n: number): void {
    const next = (pendingUploads.get(owner) ?? 0) + n;
    if (next > 0) pendingUploads.set(owner, next);
    else pendingUploads.delete(owner);
  }
</script>

<script lang="ts">
  // Chat composer (sessionId mode, editor role, session not exited). One box
  // that grows with the text (2 lines at rest, up to ~40% of the window) with
  // its tools on a row inside it: attach image · key hints · Stop / Steer /
  // Queue (while busy) or Send, plus an inline Pending Approval dock on the top
  // edge when `status === 'approval'` / `waiting`, and `@file` workspace mention
  // typeahead alongside `/` slash-command completion.
  import { tick, untrack } from 'svelte';
  import { toastError } from '../../../lib/toastError';
  import { loadErrorText } from '../../../lib/loadError';
  import { announce } from '../../../lib/announce.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { accountCatalog } from '../../../lib/stores/providerAccounts.svelte';
  import { composerViewState } from '../../../lib/stores/runtimeDraftCursor';
  import type { SessionStatus, SlashCommand } from '../../../lib/api/types';
  import { fetchSlashCommands, submitPrompt } from './api';
  import type { ToolCallBlock } from './format';
  import { effortsForModel, nextInteractionModeToggle, resolveSessionThreadConfig, supportsInteractionMode, type EffortLevel, type InteractionMode } from '../../../lib/providerModels';
  import { HOST_ONLY_SLASH_COMMANDS, isImmediateSlashCommand, mergeSlashCommands, parseInteractiveSlashInput, type ComposerSlashCommand, type ParsedSlashIntent } from '../../../lib/slashActions';
  import { detectMentionAtCaret, extractMentionedFiles, removeMentionFromDraft, searchWorkspaceFiles, type MentionEntry } from './fileMentions';
  import ComposerApprovalDock from './ComposerApprovalDock.svelte';
  import ComposerAttachments, { type ComposerAttachment } from './ComposerAttachments.svelte';
  import ComposerFooter from './ComposerFooter.svelte';
  import ComposerSendControls from './ComposerSendControls.svelte';
  import ComposerPopups from './ComposerPopups.svelte';
  import { EmojiAssistView } from '../../../lib/components/emojiAssistLazy.svelte';
  import ComposerStatusCard from './ComposerStatusCard.svelte';
  import { interruptComposerTurn, patchComposerEffort, patchComposerMode, patchComposerModel, runComposerSlashIntent, steerComposerTurn, uploadComposerImages } from './composerSlash';

  import { transcript } from '../../../lib/stores/transcript.svelte';
  import { ws } from '../../../lib/stores/workspace.svelte';
  import { events } from '../../../lib/events.svelte';
  import { onlyAgentsWork, sessionState } from '../../../lib/status';
  import Icon from '../../../lib/components/Icon.svelte';

  interface Props {
    sessionId: string;
    status: SessionStatus;
    /** Exited / reconnectable → Resume instead of a textarea. */
    onresume: () => void;
    /** Status row: where the agent runs, on which branch, which model, and
     *  whatever its own status line shows (context %, limits, mode …). */
    cwd?: string;
    branch?: string | null;
    model?: string | null;
    termStatus?: string;
    /** Unsent text sitting in the terminal's input box — a chat send is
     *  appended to it by the CLI, so it is shown as the message's prefix. */
    termInput?: string;
    /** "Claude" / "Codex" / "Antigravity" — placeholder and hints name the agent. */
    agentName?: string;
    /** Provider slug (`claude` / `codex` / `agy` / …) for the footer badge. */
    provider?: string;
    /** Open tool call when the session is paused on an approval / question. */
    pendingCall?: ToolCallBlock | null;
    /** True when the session needs user confirmation right now. */
    waiting?: boolean;
    /** Formatted turn/token/cost summary for `/status`. */
    statsSummary?: string;
    /** Host callbacks for interactive slash commands (`/diff`, `/files`, `/terminal`, `/new`, `/fork`). */
    ondiff?: () => void;
    onfiles?: () => void;
    ontoggleterminal?: () => void;
    onnewthread?: (beside: boolean) => void;
    /** `/btw <question>`: open a side chat (Threads only; hidden from `/` otherwise). */
    onsidechat?: (question: string) => void;
    /** Threads: model/effort chip inside the box, no key-hint line, a quiet
     *  meta row (branch · access). Agents keeps the default composer. */
    variant?: 'default' | 'threads';
  }
  let {
    sessionId,
    status,
    onresume,
    cwd = '',
    branch = null,
    model = null,
    termStatus = '',
    termInput = '',
    agentName = 'the agent',
    provider = '',
    pendingCall = null,
    waiting = false,
    statsSummary = '',
    ondiff,
    onfiles,
    ontoggleterminal,
    onnewthread,
    onsidechat,
    variant = 'default',
  }: Props = $props();
  const calm = $derived(variant === 'threads');
  let boxBar = $state<ReturnType<typeof ComposerSendControls> | null>(null);

  const ownerId = untrack(() => sessionId);
  const text = $derived(transcript.draft(ownerId));
  const workspaceRoot = $derived(cwd || ws.current?.root_path || '');
  const sending = $derived(transcript.sending(ownerId));
  const uploading = $derived(pendingUploads.get(ownerId) ?? 0);
  const isUploading = $derived(uploading > 0);
  $effect(() => { if (isUploading) announce('Uploading images…'); });
  let ta = $state<HTMLTextAreaElement | null>(null);
  let footerRef = $state<ReturnType<typeof ComposerFooter> | null>(null);
  let customReplyHint = $state(false);
  let cfgPending = $state(0);
  const configBusy = $derived(cfgPending > 0);
  let cfgQueue: Promise<void> = Promise.resolve();
  let showStatusCard = $state(false);

  const sessionObj = $derived(ws.getAnySession(sessionId));
  const threadCfg = $derived(resolveSessionThreadConfig(sessionObj, model));
  const accountId = $derived(provider === 'codex' && typeof sessionObj?.meta?.account_id === 'string' ? sessionObj.meta.account_id : undefined);
  const catalog = accountCatalog(() => accountId);

  function runCfg<T>(fn: () => Promise<T>): Promise<T> {
    cfgPending += 1;
    const next = cfgQueue.then(async () => {
      try { return await fn(); }
      finally {
        cfgPending = Math.max(0, cfgPending - 1);
        if (cfgPending === 0) restoreComposerFocus();
      }
    });
    cfgQueue = next.then(() => undefined, () => undefined);
    return next;
  }
  // Patch both fields together. A separate effort reset restarts a PTY
  // twice and can try to launch an invalid model/effort combination first.
  const applyModelChange = (m: string | null) => runCfg(() => {
    const clear = threadCfg.effort !== null && (catalog.unavailable || !effortsForModel(provider, m, catalog.meta).includes(threadCfg.effort));
    return patchComposerModel(ownerId, provider, m, clear);
  });
  const applyEffortChange = (eff: EffortLevel | null) => runCfg(() => {
    if (eff && provider === 'codex' && (catalog.unavailable || !effortsForModel(provider, threadCfg.effectiveModel, catalog.meta).includes(eff))) {
      toasts.error('Choose a model that supports this reasoning level');
      return Promise.resolve(false);
    }
    return patchComposerEffort(ownerId, eff);
  });
  const applyModeChange = (mode: InteractionMode) =>
    mode === threadCfg.interactionMode && !ws.pendingModeRestart.has(ownerId) ? Promise.resolve(true) : runCfg(() => patchComposerMode(ownerId, mode));

  function restoreComposerFocus(): void {
    const focused = document.activeElement;
    if (ta?.isConnected && (focused === document.body || composerEl?.contains(focused))) {
      ta.focus();
    }
  }

  const attachments = $derived(transcript.attachments(ownerId));
  const mentionedFiles = $derived(extractMentionedFiles(text));

  const st = $derived(
    sessionState(ws.getAnySession(sessionId), status, ws.needsYou[sessionId] === true, { stale: events.state !== 'connected' }),
  );
  const exited = $derived(st.inactive);
  // A turn runs. While only the agents it started work, it takes a message now.
  const busy = $derived(status === 'working' && !onlyAgentsWork(ws.getAnySession(sessionId), status));
  const needsApproval = $derived(!exited && !busy && ((status as string) === 'approval' || waiting));

  let paneH = $state(0);
  const MIN_CHAT = 96;
  let budget = Infinity;
  function measureBudget(): void {
    budget = paneBudget();
  }
  function paneBudget(): number {
    const pane = composerEl?.parentElement;
    if (!pane || !composerEl || !ta) return Infinity;
    let fixed = 0;
    for (const el of Array.from(pane.children) as HTMLElement[]) {
      if (el === composerEl || parseFloat(getComputedStyle(el).flexGrow) > 0) continue;
      fixed += el.offsetHeight;
    }
    const chrome = composerEl.offsetHeight - ta.offsetHeight;
    return pane.clientHeight - fixed - chrome - MIN_CHAT;
  }
  const supportsFieldSizing = typeof CSS !== 'undefined' && typeof CSS.supports === 'function' && CSS.supports('field-sizing', 'content');
  function autosize(): void {
    if (!ta) return;
    const byWindow = Math.floor(window.innerHeight * 0.4);
    const byPane = paneH > 0 ? Math.floor(paneH * 0.5) : byWindow;
    const cap = Math.max(24, Math.min(byWindow, byPane, Math.floor(budget)));
    if (supportsFieldSizing) {
      ta.style.maxHeight = `${cap}px`;
      return;
    }
    // Fallback without field-sizing: skip height='auto' sync reflow on short single-line typing.
    if (!text.includes('\n') && text.length < 60 && ta.style.height === '') return;
    ta.style.height = 'auto';
    ta.style.height = `${Math.min(cap, Math.max(ta.scrollHeight, 0))}px`;
  }
  let composerEl = $state<HTMLDivElement | null>(null);
  let wrapEl = $state<HTMLDivElement | null>(null);
  $effect(() => {
    const pane = composerEl?.parentElement;
    if (!pane || typeof ResizeObserver === 'undefined') return;
    const measure = (): void => {
      const h = pane.clientHeight;
      if (Math.abs(h - paneH) > 1) {
        paneH = h;
        measureBudget();
        autosize();
      }
    };
    // The observer owns pane height. Reading it in this effect recreates
    // the observer during its own delivery every time the keyboard moves.
    untrack(measure);
    const ro = new ResizeObserver(measure);
    ro.observe(pane);
    return () => ro.disconnect();
  });
  $effect(() => {
    void attachments.length;
    void mentionedFiles.length;
    void needsApproval;
    void !!termInput;
    void tick().then(() => {
      measureBudget();
      autosize();
    });
  });
  $effect(() => {
    void text;
    if (!text) customReplyHint = false;
    // When CSS `field-sizing: content` is supported, the browser grows the
    // textarea natively; maxHeight only depends on pane size / chrome budget.
    if (!supportsFieldSizing) void tick().then(autosize);
  });

  // ---- busy: queue, steer + interrupt ------------------------------------------
  let stopping = $state(false);
  let steering = $state(false);
  async function interrupt(): Promise<void> {
    if (stopping) return;
    stopping = true;
    try { await interruptComposerTurn(ownerId, agentName); } finally { stopping = false; restoreComposerFocus(); }
  }
  let fileEl = $state<HTMLInputElement | null>(null);
  function pickImages(e: Event): void {
    const input = e.currentTarget as HTMLInputElement;
    const files = Array.from(input.files ?? []);
    input.value = '';
    void addImages(files);
  }

  // ---- slash-command & @file mention completion --------------------------------
  let cmds = $state.raw<SlashCommand[] | null>(null);
  let cmdsFor = '';
  let cmdIdx = $state(0);
  let cmdDismissed = $state(false);
  function composerCommands() {
    const omitInteractive = new Set(onsidechat ? [] : HOST_ONLY_SLASH_COMMANDS);
    if (!onnewthread) for (const c of ['clear', 'new', 'new-beside']) omitInteractive.add(c);
    return mergeSlashCommands(cmds, { omitInteractive });
  }
  const allSlashCmds = $derived(composerCommands());
  const cmdPrefix = $derived.by(() => {
    const m = /^\/([\w:-]*)$/.exec(text);
    return m ? m[1].toLowerCase() : null;
  });
  const suggestions = $derived.by(() => {
    if (cmdPrefix == null || cmdDismissed) return [] as ComposerSlashCommand[];
    const starts: ComposerSlashCommand[] = [], within: ComposerSlashCommand[] = [];
    for (const c of allSlashCmds) { const low = c.name.toLowerCase(); if (low.startsWith(cmdPrefix)) { if (starts.length < 12) starts.push(c); } else if (low.includes(cmdPrefix) && starts.length + within.length < 12) within.push(c); }
    return starts.length >= 12 ? starts : [...starts, ...within].slice(0, 12);
  });
  const cmdOpen = $derived(suggestions.length > 0);
  const popId = $props.id();

  let caret = $state(0);
  let mentionDismissed = $state(false);
  let fileHits = $state.raw<MentionEntry[]>([]);
  let fileSearching = $state(false);
  let fileError = $state<string | null>(null);
  let fileRetryTick = $state(0);
  let fileIdx = $state(0);

  function syncCaret(): void { if (ta) caret = ta.selectionStart ?? text.length; }

  const activeMention = $derived(!cmdOpen && !mentionDismissed ? detectMentionAtCaret(text, caret) : null);
  const mentionOpen = $derived(activeMention !== null && (fileSearching || fileHits.length > 0 || fileError !== null || activeMention.query.length > 0));

  const MENTION_DEBOUNCE_MS = 120;
  $effect(() => {
    void fileRetryTick;
    const m = activeMention, root = workspaceRoot;
    if (!m || !root) { fileHits = []; fileSearching = false; fileError = null; return; }
    const ctrl = new AbortController();
    fileSearching = true;
    fileHits = [];
    fileError = null;
    const run = (): void => {
      void searchWorkspaceFiles(root, m.query, ctrl.signal)
        .then((hits) => {
          if (ctrl.signal.aborted) return;
          fileHits = hits; fileIdx = 0; fileError = null; fileSearching = false;
          announce(hits.length ? `${hits.length} matching ${hits.length === 1 ? 'file' : 'files'}` : 'No matching files');
        })
        .catch((e) => {
          if (ctrl.signal.aborted) return;
          fileHits = []; fileError = loadErrorText(e); fileSearching = false;
          announce(`File search unavailable: ${fileError}`);
        });
    };
    const timer = m.query.length > 0 ? setTimeout(run, MENTION_DEBOUNCE_MS) : null;
    if (timer === null) run();
    return () => { if (timer !== null) clearTimeout(timer); ctrl.abort(); };
  });

  $effect(() => {
    if (cmdPrefix == null || cmdsFor === sessionId) return;
    cmdsFor = sessionId;
    void fetchSlashCommands(sessionId)
      .then((list) => (cmds = list))
      .catch(() => (cmds = []));
  });
  $effect(() => {
    void suggestions.length;
    cmdIdx = 0;
  });
  $effect(() => {
    void text;
    cmdDismissed = false;
    mentionDismissed = false;
  });

  async function executeSlashIntent(intent: ParsedSlashIntent, submitted = text): Promise<void> {
    // Config writes can restart this PTY. Reserve it even across a remount.
    const writes = intent.kind === 'set-mode' || intent.kind === 'set-model' || intent.kind === 'set-effort'
      || intent.kind === 'send-prompt' || (intent.kind === 'side-chat' && !onsidechat);
    if (writes && (uploading > 0 || !transcript.tryBeginSend(ownerId))) return;
    try { await runSlashIntent(intent, submitted); }
    finally { if (writes) transcript.finishSend(ownerId); }
  }

  async function runSlashIntent(intent: ParsedSlashIntent, submitted: string): Promise<void> {
    const snap = submitted.replace(/\s+$/, '');
    cmdDismissed = true;
    const ok = await runComposerSlashIntent(intent, {
      openModelPicker: () => (calm ? boxBar?.openModelPicker() : footerRef?.openModelPicker()),
      openEffortPicker: () => (calm ? boxBar?.openEffortPicker() : footerRef?.openEffortPicker()),
      openModePicker: () => footerRef?.openModePicker(),
      applyModelChange,
      applyEffortChange,
      applyModeChange,
      toggleStatusCard: () => (showStatusCard = !showStatusCard),
      sendPrompt: sendDirectPrompt,
      restoreFocus: restoreComposerFocus,
      ondiff,
      onfiles,
      ontoggleterminal,
      onnewthread,
      onsidechat,
    });
    if (ok && transcript.draft(ownerId).replace(/\s+$/, '') === snap) {
      transcript.setDraft(ownerId, '');
      queueMicrotask(autosize);
    }
  }

  function acceptCmd(c: ComposerSlashCommand): void {
    if (!attachments.length && c.source === 'interactive' && isImmediateSlashCommand(c.name)) {
      const intent = parseInteractiveSlashInput(`/${c.name}`);
      if (intent) {
        void executeSlashIntent(intent);
        return;
      }
    }
    const next = `/${c.name} `;
    transcript.setDraft(ownerId, next);
    cmdDismissed = true;
    queueMicrotask(() => {
      autosize();
      ta?.focus();
      ta?.setSelectionRange(next.length, next.length);
      caret = next.length;
    });
  }

  function acceptMention(entry: MentionEntry): void {
    const m = activeMention;
    if (!m) return;
    const insert = entry.isDir ? `@${entry.relPath}/` : `@${entry.relPath} `;
    const next = `${text.slice(0, m.start)}${insert}${text.slice(m.end)}`;
    const nextCaret = m.start + insert.length;
    transcript.setDraft(ownerId, next);
    if (!entry.isDir) mentionDismissed = true;
    caret = nextCaret;
    queueMicrotask(() => {
      autosize();
      ta?.focus();
      ta?.setSelectionRange(nextCaret, nextCaret);
    });
  }

  function removeFileMention(rel: string): void {
    const next = removeMentionFromDraft(text, rel);
    transcript.setDraft(ownerId, next);
    queueMicrotask(() => {
      autosize();
      ta?.focus();
      syncCaret();
    });
  }

  function beginCustomReply(): void {
    customReplyHint = true;
    ta?.focus();
  }

  async function sendDirectPrompt(promptText: string): Promise<boolean> {
    if (!promptText || uploading > 0) return false;
    transcript.recordOptimisticPrompt(ownerId, promptText);
    try { await submitPrompt(ownerId, promptText); return true; }
    catch (e) { transcript.clearOptimisticPrompt(ownerId); toastError('Couldn’t send the message', e); return false; }
    finally { restoreComposerFocus(); }
  }

  async function send(): Promise<void> {
    const typed = text.replace(/\s+$/, '');
    const imgs = attachments.map((a) => `[Image: ${a.path}]`);
    const body = [typed, ...imgs].filter(Boolean).join('\n');
    // An upload still in flight would land in the NEXT draft: wait for it, send by hand.
    if (!body || uploading > 0 || !transcript.tryBeginSend(ownerId)) return;
    transcript.recordOptimisticPrompt(ownerId, body);
    try {
      const submittedImages = [...attachments];
      await submitPrompt(ownerId, body);
      // Do not erase new text or files added while this send was in flight.
      if (transcript.draft(ownerId).replace(/\s+$/, '') === typed) {
        transcript.setDraft(ownerId, '');
      }
      for (const a of submittedImages) URL.revokeObjectURL(a.url);
      transcript.setAttachments(ownerId, transcript.attachments(ownerId).filter((a) => !submittedImages.includes(a)));
      queueMicrotask(autosize);
    } catch (e) {
      transcript.clearOptimisticPrompt(ownerId);
      toastError('Couldn’t send the message', e);
    } finally {
      transcript.finishSend(ownerId);
      restoreComposerFocus();
    }
  }

  async function submitOrSlash(): Promise<void> {
    if (attachments.length === 0) {
      const slashIntent = parseInteractiveSlashInput(text);
      if (!onnewthread && (slashIntent?.kind === 'fresh-context' || slashIntent?.kind === 'new-thread')) return send();
      if (slashIntent) { await executeSlashIntent(slashIntent); return; }
    }
    await send();
  }
  async function steer(): Promise<void> {
    const typed = text.replace(/\s+$/, '');
    if ((!typed && !attachments.length) || uploading > 0 || steering || !transcript.tryBeginSend(ownerId)) return;
    steering = true;
    try {
      await steerComposerTurn({ sessionId: ownerId, agentName, typed, attachments, onDoneDraft: () => queueMicrotask(autosize) });
    } finally {
      steering = false;
      transcript.finishSend(ownerId);
      restoreComposerFocus();
    }
  }

  let emojiEl = $state<{ onKey: (e: KeyboardEvent) => boolean } | null>(null);
  function onKeydown(e: KeyboardEvent): void {
    if (e.isComposing || e.keyCode === 229 || emojiEl?.onKey(e)) return;
    if (e.ctrlKey && e.shiftKey && !e.metaKey && !e.altKey && (e.key === 'P' || e.key === 'p' || e.code === 'KeyP') && !mentionOpen && !cmdOpen) {
      if (supportsInteractionMode(provider)) {
        e.preventDefault();
        void applyModeChange(nextInteractionModeToggle(threadCfg.interactionMode));
        return;
      }
    }
    if (busy && e.key === 'Enter' && e.shiftKey && (e.metaKey || e.ctrlKey)) {
      e.preventDefault();
      void steer();
      return;
    }
    if (mentionOpen) {
      if (e.key === 'Escape') { e.preventDefault(); mentionDismissed = true; return; }
      if (fileSearching) { if (e.key === 'Enter' && !e.shiftKey) e.preventDefault(); return; }
      if (fileHits.length > 0) {
        if (e.key === 'ArrowDown') { e.preventDefault(); fileIdx = (fileIdx + 1) % fileHits.length; return; }
        if (e.key === 'ArrowUp') { e.preventDefault(); fileIdx = (fileIdx - 1 + fileHits.length) % fileHits.length; return; }
        if (e.key === 'Tab' || (e.key === 'Enter' && !e.shiftKey)) {
          const pick = fileHits[fileIdx];
          if (pick) { e.preventDefault(); acceptMention(pick); return; }
        }
      }
    }
    if (cmdOpen) {
      if (e.key === 'ArrowDown') { e.preventDefault(); cmdIdx = (cmdIdx + 1) % suggestions.length; return; }
      if (e.key === 'ArrowUp') { e.preventDefault(); cmdIdx = (cmdIdx - 1 + suggestions.length) % suggestions.length; return; }
      if (e.key === 'Escape') { e.preventDefault(); cmdDismissed = true; return; }
      if (e.key === 'Tab' || (e.key === 'Enter' && !e.shiftKey)) {
        const pick = suggestions[cmdIdx];
        if (e.key === 'Enter' && pick && `/${pick.name}`.toLowerCase() === text.trim().toLowerCase()) {
          e.preventDefault();
          void submitOrSlash();
          return;
        }
        e.preventDefault();
        if (pick) acceptCmd(pick);
        return;
      }
    }
    if (e.key === 'Enter' && !e.shiftKey) {
      e.preventDefault();
      void submitOrSlash();
    }
  }

  const sendTitle = $derived(
    uploading > 0
      ? 'Uploading images… send is available when they finish'
      : busy
        ? `Queue (⏎) — ${agentName} is busy, so this waits until the current turn finishes`
        : 'Send (⏎)',
  );

  async function addImages(files: File[]): Promise<void> {
    await uploadComposerImages(ownerId, files, addPending);
    restoreComposerFocus();
  }

  function removeAttachment(a: ComposerAttachment): void {
    URL.revokeObjectURL(a.url);
    transcript.setAttachments(ownerId, attachments.filter((x) => x !== a));
  }

  function onPaste(e: ClipboardEvent): void {
    const files = Array.from(e.clipboardData?.files ?? []).filter((f) => f.type.startsWith('image/'));
    if (!files.length) return;
    e.preventDefault();
    void addImages(files);
  }

  let dragDepth = $state(0);
  function onDragEnter(e: DragEvent): void {
    if (e.dataTransfer?.types?.includes('Files')) dragDepth += 1;
  }
  function onDragLeave(): void {
    dragDepth = Math.max(0, dragDepth - 1);
  }
  function onDrop(e: DragEvent): void {
    dragDepth = 0;
    const files = Array.from(e.dataTransfer?.files ?? []);
    if (!files.some((f) => f.type.startsWith('image/'))) return;
    e.preventDefault();
    void addImages(files);
  }

  const canSend = $derived(!sending && !steering && uploading === 0 && (text.trim().length > 0 || attachments.length > 0));
  const placeholderText = $derived(
    customReplyHint && needsApproval
      ? `Type a custom reply for ${agentName} and press ⏎…`
      : busy
        ? `Queue a follow-up (⏎) or steer ${agentName} mid-turn (⇧⌘⏎)…`
        : threadCfg.interactionMode === 'plan'
          ? `Describe what ${agentName} should investigate and plan — @ files · / commands · ⌃⇧P exit Plan`
          : `Message ${agentName} — @ files · / commands · ⌃⇧P Plan`,
  );
</script>

<div class="composer" bind:this={composerEl} data-status={status} ondragenter={onDragEnter} ondragleave={onDragLeave} ondragover={(e) => e.preventDefault()} ondrop={onDrop} role="group" aria-label="Message composer">
  {#if exited}
    <div class="exited">
      <span class="dim">{st.key === 'suspended' ? `${st.hint}.` : 'This session has ended.'}</span>
      <button class="btn small primary" onclick={onresume}>Resume</button>
    </div>
  {:else}
    {#if showStatusCard}
      <ComposerStatusCard
        {provider}
        effectiveModel={threadCfg.effectiveModel}
        effort={threadCfg.effort}
        interactionMode={threadCfg.interactionMode}
        {statsSummary}
        {branch}
        {cwd}
        onclose={() => (showStatusCard = false)}
        onopenmodel={() => (calm ? boxBar?.openModelPicker() : footerRef?.openModelPicker())}
        onopeneffort={() => (calm ? boxBar?.openEffortPicker() : footerRef?.openEffortPicker())}
        onopenmode={() => footerRef?.openModePicker()}
      />
    {/if}
    <div class="box-wrap" bind:this={wrapEl}>
      {#if EmojiAssistView.component}<EmojiAssistView.component bind:this={emojiEl} textareaEl={ta} />{/if}
      <ComposerPopups
        {popId}
        anchorEl={wrapEl}
        paneEl={composerEl?.parentElement ?? null}
        {paneH}
        attachmentCount={attachments.length}
        {mentionOpen}
        {fileHits}
        {fileSearching}
        {fileError}
        onretryfiles={() => { fileError = null; fileRetryTick += 1; }}
        {fileIdx}
        onfilehover={(i: number) => (fileIdx = i)}
        onacceptmention={acceptMention}
        {cmdOpen}
        {cmdPrefix}
        {suggestions}
        {cmdIdx}
        oncmdhover={(i: number) => (cmdIdx = i)}
        onacceptcmd={acceptCmd}
      />
      <div class="box" class:busy class:drop-active={dragDepth > 0} class:needs-approval={needsApproval} class:plan-mode={threadCfg.interactionMode === 'plan'}>
        {#if needsApproval}
          <ComposerApprovalDock
            sessionId={ownerId}
            {agentName}
            {provider}
            {pendingCall}
            oncustomreply={beginCustomReply}
            onopenterminal={ontoggleterminal}
          />
        {/if}
        <ComposerAttachments {mentionedFiles} onremovemention={removeFileMention} />
        <textarea
          bind:this={ta}
          bind:value={() => text, (value) => transcript.setDraft(ownerId, value)}
          use:composerViewState={{ key: `pty:${ownerId}`, hasText: text.length > 0 }}
          rows="1"
          placeholder={placeholderText}
          aria-label="Message {agentName}"
          spellcheck={cmdPrefix == null}
          {...{ autocorrect: 'off' }}
          autocapitalize="off"
          autocomplete="off"
          dir="auto"
          oninput={syncCaret}
          onclick={syncCaret}
          onkeyup={syncCaret}
          onselect={syncCaret}
          onkeydown={onKeydown}
          onpaste={onPaste}
          aria-autocomplete="list"
          aria-controls={mentionOpen ? `${popId}-files` : cmdOpen ? `${popId}-list` : undefined}
          aria-activedescendant={mentionOpen && fileHits[fileIdx] ? `${popId}-file-${fileIdx}` : cmdOpen && suggestions[cmdIdx] ? `${popId}-opt-${cmdIdx}` : undefined}
        ></textarea>
        <div class="tools">
          <input bind:this={fileEl} type="file" accept="image/*" multiple hidden onchange={pickImages} />
          <button class="icon-btn tool" onclick={() => fileEl?.click()} aria-label="Attach images" title="Attach images (or paste / drop them)"><Icon name="image" size={14} /></button>
          {#if !calm}
            <span class="keys" aria-hidden="true">
              {busy ? '⏎ queue · ⇧⌘⏎ steer · ⇧⏎ new line' : '⏎ send · ⇧⏎ new line · @ file'}
            </span>
          {/if}
          <span class="grow"></span>
          <ComposerSendControls
            bind:this={boxBar}
            chip={calm}
            {catalog}
            {provider}
            cfg={threadCfg}
            {configBusy}
            {busy}
            {canSend}
            {stopping}
            {sendTitle}
            {uploading}
            {agentName}
            onmodelchange={(m) => void applyModelChange(m)}
            oneffortchange={(eff) => void applyEffortChange(eff)}
            onmodechange={(mode) => void applyModeChange(mode)}
            onstop={() => void interrupt()}
            onsteer={() => void steer()}
            onsend={() => void submitOrSlash()}
          />
        </div>
      </div>
      <ComposerAttachments {attachments} onremoveattachment={removeAttachment} />
    </div>
    <ComposerFooter
      {catalog}
      bind:this={footerRef}
      {sessionId}
      {agentName}
      {provider}
      {st}
      {cwd}
      {branch}
      model={threadCfg.effectiveModel}
      pinnedModel={threadCfg.pinnedModel}
      effort={threadCfg.effort}
      interactionMode={threadCfg.interactionMode}
      {configBusy}
      onmodelchange={(m) => void applyModelChange(m)}
      oneffortchange={(eff) => void applyEffortChange(eff)}
      onmodechange={(mode) => void applyModeChange(mode)}
      {termStatus}
      {termInput}
      {uploading}
      {variant}
    />
  {/if}
</div>

<style>
  .composer {
    border-top: 1px solid var(--border);
    background: var(--bg);
    padding-block: 8px 6px;
    padding-inline: clamp(12px, 3.2cqi, 40px);
    flex-shrink: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
    container-type: inline-size;
  }
  .box-wrap {
    position: relative;
    display: flex;
    flex-direction: column;
    gap: 6px;
    max-width: var(--chat-measure, none);
    margin-inline: auto;
    width: 100%;
    min-height: 0;
  }
  .box {
    display: flex;
    flex-direction: column;
    gap: 2px;
    border: 1px solid var(--border);
    border-radius: var(--radius-l);
    background: var(--surface);
    padding-block: 8px 4px;
    padding-inline: 12px 6px;
    overflow: hidden;
    min-width: 0;
    min-height: 0;
    box-shadow: var(--shadow-card);
  }
  .box.needs-approval {
    border-color: color-mix(in srgb, var(--warning) 48%, var(--border));
  }
  .box.plan-mode { border-color: color-mix(in srgb, var(--warning) 42%, var(--border)); }
  .box.drop-active { border-color: var(--accent-line-strong); background: var(--accent-faint); box-shadow: 0 0 0 2px var(--accent-soft); }
  .box:focus-within { border-color: var(--accent-line-strong); box-shadow: 0 0 0 3px var(--accent-soft), var(--shadow-card); }
  textarea {
    min-width: 0; resize: none; border: 0; outline: 0; background: none; color: var(--text);
    font: inherit; font-size: var(--fs-m); line-height: 1.5; min-height: 40px; max-height: 40vh;
    field-sizing: content; flex: 0 1 auto; padding-block: 2px; padding-inline: 0 6px;
    overflow-x: hidden; overflow-y: auto; white-space: pre-wrap; overflow-wrap: anywhere;
    scrollbar-gutter: stable; unicode-bidi: plaintext; text-align: start;
  }
  .tools { display: flex; align-items: center; gap: 6px; min-height: 28px; min-width: 0; }
  .tool { color: var(--text-dim); }
  .keys { font-size: var(--fs-xs); color: var(--text-dim); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; min-width: 0; }
  .grow { flex: 1; }
  textarea::placeholder { color: var(--text-dim); }
  .exited { display: flex; align-items: center; justify-content: center; gap: 10px; padding: 6px 0; font-size: var(--fs-s); }
  @container (max-width: 480px) {
    .composer { padding-block: 6px 4px; padding-inline: 8px; }
    textarea { min-height: 22px; }
  }
  @container (max-width: 420px) { .keys { display: none; } }
  /* In landscape the full-height two-row composer could leave the
     conversation at 0px. Keep the model / effort controls in the footer. */
  @container (min-width: 480px) {
    :global(html[data-kb-short]) .composer { padding-block: 4px 2px; }
    :global(html[data-kb-short]) .box:not(.needs-approval) {
      flex-flow: row wrap;
      align-items: center;
      padding-block: 4px;
    }
    :global(html[data-kb-short]) .box:not(.needs-approval) textarea {
      flex: 1 1 130px;
      max-block-size: 60px;
    }
    :global(html[data-kb-short]) .keys { display: none; }
  }
</style>
