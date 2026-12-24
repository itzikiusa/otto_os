<script lang="ts">
  import type { RuntimeStartComposerProps } from './runtime/runtimeComposerProps';
  // Shared start composer for new threads, embedded conversations and Council.
  import { untrack } from 'svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import type { RuntimeAccessMode } from '../../lib/api/types';
  import { EmojiAssistView } from '../../lib/components/emojiAssistLazy.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import ProviderIcon, { hasProviderIcon } from '../../lib/components/ProviderIcon.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { enterSends } from '../../lib/enterSends';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import {
    formatEffortShort,
    formatModelLabel,
    nextInteractionModeToggle,
    normalizeEffort,
    pickerEfforts,
    supportsEffortSelection,
    supportsInteractionMode,
    type EffortLevel,
    type InteractionMode,
  } from '../../lib/providerModels';
  import { agentProviders, defaultAgentProvider, displayProvider, orderThreadHarnesses, providerReadiness, runtimeBaselineCaps, topLevelProviders } from '../../lib/providers';
  import { isImmediateSlashCommand, parseInteractiveSlashInput, type ComposerSlashCommand } from '../../lib/slashActions';
  import { auth } from '../../lib/stores/auth.svelte';
  import { composerViewState, getTransientComposerDraft, getTransientComposerMode, moveTransientComposerDraft, saveTransientComposerDraft } from '../../lib/stores/runtimeDraftCursor';
  import type { ComposerFile } from '../../lib/stores/runtimeDrafts.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { STAGE_SLASH_COMMANDS } from './newThreadMenus';
  import { addComposerContext, assembleComposerMessage, fileMentionContext } from './runtime/composerContext';
  import { fileDrop } from './runtime/composerDrop';
  import CouncilStagePicker from './runtime/CouncilStagePicker.svelte';
  import { council, councilAgentLabel } from './runtime/councilStage.svelte';
  import { handleSlashMenuKey } from './runtime/runtimeComposer';
  import { withFlows } from './runtime/hostCommands';
  import { modelCommand } from './runtime/modelCommand';
  import RuntimeAccessChip from './runtime/RuntimeAccessChip.svelte';

  import RuntimeContextChips from './runtime/RuntimeContextChips.svelte';
  import type { PickedAgentMention, PickedFileMention } from './runtime/RuntimeMentionMenu.svelte';
  import { terminalTakesEffort } from '../../lib/providerRegistry';
  import { isRuntimeProvider } from './runtime/runtimeThreads.svelte';
  import StageAttach from './runtime/StageAttach.svelte';
  import StageTerminal from './runtime/StageTerminal.svelte';
  import { StageAttachments } from './runtime/stageAttachments.svelte';
  import { capsOf } from './runtime/attachmentSupport';
  import { accessMenu } from './runtime/accessModes';
  import { runtimeModeCommands, sendBlock } from './runtime/composerTarget';
  import RuntimeSendBlock from './runtime/RuntimeSendBlock.svelte';
  import { readStartAccount, readStartPick, startPickStore, writeStartPick } from '../../lib/startPick';
  import StartAccountChip from './StartAccountChip.svelte';
  import { autoGrow, initialProvider, startHarnesses } from './startComposer';
  import { MentionMenuView, StageSlashView } from './threadLazy.svelte';
  import { buildModeMenu } from './threadPickerMenus';
  import { harnessLabel } from './threadsHelpers';

  const ModelPicker = lazyComponent(() => import('../../lib/components/ModelPickerPopover.svelte'));

  let {
    cwd, pickerStart = '', draftKey, draftChoice, workspaceId, compact = false, runtimeOnly = false, allowTerminal = false, allowCouncil = true, defaultProvider, rememberScope,
    accessMode = null, onaccess, placeholder, inputLabel = 'Opening prompt for new thread', error = '', onlaunch, onescape, above, below, prefill = null, onprefilled, onpromptchange, onfactory, flows = [],
  }: RuntimeStartComposerProps = $props();

  const ready = (p: string): boolean => providerReadiness(p).available;
  const allHarnesses = $derived(startHarnesses(orderThreadHarnesses(agentProviders()), runtimeOnly, (p) => isRuntimeProvider(p, auth.meta), ready));
  const harnesses = $derived(topLevelProviders(allHarnesses, auth.meta));
  const councilOn = $derived(allowCouncil && council.on);
  const councilReady = $derived(allowCouncil && council.ready);
  const asking = $derived(councilReady);

  let provider = $state('');
  let selectedModel = $state<string | null>(null);
  let accountId = $state(''); // StartAccountChip's pick ('' = the default login)
  let selectedEffort = $state<EffortLevel | null>(null);
  let interactionMode = $state<InteractionMode>('full');
  let prompt = $state('');
  let terminalReview = $state(false);
  let workspacePicker = $state<ReturnType<typeof RuntimeContextChips>>();
  let ownError = $state('');
  let busy = $state(false);
  let composerBoxEl = $state<HTMLDivElement | null>(null);
  let composerEl = $state<HTMLTextAreaElement | null>(null);
  let agentEl = $state<HTMLButtonElement | null>(null);
  let mentionEl = $state<{ onKey: (e: KeyboardEvent) => boolean } | null>(null);
  let emojiEl = $state<{ onKey: (e: KeyboardEvent) => boolean; openPicker: () => Promise<void> } | null>(null);
  let emojiAria = $state<{ listId: string | null; activeId: string | null }>({ listId: null, activeId: null });

  const runtime = $derived(isRuntimeProvider(provider, auth.meta));
  // A runtime thread's attachments, plan mode and effort levels come from what
  // its agent reports (`MetaResp.runtime_capabilities`), never from its name.
  const stageCaps = $derived(capsOf(null, runtimeBaselineCaps(provider, auth.meta)));
  function newAttachments(): StageAttachments {
    return new StageAttachments(() => stageCaps, () => runtime && !councilOn);
  }
  let files = $state(newAttachments());
  const modeSupported = $derived(supportsInteractionMode(provider, auth.meta) && !runtime);
  const accessShown = $derived(!!accessMode && runtime && !councilOn);
  const planSupported = $derived(runtime && !councilOn && !!stageCaps.plan);
  const takesEffort = $derived(runtime ? (stageCaps.efforts?.length ?? 0) > 0 : terminalTakesEffort(provider, auth.meta, supportsEffortSelection(provider, auth.meta)));
  const planShown = $derived(interactionMode === 'plan' && (modeSupported || planSupported));
  const blocked = $derived(sendBlock(
    councilOn ? 'Ask several' : harnessLabel(provider),
    { ...files.can, plan: modeSupported || planSupported }, interactionMode === 'plan', files.picked,
  ));
  const viewStateArg = $derived({ key: draftKey, hasText: prompt.length > 0 });
  const stageExtrasByKey = new Map<string, StageAttachments>();
  const canTerminal = $derived(allowTerminal && runtime && !runtimeOnly && !councilOn);
  let hydratedKey = '', hydratedChoice: string | undefined, hydratedText = '';
  $effect(() => hydrateDraft(draftKey, draftChoice));
  function hydrateDraft(nextKey: string, choice: string | undefined): void {
    const settling = choice !== undefined && choice === hydratedChoice && untrack(() => !busy);
    hydratedChoice = choice;
    if (nextKey !== hydratedKey) {
      const prevKey = hydratedKey;
      if (prevKey && settling && untrack(() => prompt !== hydratedText || files.context.length || files.picked.length || files.pending)) {
        prompt = moveTransientComposerDraft(prevKey, nextKey, untrack(() => prompt));
        stageExtrasByKey.delete(prevKey);
        [hydratedKey, hydratedText] = [nextKey, ''];
        return;
      }
      // Persist outgoing project draft, @file context chips, and attachments to its own key BEFORE switching (#25).
      if (prevKey) {
        // Keep the attachment owner, including any reads still in progress.
        untrack(() => {
          saveTransientComposerDraft(prevKey, prompt, undefined, interactionMode);
          if (files.context.length || files.picked.length || files.pending) stageExtrasByKey.set(prevKey, files);
          else stageExtrasByKey.delete(prevKey);
        });
      }
      hydratedKey = nextKey;
      const saved = getTransientComposerDraft(nextKey) ?? '';
      const mode = getTransientComposerMode(nextKey);
      if (mode) interactionMode = mode;
      hydratedText = saved;
      if (prevKey || (saved && !untrack(() => prompt))) prompt = saved;
      if (prevKey) {
        files = stageExtrasByKey.get(nextKey) ?? newAttachments();
        terminalReview = false;
      }
    }
  }
  $effect(() => {
    const key = draftKey, val = prompt;
    if (key && key === hydratedKey) saveTransientComposerDraft(key, val, undefined, interactionMode);
    onpromptchange?.(val, !!(files.context.length || files.picked.length || files.pending));
  });
  const displayProv = $derived(displayProvider(provider, auth.meta));
  const agentLabel = $derived.by(() => {
    const meta = auth.meta;
    if (councilOn) return councilAgentLabel(meta);
    const model = selectedModel ? formatModelLabel(provider, selectedModel, meta) : harnessLabel(displayProv);
    return takesEffort ? `${model} · ${selectedEffort ? formatEffortShort(selectedEffort) : 'Default effort'}` : model;
  });

  $effect(() => {
    if (!provider || (harnesses.length > 0 && !harnesses.includes(displayProv))) {
      const def = defaultProvider ?? defaultAgentProvider();
      const target = allHarnesses.includes(def) && ready(def) ? def : initialProvider(harnesses, displayProvider(def, auth.meta), ready) || (runtimeOnly ? '' : def);
      selectProvider(target);
    }
  });

  // The last pick for this scope, once the offered agents are known; then
  // every change is kept (an agent no longer installed falls back above).
  let restoredScope = '';
  $effect(() => {
    const scope = rememberScope;
    const offered = allHarnesses;
    if (!scope || scope === restoredScope || offered.length === 0) return;
    restoredScope = scope;
    const pick = readStartPick(startPickStore(), scope, offered, ready);
    if (pick) {
      selectProvider(pick.provider);
      selectedModel = pick.model;
      // Stored choices can outlive a provider upgrade. A named account
      // has its own catalog, so test only its family-level capabilities
      // until its picker has fetched the account-specific model list.
      const effort = normalizeEffort(pick.effort);
      const available = accountId && runtime ? stageCaps.efforts
        : pickerEfforts(provider, selectedModel, auth.meta, runtime ? stageCaps.efforts : undefined);
      selectedEffort = effort && takesEffort && available?.includes(effort) ? effort : null;
    }
  });
  $effect(() => {
    const scope = rememberScope;
    const pick = { provider, model: selectedModel, effort: selectedEffort };
    if (scope && scope === restoredScope && pick.provider) writeStartPick(startPickStore(), scope, pick);
  });

  function selectProvider(next: string): void {
    if (provider === next) return;
    provider = next;
    const parent = displayProvider(next, auth.meta);
    const saved = next === parent ? readStartAccount(startPickStore(), parent) : '';
    accountId = saved.startsWith('provider:') ? '' : saved;
    resetModel();
  }
  function resetModel(): void {
    selectedModel = selectedEffort = null;
  }

  /** Focus the box (the caret at the end when asked). */
  export function focus(caretToEnd = false): void {
    queueMicrotask(() => {
      if (!composerEl) return;
      autoGrow(composerEl, compact);
      composerEl.focus();
      if (caretToEnd) composerEl.setSelectionRange(prompt.length, prompt.length);
    });
  }

  // A prefilled draft lands once, the caret after it; nothing is sent.
  $effect(() => {
    const t = prefill;
    if (t == null) return;
    untrack(() => {
      prompt = t;
      focus(true);
      onprefilled?.();
    });
  });

  let pickerOpen = $state(false);
  function openModelMenu(): void {
    if (agentEl) pickerOpen = true;
  }
  $effect(() => (pickerOpen && allowCouncil ? untrack(() => council.watchModifiers({ provider, accountId, model: selectedModel, effort: selectedEffort })) : undefined));

  function openModeMenu(anchor?: HTMLElement): void {
    const target = anchor ?? agentEl;
    if (!target) return;
    if (runtime && accessShown && accessMode && onaccess) {
      ctxMenu.showAt(target, accessMenu(accessMode, harnessLabel(provider), cwd || pickerStart, onaccess), { align: 'end' });
      return;
    }
    if (!modeSupported) return;
    ctxMenu.showAt(target, buildModeMenu(interactionMode, (m) => (interactionMode = m)), { align: 'end' });
  }

  /** Send what is in the box again (the host's Retry after a failed start). */
  export function retry(): Promise<void> {
    return launch(true);
  }

  /** The text in the box (the host names a branch from it). */
  export function draftText(): string {
    return prompt;
  }

  /** What "Send to Factory" takes along: the text with its context, and the files;
   *  null while one is still being read (it would be left behind). */
  export function handoff(): { request: string; attachments: ComposerFile[] } | null {
    return files.pending ? null : { request: assembleComposerMessage(prompt.trim(), files.context), attachments: files.picked };
  }

  /** Replace the composer draft and focus it (used by prompt starter chips). */
  export function setDraft(text: string, restoreFrom?: string): void {
    // A failed launch may have moved the stage into its new worktree.
    // Keep its mentions and attachments together with the retry text.
    if (restoreFrom && !files.context.length && !files.pending && !files.picked.length) {
      const mode = getTransientComposerMode(restoreFrom);
      if (mode && interactionMode !== 'plan') interactionMode = mode;
      const extras = stageExtrasByKey.get(restoreFrom);
      if (extras) {
        files = extras;
        stageExtrasByKey.delete(restoreFrom);
      }
    }
    prompt = text;
    focus(true);
  }

  function handleDropFiles(dropped: File[]): void {
    if (busy) return;
    ownError = '';
    void files.add(dropped);
  }

  /** Start with a message the host wrote (a suggestion, a menu ask) and the
   *  composer's picks; `access` overrides the chip for this start. */
  export function launchText(text: string, access?: RuntimeAccessMode): Promise<boolean> {
    return run({ withPrompt: true, message: text, titleSeed: text, raw: true, access, background: false });
  }

  async function run(o: { withPrompt: boolean; message: string; titleSeed: string; raw: boolean; access?: RuntimeAccessMode; background: boolean; terminal?: { effort: EffortLevel | null } }): Promise<boolean> {
    if (busy || files.pending || blocked) return false;
    const readiness = providerReadiness(provider);
    if (!provider || !readiness.available) {
      toasts.error(`Couldn’t start ${harnessLabel(provider)}`, readiness.message);
      return false;
    }
    ownError = '';
    busy = true;
    const submittedDraftKey = draftKey, submittedText = prompt;
    try {
      const ok = await onlaunch({
        provider,
        runtime: runtime && !o.terminal,
        ...(o.terminal ? { terminal: true } : {}),
        council: o.withPrompt && councilReady,
        background: o.background,
        model: selectedModel, accountId: accountId || null,
        effort: o.terminal ? o.terminal.effort : takesEffort ? selectedEffort : null,
        interactionMode,
        plan: planSupported && interactionMode === 'plan',
        withPrompt: o.withPrompt,
        message: o.message,
        titleSeed: o.titleSeed,
        attachments: o.withPrompt ? files.list : [],
        accessMode: o.terminal ? null : o.access ?? (runtime ? accessMode : null),
        raw: o.raw,
      });
      if (ok && !o.raw) {
        saveTransientComposerDraft(submittedDraftKey, '', submittedText);
        stageExtrasByKey.delete(submittedDraftKey);
        if (hydratedKey === submittedDraftKey && prompt === submittedText) {
          prompt = '';
          files.context = [];
          files.picked = [];
        }
      }
      return ok;
    } finally {
      busy = false;
    }
  }

  async function launch(withPrompt: boolean, overridePrompt?: string, background = false): Promise<void> {
    if (busy || files.pending) return;
    const rawPrompt = overridePrompt ?? (withPrompt ? prompt.trim() : '');
    if (withPrompt && overridePrompt === undefined && typeof workspacePicker !== 'undefined' && workspacePicker?.choose(prompt)) return;
    const slash = withPrompt && overridePrompt === undefined ? parseInteractiveSlashInput(rawPrompt) : null;
    switch (slash?.kind) {
      case 'open-model-picker':
      case 'open-effort-picker': // one picker holds model and effort
        prompt = '';
        queueMicrotask(openModelMenu);
        return;
      case 'open-mode-picker':
        prompt = '';
        queueMicrotask(() => openModeMenu());
        return;
      case 'set-model':
      case 'set-effort': {
        const id = accountId, p = provider, model = selectedModel;
        const pick = await modelCommand(slash, p, id, model, selectedEffort, takesEffort ? (runtime ? stageCaps.efforts : undefined) : []);
        if (id !== accountId || p !== provider || model !== selectedModel || rawPrompt !== prompt.trim()) return;
        prompt = '';
        if (!pick) return openModelMenu();
        selectedModel = pick.model;
        selectedEffort = pick.effort;
        return;
      }
      case 'set-mode':
        if (councilOn && slash.mode === 'plan' && slash.prompt) {
          return launch(true, `Propose a plan without changing files.\n\n${slash.prompt}`, background);
        }
        if (runtime && slash.mode !== 'plan' && !/^\/code(?:\s|$)/i.test(rawPrompt)) {
          prompt = '';
          openModeMenu();
          return;
        }
        interactionMode = slash.mode;
        if (slash.mode === 'plan' && !modeSupported && !planSupported) {
          prompt = slash.prompt ?? '';
          return;
        }
        if (slash.prompt) await launch(true, slash.prompt, background);
        else prompt = '';
        return;
      case 'send-prompt':
        return launch(true, slash.prompt, background);
    }
    const rawTrimmed = rawPrompt.trim();
    if (withPrompt && !rawTrimmed && files.list.length === 0 && files.context.length === 0) {
      composerEl?.focus();
      return;
    }
    if (withPrompt && councilOn && !councilReady) {
      ownError = 'Pick at least two agents to ask, or turn Ask several off.';
      return;
    }
    const message = withPrompt ? assembleComposerMessage(rawTrimmed, files.context) : '';
    await run({ withPrompt, message, titleSeed: rawTrimmed || files.context[0]?.label || '', raw: false, background });
  }

  let cmdIdx = $state(0);
  let cmdDismissed = $state(false);
  const slashPopId = $props.id();
  const cmdPrefix = $derived.by(() => {
    const m = /^\/([\w:-]*)$/.exec(prompt);
    return m ? m[1].toLowerCase() : null;
  });
  const commands = $derived(runtime
    ? runtimeModeCommands(STAGE_SLASH_COMMANDS, planSupported, accessShown).filter((c) => c.name !== 'effort' || takesEffort)
    : STAGE_SLASH_COMMANDS);
  const slashSuggestions = $derived(cmdPrefix == null || cmdDismissed ? [] : withFlows(prompt, commands.filter((c) => c.name.toLowerCase().includes(cmdPrefix)), flows));
  const cmdOpen = $derived(slashSuggestions.length > 0);
  $effect(() => {
    void slashSuggestions.length;
    cmdIdx = 0;
  });
  $effect(() => {
    void prompt;
    cmdDismissed = false;
  });

  function acceptStageCmd(c: ComposerSlashCommand): void {
    // A command that acts at once runs now; anything else waits for its text.
    const now = isImmediateSlashCommand(c.name);
    prompt = now ? `/${c.name}` : `/${c.name} `;
    cmdDismissed = true;
    if (now) void launch(true);
    else focus(true);
  }

  function handleMentionFile(picked: PickedFileMention): void {
    prompt = picked.nextText;
    files.context = addComposerContext(files.context, fileMentionContext({ path: picked.path, label: picked.display, isDir: picked.isDir }));
    queueMicrotask(() => composerEl && autoGrow(composerEl, compact));
  }

  function handleMentionAgent(picked: PickedAgentMention): void {
    prompt = picked.nextText;
    const o = picked.option;
    if (councilOn) {
      council.pick({ provider: o.provider, accountId: readStartAccount(startPickStore(), o.provider), model: o.model ?? null, effort: null });
    } else if (harnesses.includes(o.provider)) {
      selectProvider(o.provider);
      if (selectedModel !== (o.model || null)) selectedEffort = null;
      selectedModel = o.model || null;
    }
  }

  function onComposerKeydown(e: KeyboardEvent): void {
    if (e.isComposing || e.keyCode === 229 || mentionEl?.onKey(e) || emojiEl?.onKey(e)) return;
    if (e.ctrlKey && e.shiftKey && !e.metaKey && !e.altKey && (e.key === 'P' || e.key === 'p' || e.code === 'KeyP') && !cmdOpen && (modeSupported || planSupported)) {
      e.preventDefault();
      interactionMode = modeSupported ? nextInteractionModeToggle(interactionMode) : interactionMode === 'plan' ? 'full' : 'plan';
      return;
    }
    if (cmdOpen && handleSlashMenuKey(e, slashSuggestions, cmdIdx, (i) => (cmdIdx = i), () => (cmdDismissed = true), acceptStageCmd)) {
      return;
    }
    if (e.key === 'Escape' && !prompt && onescape?.()) {
      e.preventDefault();
      return;
    }
    if (enterSends(e)) {
      e.preventDefault();
      void launch(!((e.metaKey || e.ctrlKey) && !prompt.trim() && files.context.length === 0 && files.list.length === 0), undefined, e.metaKey || e.ctrlKey);
    }
  }

  /** A file or folder: `@` at the end, and the mention typeahead takes over. */
  function insertMention(): void {
    prompt = prompt && !/\s$/.test(prompt) ? `${prompt} @` : `${prompt}@`;
    MentionMenuView.prefetch();
    focus(true);
  }
  const terminalProblem = $derived(files.pending || files.picked.length ? 'Remove image and PDF attachments before opening the CLI.'
    : interactionMode !== 'full' ? 'Leave the selected chat mode before opening the CLI.' : null);
  function startTerminal(message: string, effort: EffortLevel | null): void {
    if (busy || !canTerminal || terminalProblem) return;
    terminalReview = false;
    void run({ withPrompt: !!message, message, titleSeed: prompt.trim() || files.context[0]?.label || '', raw: false, background: false, terminal: { effort } });
  }

  let mentionAria = $state<{ listId: string | null; activeId: string | null }>({ listId: null, activeId: null });
  const shownError = $derived(ownError || error);
  // A council's seats are read-only by design, and a terminal agent takes the
  // meta row's mode menu instead.
  const startMeta = $derived({ attaching: files.pending > 0, modeSupported, accessShown, planSupported, interactionMode,
    setMode: (m: InteractionMode) => (interactionMode = m), openModeMenu });
