<script lang="ts">
  // Extracted composer box wrapper for RuntimeThread.svelte so RuntimeThread
  // stays cleanly under 800 LOC.
  import type { Snippet } from 'svelte';
  import type { RuntimeAccessMode, RuntimeSession } from '../../../lib/api/types';
  import type { MenuItem } from '../../../lib/contextmenu.svelte';
  import { EmojiAssistView } from '../../../lib/components/emojiAssistLazy.svelte';
  import type { ComposerSlashCommand } from '../../../lib/slashActions';
  import { composerViewState } from '../../../lib/stores/runtimeDraftCursor';
  import type { RuntimeComposerDraft } from '../../../lib/stores/runtimeDrafts.svelte';
  import { StageSlashView } from '../threadLazy.svelte';
  import type { TakesCaps } from './attachmentSupport';
  import { addComposerContext } from './composerContext';
  import { pasteFiles } from './composerDrop';
  import RuntimeAskAgent from './RuntimeAskAgent.svelte';
  import RuntimeComposerFooter from './RuntimeComposerFooter.svelte';
  import RuntimeComposerImages from './RuntimeComposerImages.svelte';
  import RuntimeContextChips from './RuntimeContextChips.svelte';
  import RuntimeSendBlock from './RuntimeSendBlock.svelte';

  interface Props {
    sessionId: string;
    ownerId: string;
    provider: string;
    session: RuntimeSession | null | undefined;
    draft: RuntimeComposerDraft;
    agentChat: boolean;
    agentName: string;
    nextAgent: string;
    effectiveCwd: string | null;
    closed: boolean;
    running: boolean;
    canSteer: boolean;
    canImages: boolean;
    canFiles: boolean;
    canPickAccess: boolean;
    canSendOrQueue: boolean;
    planOn: boolean;
    delegating: boolean;
    switchArmed: boolean;
    conflict: boolean;
    blocked: string | null;
    waiting: boolean;
    composerFolded: boolean;
    accessMode: RuntimeAccessMode;
    defaultAccess: RuntimeAccessMode;
    accessModeOverride: RuntimeAccessMode | null;
    caps: TakesCaps;
    action: 'send' | 'queue' | 'steer' | 'stop';
    /** True when the thread has queued or paused prompts so independent queuing is relevant (OT-03.04). */
    hasQueued?: boolean;
    /** Whether the next queued prompt runs independently of prior queued items (OT-03.04). */
    queueIndependent?: boolean;
    onToggleIndependent?: () => void;
    popId: string;
    suggestions: ComposerSlashCommand[];
    cmdIdx: number;
    placeholder: string;
    composerStateArg: { key: string; hasText: boolean };
    composerFootLeadSlot?: Snippet<[{ focusComposer: () => void }]>;
    contextItems?: (focusComposer: () => void) => MenuItem[];
    testIds?: { composer?: string; attach?: string; model?: string; stop?: string; send?: string };
    composerBoxEl: HTMLDivElement | null;
    composerEl: HTMLTextAreaElement | null;
    workspacePicker: ReturnType<typeof RuntimeContextChips> | undefined;
    askEl: { onKey: (e: KeyboardEvent) => boolean } | null;
    emojiEl: { onKey: (e: KeyboardEvent) => boolean; openPicker: () => Promise<void> } | null;
    footerRef: ReturnType<typeof RuntimeComposerFooter> | undefined;
    mentionAria: { listId: string | null; activeId: string | null };
    emojiAria: { listId: string | null; activeId: string | null };
    onacceptcmd: (c: ComposerSlashCommand) => void;
    onhovercmd: (i: number) => void;
    onkeydown: (e: KeyboardEvent) => void;
    onrecover?: () => void;
    onfiles: (files: FileList | File[]) => void;
    onplan: (on: boolean) => void;
    onaccess: (m: RuntimeAccessMode) => void;
    onfocuscomposer: () => void;
    oncompact: (cmd: string) => void;
    onstop: () => void;
    onsend: () => void;
    onalt: () => void;
  }

  let {
    sessionId, ownerId, provider, session, draft, agentChat, agentName, nextAgent,
    effectiveCwd, closed, running, canSteer, canImages, canFiles, canPickAccess,
    canSendOrQueue, planOn, delegating, switchArmed, conflict, blocked, waiting,
    composerFolded, accessMode, defaultAccess, accessModeOverride, caps, action,
    hasQueued = false, queueIndependent = false, onToggleIndependent,
    popId, suggestions, cmdIdx, placeholder, composerStateArg, composerFootLeadSlot,
    contextItems, testIds,
    composerBoxEl = $bindable(), composerEl = $bindable(), workspacePicker = $bindable(),
    askEl = $bindable(), emojiEl = $bindable(), footerRef = $bindable(),
    mentionAria = $bindable(), emojiAria = $bindable(),
    onacceptcmd, onhovercmd, onkeydown, onrecover, onfiles, onplan, onaccess,
    onfocuscomposer, oncompact, onstop, onsend, onalt,
  }: Props = $props();
</script>

