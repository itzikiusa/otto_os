<script lang="ts">
  // A pending approval. Its live controls live ONCE, in the attention dock
  // above the composer (`docked`: what it wants to run / change, its reason,
  // the decision buttons, with keyboard hints on desktop). In the timeline it
  // is one quiet line, "Waiting for your approval · <command>", that brings
  // that request up in the dock and focuses it.
  // Ported from T3 Code (MIT, Copyright (c) 2026 T3 Tools Inc.):
  // apps/web/src/components/chat/TimelinePendingApprovalRow.tsx and
  // ComposerPendingApprovalActions.tsx (accept / decline as buttons, every
  // other offered decision under "More"). `inline`: folded into the tool's
  // own row (TimelineWorkEntryRow), which already says what it runs.
  import { announceShown } from '../../../lib/announce.svelte';
  import { copyWithToast } from '../../../lib/clipboard';
  import Icon from '../../../lib/components/Icon.svelte';
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import MobileApprovalCard from '../../../lib/phone/MobileApprovalCard.svelte';
  import type { MachineIdentity } from '../../../lib/remoteComputer';
  import type { ApprovalDecision, ApprovalOption, RequestKind } from '../../../lib/api/types';
  import { keyHint } from './attentionDock';
  import { approvalButtons, approvalWord } from './approvalOptions';
  import { mobileApprovalDecision } from './runtimePhoneHandoff';
  import { isMcpAsk } from './mcpAsks';
  import type { PendingApproval } from './timeline';

  interface Props {
    approval: PendingApproval;
    onrespond?: (requestId: string, decision: ApprovalDecision) => Promise<void>;
    inline?: boolean;
    /** In the attention dock: the live controls. Otherwise the timeline's marker. */
    docked?: boolean;
    /** Show the ⌘↵ / ⌘⌫ hints (desktop; the dock decides). */
    hints?: boolean;
    mac?: boolean;
    /** Narrow/coarse viewport or active phone handoff: mount MobileApprovalCard (OT-36). */
    mobileCard?: boolean;
    machine?: MachineIdentity | null;
    idempotencyKey?: string;
    draft?: string;
    draftSaving?: boolean;
    draftNotice?: string | null;
    divergentDraftNotice?: string | null;
    reconnectEpoch?: number;
    onSaveDraft?: (note: string) => void;
    onMobileApprove?: (payload: { idempotencyKey: string; note: string; decision?: string }) => Promise<void>;
    onMobileDeny?: () => Promise<void>;
  }
  let {
    approval, onrespond, inline = false, docked = false, hints = false, mac = true,
    mobileCard = false, machine = null, idempotencyKey = '', draft = $bindable<string | undefined>(),
    draftSaving = false, draftNotice = null, divergentDraftNotice = null, reconnectEpoch = 0,
    onSaveDraft, onMobileApprove, onMobileDeny,
  }: Props = $props();

  const LABELS: Record<RequestKind, string> = {
    command: 'Command approval',
    file_change: 'File change approval',
    file_read: 'File read approval',
    permission: 'Permission approval',
    question: 'Question',
    mcp_elicitation: 'App access approval',
  };
  const DEFAULT_OPTIONS: ApprovalOption[] = [
    { decision: 'decline', label: 'Deny' },
    { decision: 'accept', label: 'Allow once' },
  ];
  const word = (o: ApprovalOption): string => {
    if (o.decision === 'accept_for_session') return 'Allow for this thread';
    if (o.decision === 'accept_always' && isMcpAsk(approval.requestId)) return 'Always allow in workspace';
    return approvalWord(o);
  };

  let responding = $state(false);
  const options = $derived(approval.options.length > 0 ? approval.options : DEFAULT_OPTIONS);
  /** The same buttons everywhere (approvalOptions.ts); the rest under More. */
  const buttons = $derived(approvalButtons(options));
  const primary = $derived(buttons.primary);
  const more = $derived(buttons.more);
  // No provider decision may escape the hold via the desktop More menu.
  const holdOptions = $derived([...primary, ...more]
    .filter(o => mobileApprovalDecision(options, o.decision) !== null)
    .map(o => ({ decision: o.decision, label: o.decision === 'accept' ? 'Approve' : word(o) })));
  const canDeny = $derived(options.some(o => o.decision === 'decline'));
  const resolvedIdempotencyKey = $derived(idempotencyKey || approval.requestId);

  /** Also the dock's keyboard answer (one request in flight at a time). */
  export async function respond(decision: ApprovalDecision): Promise<void> {
    if (mobileCard || responding || !approval.canRespond || !onrespond) return;
    responding = true;
    try {
      await onrespond(approval.requestId, decision);
    } finally {
      responding = false;
    }
  }

  async function handleMobileApprove(payload: { idempotencyKey: string; note: string; decision?: string }): Promise<void> {
    const decision = mobileApprovalDecision(options, payload.decision);
    if (!decision || responding || draftSaving || !approval.canRespond) return;
    responding = true;
    try {
      if (onMobileApprove) {
        await onMobileApprove(payload);
      } else {
        await onrespond?.(approval.requestId, decision);
      }
    } finally {
      responding = false;
    }
  }

  async function handleMobileDeny(): Promise<void> {
    if (!canDeny || responding || draftSaving || !approval.canRespond) return;
    responding = true;
    try {
      if (onMobileDeny) {
        await onMobileDeny();
      } else {
        await onrespond?.(approval.requestId, 'decline');
      }
    } finally {
      responding = false;
    }
  }

  function openMore(e: MouseEvent): void {
    ctxMenu.show(
      e,
      more.map((o) => ({ label: word(o), title: o.label, action: () => void respond(o.decision) })),
    );
  }

  /** "Answer": bring this request up in the dock (RuntimeAttentionDock listens on its thread). */
  function pick(e: MouseEvent): void {
    e.currentTarget?.dispatchEvent(new CustomEvent('rt-attention-pick', { detail: approval.requestId, bubbles: true }));
  }
