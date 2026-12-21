<script lang="ts">
  // Extracted composer shell styles & footer controls for RuntimeThread.svelte
  // so RuntimeThread stays strictly under 800 LOC.
  import type { Snippet } from 'svelte';
  import type { RuntimeAccessMode, RuntimeSession } from '../../../lib/api/types';
  import type { RuntimeComposerDraft } from '../../../lib/stores/runtimeDrafts.svelte';
  import type { MenuItem } from '../../../lib/contextmenu.svelte';
  import type { TakesCaps } from './attachmentSupport';
  import RuntimeAccessChip from './RuntimeAccessChip.svelte';
  import RuntimeAskAgent from './RuntimeAskAgent.svelte';
  import RuntimeComposerActions from './RuntimeComposerActions.svelte';
  import RuntimeComposerPlus from './RuntimeComposerPlus.svelte';
  import RuntimeDraftStatus from './RuntimeDraftStatus.svelte';
  import RuntimeModelControl from './RuntimeModelControl.svelte';
  import RuntimePlanToggle from './RuntimePlanToggle.svelte';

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
    blocked: string | null;
    waiting: boolean;
    accessMode: RuntimeAccessMode;
    defaultAccess: RuntimeAccessMode;
    accessModeOverride: RuntimeAccessMode | null;
    caps: TakesCaps;
    action: 'send' | 'queue' | 'steer' | 'stop';
    hasQueued?: boolean;
    queueIndependent?: boolean;
    onToggleIndependent?: () => void;
    composerFootLeadSlot?: Snippet<[{ focusComposer: () => void }]>;
    contextItems?: (focusComposer: () => void) => MenuItem[];
    testIds?: { attach?: string; model?: string; stop?: string; send?: string };
    onrecover?: () => void;
    oncontext?: () => void;
    onfiles: (files: FileList | File[]) => void;
    onemoji: () => void;
    onmention: () => void;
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
    canSendOrQueue, planOn, delegating, switchArmed, blocked, waiting, accessMode,
    defaultAccess, accessModeOverride, caps, action,
    hasQueued = false, queueIndependent = false, onToggleIndependent,
    composerFootLeadSlot, contextItems,
    testIds, onrecover, oncontext, onfiles, onemoji, onmention, onplan, onaccess,
    onfocuscomposer, oncompact, onstop, onsend, onalt,
  }: Props = $props();

  let plus = $state<ReturnType<typeof RuntimeComposerPlus>>();
  let modelControl = $state<ReturnType<typeof RuntimeModelControl>>();
  export function chooseAccess(): void { plus?.chooseAccess(); }
  export function command(intent: Parameters<NonNullable<ReturnType<typeof RuntimeModelControl>>['command']>[0]): Promise<void> | void {
    return modelControl?.command(intent);
  }
</script>

<div class="rt-foot">
  {#if composerFootLeadSlot}{@render composerFootLeadSlot({ focusComposer: onfocuscomposer })}{/if}
  <RuntimeComposerPlus
    bind:this={plus}
    {onrecover}
    extraItems={contextItems ? () => contextItems?.(onfocuscomposer) ?? [] : undefined}
    {oncontext}
    {canImages}
    {canFiles}
    canPlan={!!caps.plan && !!session && !agentChat && !delegating}
    {planOn}
    access={canPickAccess ? accessMode : null}
    agent={nextAgent}
    cwd={effectiveCwd ?? 'this folder'}
    disabled={draft.reopening || closed}
    attachTestId={testIds?.attach ?? 'runtime-attach'}
    {onfiles}
    {onemoji}
    {onmention}
    {onplan}
    {onaccess}
  />
  {#if !agentChat}<RuntimeAskAgent part="button" {sessionId} {provider} access={accessMode} disabled={closed || !session} />{/if}
  <RuntimeDraftStatus {draft} onrefocus={onfocuscomposer} />
  {#if planOn && caps.plan}<RuntimePlanToggle id={ownerId} on={planOn} disabled={closed || !session} />{/if}
  {#if hasQueued && !closed && !agentChat && onToggleIndependent}
    <button
      type="button"
      class="rt-indep"
      class:active={queueIndependent}
      aria-pressed={queueIndependent}
      title={queueIndependent
        ? 'Independent queue enabled — sends without waiting on prior queued prompts'
        : 'Queue independently — do not depend on prior queued prompts'}
      data-testid="runtime-queue-independent"
      onclick={onToggleIndependent}
    >
      {queueIndependent ? 'Independent · on' : 'Independent'}
    </button>
  {/if}
  {#if !agentChat && (session?.meta?.read_only || accessModeOverride || accessMode !== defaultAccess || accessMode === 'full-access')}
    <RuntimeAccessChip
      readOnly={!!session?.meta?.read_only}
      mode={accessMode}
      agent={nextAgent}
      cwd={effectiveCwd ?? 'this folder'}
      disabled={closed || !session || !canPickAccess}
      onpick={onaccess}
    />
  {/if}
  <span class="rt-grow"></span>
  {#if !agentChat}
    <RuntimeModelControl
      bind:this={modelControl}
      {provider}
      {session}
      {ownerId}
      efforts={caps.efforts ?? []}
      disabled={closed || !session}
      testId={testIds?.model ?? 'runtime-model'}
      {oncompact}
    />
  {/if}
  <RuntimeComposerActions
    action={canSendOrQueue && (draft.freshContext || switchArmed) ? 'send' : action}
    pending={draft.sending}
    {canSteer}
    agent={agentName}
    {running}
    sendDisabled={!!blocked || !draft.recovered || draft.reopening || draft.sending || !!draft.pendingAttachments || !!draft.restoringTurn || !canSendOrQueue}
    stopping={draft.stopping}
    {waiting}
    stopTestId={testIds?.stop ?? 'runtime-stop'}
    sendTestId={testIds?.send ?? 'runtime-send'}
    {onstop}
    {onsend}
    {onalt}
  />
</div>

<style>
  .rt-foot { display: flex; align-items: center; gap: var(--sp-2); min-inline-size: 0; margin-inline-start: calc(-1 * var(--sp-2)); }
  .rt-grow { flex: 1; min-inline-size: 0; }
  .rt-indep {
    display: inline-flex;
    align-items: center;
    padding: 2px 8px;
    border: 1px solid var(--border-strong);
    border-radius: 999px;
    background: transparent;
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-xs);
    font-weight: 500;
    cursor: pointer;
    flex-shrink: 0;
  }
  .rt-indep:hover { background: var(--hover); color: var(--text); }
  .rt-indep.active {
    border-color: var(--accent-line-strong);
    background: var(--accent-soft);
    color: var(--accent-text);
  }
  .rt-indep:focus-visible { outline: 2px solid var(--accent-text); outline-offset: 1px; }
  @container (max-inline-size: 380px) {
    .rt-foot { flex-wrap: wrap; gap: 4px 2px; }
    .rt-foot > :global(.rt-send:last-child) { margin-inline-start: auto; }
  }
</style>