<div class="rt-composer" class:rt-folded={composerFolded} style:border-color={planOn ? 'color-mix(in srgb, var(--warning) 42%, var(--border))' : undefined} bind:this={composerBoxEl}>
  {#if suggestions.length > 0 && StageSlashView.component}
    <StageSlashView.component id={popId} items={suggestions} active={cmdIdx} onaccept={onacceptcmd} onhover={onhovercmd} />
  {/if}
  {#if EmojiAssistView.component}<EmojiAssistView.component bind:this={emojiEl} textareaEl={composerEl} onaria={(s) => (emojiAria = s)} />{/if}
  <RuntimeContextChips
    bind:this={workspacePicker}
    workspaceId={agentChat ? undefined : session?.workspace_id}
    {sessionId}
    owner={ownerId}
    cwd={effectiveCwd}
    onpick={(item, change) => {
      if (change && draft.text === change.from) draft.text = change.to;
      draft.context = addComposerContext(draft.context, item);
    }}
    context={draft.context}
    onremove={(id) => { draft.context = draft.context.filter((c) => c.id !== id); }}
    onfocus={onfocuscomposer}
  />
  <RuntimeAskAgent
    bind:this={askEl}
    part="chips"
    {sessionId}
    {provider}
    access={accessMode}
    cwd={effectiveCwd}
    textareaEl={composerEl}
    anchorEl={composerBoxEl}
    allowAgents={!agentChat}
    readOnly={!!session?.meta?.read_only}
    text={draft.text}
    onreplace={(t) => { draft.text = t; onfocuscomposer(); }}
    onaddcontext={(ctx) => { draft.context = addComposerContext(draft.context, ctx); }}
    onaria={(s) => (mentionAria = s)}
  />
  <textarea
    bind:this={composerEl}
    bind:value={draft.text}
    use:composerViewState={composerStateArg}
    dir="auto"
    rows={composerFolded ? 1 : 2}
    spellcheck="false"
    {...{ autocorrect: 'off' }}
    autocapitalize="off"
    autocomplete="off"
    disabled={draft.reopening}
    {placeholder}
    aria-label="Message"
    aria-autocomplete="list"
    aria-controls={mentionAria.listId ?? emojiAria.listId ?? (suggestions.length > 0 ? `${popId}-list` : undefined)}
    aria-activedescendant={mentionAria.activeId ?? emojiAria.activeId ?? (suggestions.length > 0 && suggestions[cmdIdx] ? `${popId}-opt-${cmdIdx}` : undefined)}
    data-testid={testIds?.composer ?? 'runtime-composer'}
    {onkeydown}
    onpaste={(e) => pasteFiles(e, ownerId, draft, caps, nextAgent)}
  ></textarea>
  {#if draft.images.length > 0}
    <RuntimeComposerImages images={draft.images} onremove={(i) => (draft.images = draft.images.filter((_, j) => j !== i))} />
  {/if}
  {#if blocked}
    <RuntimeSendBlock
      message={blocked}
      onhistory={conflict ? () => { draft.freshContext = false; onfocuscomposer(); } : undefined}
      onleave={planOn && (!caps.plan || delegating) ? () => { draft.plan = false; onfocuscomposer(); } : undefined}
    />
  {/if}
  <RuntimeComposerFooter
    bind:this={footerRef}
    {sessionId} {ownerId} {provider} {session} {draft} {agentChat} {agentName} {nextAgent}
    {effectiveCwd} {closed} {running} {canSteer} {canImages} {canFiles} {canPickAccess}
    {canSendOrQueue} {planOn} {delegating} {switchArmed} {blocked} {waiting}
    {accessMode} {defaultAccess} {accessModeOverride} {caps} {action}
    {hasQueued} {queueIndependent} {onToggleIndependent}
    {composerFootLeadSlot} {contextItems} {testIds}
    {onrecover}
    oncontext={!agentChat && session?.workspace_id ? () => { workspacePicker?.choose(); } : undefined}
    {onfiles}
    onemoji={() => void emojiEl?.openPicker()}
    onmention={() => { composerEl?.focus(); composerEl?.setRangeText('@', composerEl.selectionStart, composerEl.selectionEnd, 'end'); composerEl?.dispatchEvent(new Event('input', { bubbles: true })); }}
    {onplan} {onaccess} {onfocuscomposer} {oncompact} {onstop} {onsend} {onalt}
  />
</div>

<style>
  .rt-composer { position: relative; display: flex; flex-direction: column; gap: var(--sp-3); padding-block: var(--sp-4) var(--sp-3); padding-inline: var(--sp-5) var(--sp-3); border: 1px solid var(--border); border-radius: var(--radius-l); background: var(--surface); box-shadow: var(--shadow-card); flex-shrink: 0; }
  /* An approval folds the empty composer. Keep a usable input when queued
     messages add controls, letting the footer wrap onto its own line in Grid. */
  .rt-composer.rt-folded { flex-flow: row wrap; align-items: center; justify-content: flex-end; padding-block: var(--sp-2); }
  .rt-composer.rt-folded textarea { flex: 1 1 14ch; min-inline-size: min(100%, 14ch); min-block-size: 1lh; }
  .rt-composer:global([data-drop]) { border-color: var(--accent-line-strong); background: var(--accent-faint); }
  .rt-composer:focus-within { border-color: var(--accent-line); box-shadow: 0 0 0 1px var(--accent-line); }
  .rt-composer textarea { inline-size: 100%; min-block-size: calc(2lh); max-block-size: 40cqb; resize: none; border: 0; padding: 0; background: transparent; color: var(--text); font: inherit; font-size: var(--fs-l); line-height: 1.6; unicode-bidi: plaintext; text-align: start; outline: none; field-sizing: content; }
  @container (max-block-size: 420px) {
    .rt-composer { gap: var(--sp-1); padding-block: var(--sp-2) var(--sp-1); }
    .rt-composer textarea { min-block-size: 1lh; }
    .rt-composer textarea:placeholder-shown { white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  }
  @media (max-width: 1024px) and (pointer: coarse) { .rt-composer textarea { font-size: 16px; /* ui-guards: allow — 16px stops iOS zoom-on-focus */ } }
</style>
