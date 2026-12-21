<script lang="ts">
  // Extracted dock banner stack for RuntimeThread.svelte so RuntimeThread stays
  // well below the 800 LOC guard while preserving identical banner order and actions.
  import type { ComponentProps } from 'svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import type { PlanArtifact, ProviderTurn } from '../../../lib/api/types';
  import type { RuntimeProjection } from './projection';
  import type { AgentTask } from './agentTasks';
  import type { ComposerFile } from './runtimeComposer';
  import type { QueuedExecutionSettings } from './runtimeThreads.svelte';
  import type { SendFailureKind, SendReconcileState } from '../../../lib/threadDelivery';
  import type { SteeringConflictAnalysis } from './steeringConflict';
  import type { AttachmentReplacementPlan } from './attachmentAudit';
  import type { PlanStepSupersession } from './planSupersession';
  import type { FailureView } from './turnFailure';
  import type { TurnOutcome } from './timeline';
  import type { RuntimeComposerDraft } from '../../../lib/stores/runtimeDrafts.svelte';
  import type { BannerBlock } from './banners';
  import RuntimeBannerStack from './RuntimeBannerStack.svelte';
  import RuntimeFreshStop from './RuntimeFreshStop.svelte';
  import RuntimeNextLine from './RuntimeNextLine.svelte';
  import RuntimePlan from './RuntimePlan.svelte';
  import RuntimeQueueBar from './RuntimeQueueBar.svelte';
  import RuntimeSendError from './RuntimeSendError.svelte';
  import RuntimeUiControl from './RuntimeUiControl.svelte';

  interface Props {
    sessionId: string;
    provider: string;
    agentName: string;
    banners: BannerBlock[];
    projection: RuntimeProjection | null | undefined;
    draft: RuntimeComposerDraft;
    plan: PlanArtifact | null;
    turn: ProviderTurn | null;
    failure: FailureView | null;
    outcome: TurnOutcome | null;
    sessionError: string | null;
    failedSend: { outcome: SendFailureKind; reconciled: SendReconcileState } | null;
    steeringConflict?: SteeringConflictAnalysis | null;
    supersededByStep?: ReadonlyMap<string, PlanStepSupersession>;
    onjumpsupersession?: (s: PlanStepSupersession) => void;
    replacementPlan?: AttachmentReplacementPlan | null;
    onreplaceattachment?: (originalId: string, file: File) => void;
    onremoveattachment?: (originalId: string) => void;
    onresendplan?: () => void;
    background: AgentTask[];
    freshStopBg: string;
    running: boolean;
    canSteer: boolean;
    closed: boolean;
    dormant: boolean;
    isFlowRoot: boolean;
    failedQuiet: boolean;
    waiting: boolean;
    switchInfo: { parent: string; accountLabel: string | null } | null;
    runtimeQuestions: ComponentProps<typeof LazyMount>['lazy'];
    onrecover?: () => void;
    onreconcile?: () => void;
    onretry?: () => void;
    onstopfresh: () => void;
    onfocuscomposer: () => void;
    onshowtasks?: () => void;
    onreopen: () => void;
    oneditqueued: (text: string, atts: ComposerFile[], editedSessionId: string, settings?: QueuedExecutionSettings) => void;
    oncancelnext: (key: string) => void;
  }

  let {
    sessionId, provider, agentName, banners, projection, draft, plan, turn, failure, outcome,
    sessionError, failedSend, steeringConflict = null, supersededByStep, onjumpsupersession,
    replacementPlan = null, onreplaceattachment, onremoveattachment, onresendplan,
    background, freshStopBg, running, canSteer, closed, dormant,
    isFlowRoot, failedQuiet, waiting, switchInfo, runtimeQuestions, onrecover, onreconcile,
    onretry, onstopfresh, onfocuscomposer, onshowtasks, onreopen, oneditqueued, oncancelnext,
  }: Props = $props();
</script>

<RuntimeBannerStack
  blocks={banners}
  limit={failure?.cause === 'usage_limit'
    ? {
        sessionId,
        provider,
        detail: failure.detail,
        completedAt: turn?.completed_at,
        draft,
        onfocus: onfocuscomposer,
        retryText: outcome?.retryText ?? '',
        retryPlan: turn?.input?.plan,
        retryAttachments: outcome?.retryAttachments,
      }
    : null}
>
  {#snippet block(key: string)}
    {#if key === 'error' && sessionError}
      <RuntimeSendError
        message={sessionError}
        agent={agentName}
        outcome={failedSend?.outcome ?? 'refused'}
        checking={failedSend?.reconciled === 'checking'}
        {replacementPlan}
        {onreplaceattachment}
        {onremoveattachment}
        {onresendplan}
        {onrecover}
        {onreconcile}
        {onretry}
      />
      <RuntimeFreshStop
        show={draft.freshContext && background.some((b) => b.stopId) && freshStopBg === ''}
        count={background.length}
        onstop={onstopfresh}
      />
    {:else if key === 'ui'}
      <RuntimeUiControl {sessionId} />
    {:else if key === 'steering-conflict' && steeringConflict?.hasConflict && steeringConflict.summary}
      <div
        class="rt-steer-conflict"
        role="alert"
        data-testid="runtime-steering-conflict"
        use:announceShown={{ text: steeringConflict.summary, assertive: false }}
      >
        <Icon name="warning" size={13} />
        <span class="ellipsis" dir="auto">{steeringConflict.summary}</span>
      </div>
    {:else if key === 'questions' && projection}
      <LazyMount
        lazy={runtimeQuestions}
        what="the questions"
        variant="compact"
        props={{ requests: projection.requests, sessionId, agent: agentName, onanswered: onfocuscomposer }}
      />
    {:else if key === 'plan' && plan}
      <RuntimePlan {plan} {supersededByStep} {onjumpsupersession} />
    {:else if key === 'queue'}
      <RuntimeQueueBar
        {sessionId}
        {background}
        {onshowtasks}
        queued={projection?.queued ?? []}
        {running}
        {canSteer}
        {closed}
        dormant={dormant && !isFlowRoot && !failedQuiet}
        reopening={draft.reopening}
        steeringDraft={draft.text}
        hideSteeringConflict={true}
        {onreopen}
        {waiting}
        onedit={oneditqueued}
      />
    {:else if (key === 'switch' && switchInfo) || key === 'fresh'}
      <RuntimeNextLine
        provider={key === 'switch' ? switchInfo!.parent : null}
        accountLabel={key === 'switch' ? switchInfo!.accountLabel : null}
        oncancel={() => oncancelnext(key)}
      />
    {/if}
  {/snippet}
</RuntimeBannerStack>

<style>
  .rt-steer-conflict {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 6px 10px;
    border: 1px solid var(--warning);
    border-radius: var(--radius-m);
    background: var(--warning-soft);
    color: var(--warning);
    font-size: var(--fs-s);
    min-inline-size: 0;
  }
</style>