</script>

{@render above?.(startMeta)}
<div
  class="nt-composer"
  class:compact
  class:plan={planShown}
  bind:this={composerBoxEl}
  use:fileDrop={{ box: () => composerBoxEl, onfiles: handleDropFiles }}
  data-testid="start-composer"
>
  {#if cmdOpen && StageSlashView.component}
    <StageSlashView.component
      id={slashPopId}
      items={slashSuggestions}
      active={cmdIdx}
      onaccept={acceptStageCmd}
      onhover={(i) => (cmdIdx = i)}
    />
  {/if}
  {#if prompt.includes('@') && MentionMenuView.component}
    <MentionMenuView.component
      bind:this={mentionEl}
      text={prompt}
      cwd={cwd || null}
      textareaEl={composerEl}
      anchorEl={composerBoxEl}
      allowAgents={true}
      agentSectionLabel={councilOn ? 'Add a model to compare' : 'Switch agent'}
      onpickfile={handleMentionFile}
      onpickagent={handleMentionAgent}
      ondrilldir={(nextText) => { prompt = nextText; }}
      onaria={(s) => (mentionAria = s)}
    />
  {/if}
  {#if EmojiAssistView.component}<EmojiAssistView.component bind:this={emojiEl} textareaEl={composerEl} onaria={(s) => (emojiAria = s)} />{/if}
  <RuntimeContextChips
    bind:this={workspacePicker} {workspaceId} {cwd} owner={draftKey}
    onpick={(item, change) => {
      if (change && prompt === change.from) prompt = change.to;
      files.context = addComposerContext(files.context, item);
    }}
    context={files.context}
    onremove={(id) => (files.context = files.context.filter((c) => c.id !== id))}
    onfocus={() => focus()}
  />
  <textarea
    bind:this={composerEl}
    bind:value={prompt}
    use:composerViewState={viewStateArg}
    dir="auto"
    rows={2}
    spellcheck="false"
    {...{ autocorrect: 'off' }}
    autocapitalize="off"
    autocomplete="off"
    placeholder={planShown
      ? 'Describe what to explore and plan. @ files, / commands, ⌃⇧P leaves Plan'
      : (placeholder ?? 'Ask anything. @ files or agents, / commands')}
    aria-label={inputLabel}
    aria-autocomplete="list"
    aria-controls={mentionAria.listId ?? emojiAria.listId ?? (cmdOpen ? `${slashPopId}-list` : undefined)}
    aria-activedescendant={mentionAria.activeId ?? emojiAria.activeId ?? (cmdOpen && slashSuggestions[cmdIdx] ? `${slashPopId}-opt-${cmdIdx}` : undefined)}
    data-testid="new-thread-input"
    disabled={busy}
    onfocus={() => { MentionMenuView.prefetch(); StageSlashView.prefetch(); }}
    oninput={(e) => {
      if (e.currentTarget.value.includes('@')) MentionMenuView.prefetch();
      if (e.currentTarget.value.startsWith('/')) StageSlashView.prefetch();
      autoGrow(e.currentTarget, compact);
    }}
    onkeydown={onComposerKeydown}
    onpaste={(e) => files.paste(e)}
  ></textarea>
  <StageAttach part="list" {files} />

  {#if blocked}
    <RuntimeSendBlock message={blocked} onleave={interactionMode === 'plan' && !planShown ? () => { interactionMode = 'full'; focus(); } : undefined} />
  {/if}
  {#if shownError}
    <p class="nt-error" use:announceShown={{ text: shownError, assertive: true }}>{shownError}</p>
  {/if}

  {#if allowCouncil}
    <CouncilStagePicker {accountId} disabled={busy} part="seats" {provider} model={selectedModel} effort={selectedEffort} onadd={openModelMenu} />
  {/if}
  <div class="nt-foot">
    <StageAttach part="picker" {files} {busy} onmention={insertMention} onemoji={() => void emojiEl?.openPicker()}
      oncontext={workspaceId ? () => { workspacePicker?.choose(); } : undefined}
      onfactory={onfactory ? () => { const draft = handoff(); if (draft) onfactory(draft); } : undefined}
      onterminal={canTerminal ? () => { if (!workspacePicker?.choose(prompt)) terminalReview = true; } : undefined} />
    <span class="nt-spacer"></span>
    {#if allowCouncil}
      <CouncilStagePicker {accountId} part="toggle" {provider} model={selectedModel} effort={selectedEffort} disabled={busy} />
    {/if}
    <button
      bind:this={agentEl}
      type="button"
      class="nt-agent"
      aria-haspopup="menu"
      aria-label="Agent: {harnessLabel(displayProv)}, {agentLabel}"
      title="Harness, model and effort (/model · /effort)"
      data-testid="picker-agent"
      onpointerenter={() => ModelPicker.prefetch()}
      disabled={busy}
      aria-expanded={pickerOpen}
      onclick={openModelMenu}
    >
      {#if hasProviderIcon(displayProv)}
        <ProviderIcon provider={displayProv} size={14} />
      {:else}
        <Icon name="terminal" size={14} />
      {/if}
      <span class="ellipsis">{agentLabel}</span>
    </button>
    <StartAccountChip bind:provider disabled={busy} bind:value={accountId} onchange={resetModel} />
    {#if accessShown}
      <span class="nt-access">
        <RuntimeAccessChip mode={accessMode!} agent={harnessLabel(provider)} cwd={cwd || pickerStart} disabled={busy} onpick={(m) => onaccess?.(m)} />
      </span>
    {/if}
    <button
      type="button"
      class="nt-send"
      class:ask={asking}
      aria-label={files.pending ? 'Reading attachments' : busy ? 'Starting thread' : asking ? `Ask ${council.seats.length} agents` : 'Start thread'}
      title={asking ? 'Ask every agent (↵) — ⌘↵ starts them in the background' : 'Start thread (↵) — ⌘↵ with no text opens an empty one'}
      data-testid="new-thread-send-btn"
      disabled={busy || !!blocked || !!files.pending || (!prompt.trim() && files.context.length === 0 && files.list.length === 0)}
      onclick={() => void launch(true)}
    >
      {#if busy || files.pending}
        <span class="spinner" aria-hidden="true"></span>
      {:else if asking}
        Ask {council.seats.length}
      {:else}
        <Icon name="arrowUp" size={16} />
      {/if}
    </button>
  </div>
</div>

{@render below?.(startMeta)}
{#if terminalReview && canTerminal}
  <StageTerminal {provider} {cwd} {accountId} model={selectedModel} effort={selectedEffort}
    message={assembleComposerMessage(prompt.trim(), files.context)} problem={terminalProblem}
    onclose={() => { terminalReview = false; focus(); }} onstart={startTerminal} />
{/if}

{#if pickerOpen && agentEl && ModelPicker.component}
  <ModelPicker.component
    anchor={agentEl}
    providers={harnesses}
    provider={displayProv}
    {accountId}
    model={selectedModel}
    effort={selectedEffort}
    mode={interactionMode}
    onprovider={selectProvider}
    onmodel={(m) => { if (allowCouncil) council.pick({ provider, accountId, model: m, effort: selectedEffort }); selectedModel = m; }}
    oneffort={takesEffort ? (e) => (selectedEffort = e) : undefined}
    effortLevels={runtime ? (stageCaps.efforts ?? []) : undefined}
    onmode={modeSupported ? (m) => (interactionMode = m) : undefined}
    onclose={() => (pickerOpen = false)}
  />
{/if}

<style>
  @media (min-width: 641px) {
    /* Tall enough for "Send to Factory" to show under Otto's own commands. */
    .nt-composer { --pop-max: min(340px, 36dvh); }
  }
  .nt-composer {
    position: relative;
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 14px 14px 10px;
    border-radius: var(--radius-l);
    border: 1px solid var(--border);
    background: var(--surface);
    box-shadow: var(--shadow-card);
  }
  .nt-composer.compact {
    container-type: inline-size;
    gap: 6px;
    padding: 10px 10px 8px;
    border-radius: var(--radius-m);
  }
  .nt-composer:focus-within {
    border-color: var(--accent-line-strong);
    box-shadow: 0 0 0 2px var(--accent-soft), var(--shadow-card);
  }
  .nt-composer:global([data-drop]) {
    border-color: var(--accent-solid);
    background: color-mix(in srgb, var(--accent-soft) 45%, var(--surface));
    box-shadow: 0 0 0 2px var(--accent-soft), var(--shadow-card);
  }
  .nt-composer.plan {
    border-color: color-mix(in srgb, var(--warning) 42%, var(--border));
  }
  .nt-composer textarea {
    inline-size: 100%;
    min-block-size: 56px;
    max-block-size: 240px;
    resize: none;
    border: 0;
    padding: 0;
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: var(--fs-l);
    line-height: 1.6;
    unicode-bidi: plaintext;
    text-align: start;
    outline: none;
    field-sizing: content;
  }
  .nt-composer.compact textarea {
    min-block-size: 40px;
    max-block-size: 180px;
  }
  .nt-error {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--danger);
  }
  .nt-foot {
    display: flex;
    align-items: center;
    gap: 8px;
    min-inline-size: 0;
  }
  .compact .nt-foot {
    gap: 4px;
  }
  .nt-spacer { flex: 1; }
  .nt-agent {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    min-inline-size: 0;
    max-inline-size: 260px;
    block-size: 30px;
    padding-inline: 8px;
    border: 0;
    border-radius: var(--radius-m);
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: var(--fs-m);
    cursor: pointer;
  }
  .compact .nt-agent {
    flex: 0 1 auto;
    padding-inline: 6px;
    font-size: var(--fs-s);
  }
  .nt-agent:hover:not(:disabled) {
    background: var(--hover);
  }
  .nt-access {
    display: inline-flex;
    flex: 0 1 auto;
    min-inline-size: 0;
  }
  /* A dock at its narrowest (280 px): the access chip keeps its icon (its
     name stays in the aria-label and tooltip), the agent chip its model. */
  @container (max-width: 340px) {
    .nt-access :global(.ellipsis) {
      display: none;
    }
  }
  .nt-send {
    display: grid;
    place-items: center;
    flex-shrink: 0;
    inline-size: 32px;
    block-size: 32px;
    border: 0;
    border-radius: 50%;
    background: var(--accent-solid);
    color: var(--accent-contrast);
    cursor: pointer;
  }
  .nt-send:disabled {
    background: var(--surface-3);
    color: var(--text-dim);
    cursor: default;
  }
  .nt-send.ask {
    inline-size: auto;
    padding-inline: 12px;
    border-radius: 999px;
    font-weight: 600;
  }
  .nt-send .spinner {
    --spinner-size: 14px;
  }
  @media (pointer: coarse) {
    .nt-foot > :global(button) {
      min-block-size: calc(var(--hit-min) + 8px);
      min-inline-size: calc(var(--hit-min) + 8px);
      justify-content: center;
    }
  }
  @media (max-width: 640px), (pointer: coarse) {
    .nt-foot { flex-wrap: wrap; }
    .nt-send { margin-inline-start: auto; }
  }
  @media (max-width: 1024px) {
    .nt-composer textarea {
      font-size: 16px; /* ui-guards: allow — 16px stops iOS zoom-on-focus */
    }
  }
  @media (max-width: 640px) {
    .nt-composer {
      padding: 10px 10px 8px;
      gap: 6px;
    }
    .nt-foot { gap: 6px; }
    .nt-agent { max-inline-size: 100%; }
  }
</style>