</script>

{#if docked && mobileCard && approval.canRespond}
  <div class="ra ra-docked ra-mobile-wrap" role="group" aria-label={LABELS[approval.kind]} data-testid="runtime-approval-dock-{approval.requestId}">
    {#if machine && holdOptions.length}
    <MobileApprovalCard
      title={LABELS[approval.kind]}
      prompt={approval.reason || 'Review the excerpt below and press and hold to approve.'}
      diff={approval.prompt ?? ''}
      {machine}
      approveOptions={holdOptions}
      idempotencyKey={resolvedIdempotencyKey}
      bind:draft
      disabled={responding || draftSaving}
      {reconnectEpoch}
      {divergentDraftNotice}
      {onSaveDraft}
      onapprove={(payload) => void handleMobileApprove(payload)}
      ondeny={canDeny ? () => void handleMobileDeny() : undefined}
    />
    {:else if machine && canDeny}
      <button type="button" class="btn danger" disabled={responding || draftSaving} onclick={() => void handleMobileDeny()}>Deny</button>
    {/if}
    {#if draftSaving || draftNotice}
      <div class="ra-mobile-foot">
        {#if draftSaving}
          <span class="ra-draft-status" use:announceShown={'Saving draft…'}>Saving draft…</span>
        {:else if draftNotice}
          <span class="ra-draft-status" use:announceShown={draftNotice}>{draftNotice}</span>
        {/if}
      </div>
    {/if}
  </div>
{:else if docked}
  <div class="ra ra-docked" role="group" aria-label={LABELS[approval.kind]} data-testid="runtime-approval-dock-{approval.requestId}">
    {#if approval.folded}
      {#if approval.reason}<p class="ra-reason" dir="auto">{approval.reason}</p>{/if}
      {#if approval.prompt}
        <details class="ra-more">
          <summary>Details</summary>
          <div class="ra-detail-wrap">
            <code class="ra-detail" dir="auto">{approval.prompt}</code>
            <button type="button" class="icon-btn ra-copy" aria-label="Copy command" title="Copy command" onclick={() => void copyWithToast(approval.prompt ?? '', 'Copied command')}>
              <Icon name="copy" size={12} />
            </button>
          </div>
        </details>
      {/if}
    {:else}
      {#if approval.prompt}
        <div class="ra-detail-wrap">
          <code class="ra-detail" dir="auto" title={approval.prompt}>{approval.prompt}</code>
          <button type="button" class="icon-btn ra-copy" aria-label="Copy command" title="Copy command" onclick={() => void copyWithToast(approval.prompt ?? '', 'Copied command')}>
            <Icon name="copy" size={12} />
          </button>
        </div>
      {/if}
      {#if approval.reason}<p class="ra-reason" dir="auto">{approval.reason}</p>{/if}
    {/if}
    <div class="ra-actions">
      {#if approval.canRespond}
        {#each primary as o (o.decision)}
          <button
            type="button"
            class="btn small ra-btn"
            class:primary={o.decision === 'accept'}
            disabled={responding}
            data-testid="runtime-dock-{o.decision}"
            aria-label={word(o)}
            title={o.label !== word(o) ? o.label : undefined}
            aria-keyshortcuts={hints && (o.decision === 'accept' || o.decision === 'decline') ? (o.decision === 'accept' ? 'Meta+Enter' : 'Meta+Backspace') : undefined}
            onclick={() => void respond(o.decision)}
          >
            {word(o)}{#if hints && (o.decision === 'accept' || o.decision === 'decline')}<kbd class="ra-kbd">{keyHint(o.decision === 'accept' ? 'accept' : 'decline', mac)}</kbd>{/if}
          </button>
        {/each}
        {#if more.length > 0}
          <button
            type="button"
            class="btn small ra-btn"
            aria-haspopup="menu"
            aria-label="More approval options"
            title="More approval options"
            disabled={responding}
            onclick={openMore}
          >
            More
          </button>
        {/if}
      {:else}
        <span class="ra-wait">{isMcpAsk(approval.requestId) ? 'An authorized reviewer must decide this request.' : 'The agent process is gone. Stop the turn to continue.'}</span>
      {/if}
    </div>
  </div>
{:else}
  <!-- The timeline's record: one quiet line; the dock above the composer is the one place to answer. -->
  <div class="ra-line" class:inline role="group" aria-label={LABELS[approval.kind]} data-testid="runtime-approval-{approval.requestId}">
    {#if approval.canRespond}
      <button type="button" class="ra-pick" title="Answer it above the composer" data-testid="runtime-approval-answer" onclick={pick}>
        <Icon name="shield" size={12} />
        <span class="ra-wait">Waiting for your approval</span>
        {#if !inline && approval.prompt}<span class="ra-what ellipsis" dir="auto">· {approval.prompt}</span>{/if}
      </button>
    {:else}
      <span class="ra-wait">{isMcpAsk(approval.requestId) ? 'An authorized reviewer must decide this request.' : 'The agent process is gone. Stop the turn to continue.'}</span>
    {/if}
  </div>
{/if}

<style>
  .ra {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin-block: 4px;
    padding: 8px 10px;
    border: 1px solid color-mix(in srgb, var(--warning) 40%, var(--border));
    border-radius: var(--radius-m);
    background: var(--warning-soft);
    font-size: var(--fs-s);
  }
  .ra-docked {
    flex: 0 1 auto;
    min-block-size: 0;
    margin: 0;
    padding: 0;
    border: 0;
    background: transparent;
  }
  .ra-docked :is(.ra-reason, .ra-actions) {
    padding-inline-start: 0;
  }
  .ra-docked .ra-reason {
    flex: 0 1 auto;
    min-block-size: 0;
    overflow-y: auto;
  }
  .ra-docked .ra-actions {
    flex: none;
  }
  .ra-mobile-wrap {
    flex: none;
    gap: var(--sp-2);
  }
  .ra-mobile-foot {
    position: sticky;
    inset-block-end: 0;
    padding-block: var(--sp-1);
    overflow-wrap: anywhere;
    background: var(--surface);
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-2);
    flex-wrap: wrap;
  }
  .ra-draft-status {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .ra-detail-wrap {
    display: flex;
    align-items: flex-start;
    gap: 6px;
    min-inline-size: 0;
    min-block-size: 24px;
  }
  .ra-copy {
    flex: none;
    opacity: 0.75;
  }
  .ra-copy:hover {
    opacity: 1;
  }
  .ra-detail {
    flex: 1;
    min-width: 0;
    max-block-size: 160px;
    overflow: auto;
    color: var(--text);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    line-height: 1.5;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .ra-docked .ra-detail {
    /* Keep flex: 1 so even a long command wraps beside its copy button. */
    align-self: stretch;
    max-block-size: calc(1.5em * 8);
  }
  /* Phone: approving is the thread's main action — full 44 px tap targets. */
  @media (pointer: coarse) {
    .ra-detail-wrap { min-block-size: var(--hit-min); }
    .ra-copy {
      min-block-size: var(--hit-min);
      min-inline-size: var(--hit-min);
    }
    .ra-btn {
      min-block-size: calc(var(--hit-min) + 8px);
      padding-inline: 14px;
    }
  }
  .ra-more summary {
    cursor: pointer;
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .ra-more[open] .ra-detail {
    display: block;
    max-block-size: 160px;
    margin-block-start: var(--sp-1);
  }
  .ra-reason {
    margin: 0;
    padding-inline-start: 20px;
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }
  .ra-actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    padding-inline-start: 20px;
  }
  .ra-docked .ra-actions {
    justify-content: flex-end;
  }
  .ra-wait {
    margin-inline-end: 4px;
    color: var(--warning);
    font-size: var(--fs-xs);
  }
  .ra-line {
    display: flex;
    min-inline-size: 0;
    margin-block: 2px;
  }
  .ra-line.inline {
    margin-inline-start: 22px;
  }
  .ra-pick {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    min-inline-size: 0;
    max-inline-size: 100%;
    padding: 2px 6px;
    border: 0;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--warning);
    font: inherit;
    font-size: var(--fs-s);
    cursor: pointer;
  }
  .ra-pick:hover {
    background: var(--hover);
  }
  .ra-pick:focus {
    background: var(--warning-soft);
  }
  .ra-pick:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .ra-what {
    min-inline-size: 0;
    color: var(--text-dim);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
  }
  @media (pointer: coarse) {
    .ra-pick {
      min-block-size: 44px;
    }
  }
  .ra-kbd {
    margin-inline-start: 6px;
    font: inherit;
    font-size: var(--fs-xs);
    opacity: 0.7;
  }
  @media (pointer: coarse), (max-width: 640px) {
    .ra-docked .ra-actions { gap: 8px; }
    .ra-docked .ra-btn { min-inline-size: 44px; min-block-size: 44px; height: auto; }
  }
  @media (hover: none), (pointer: coarse), (max-width: 640px) {
    .ra-kbd {
      display: none;
    }
  }
</style>
