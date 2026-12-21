<script lang="ts">
  // One approval in the "Needs you" stack: "<step> asks to go ahead", where
  // it lands and who sees it, Approve / Deny… in place. A provider or MCP
  // request is answered where it was raised; an engine gate (human_approval,
  // a publish gate) keeps RunSync's preview-then-approve flow.
  import ApprovalActions from '../../../lib/components/ApprovalActions.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import type { WorkflowRun } from '../../../lib/api/types';
  import type { RunSync } from '../runSync.svelte';
  import GateCard from './GateCard.svelte';
  import { answerRequest } from './runActions';
  import type { RunWait } from './runWaits';

  interface Props {
    run: WorkflowRun;
    wait: RunWait;
    sync: RunSync;
    aside?: string;
    onopenstep: (nodeId: string, tab?: string) => void;
  }
  let { run, wait, sync, aside = '', onopenstep }: Props = $props();

  const ref = $derived(wait.ref);
  const engineGate = $derived(!ref?.thread_id || !ref.request_id);
  let busy = $state<'approve' | 'deny' | null>(null);

  async function decide(approve: boolean, note?: string | null): Promise<void> {
    if (engineGate || !ref) {
      await sync.approveRun(approve, note);
      return;
    }
    busy = approve ? 'approve' : 'deny';
    try {
      await answerRequest(ref, approve, note);
    } finally {
      busy = null;
    }
  }

  // Where the gate's action lands and who sees it: a publish gate's own
  // target (from its preview, shown once loaded), else the run's subject.
  const dest = $derived.by((): { where: string; who: string } | null => {
    const p = engineGate && sync.approvalNeedsPreview ? sync.approvalPreview : null;
    if (p?.kind === 'rfc') return { where: `Confluence space ${p.request.space_key}`, who: `people with access to space ${p.request.space_key}` };
    if (p?.kind === 'jira') return { where: `Jira project ${p.request.project_key} (${p.request.issue_type})`, who: `people with access to project ${p.request.project_key}` };
    if (engineGate && sync.approvalNeedsPreview) return null;
    const s = run.overview?.subject;
    const where = s?.pr ? `${s.pr.repo} · PR #${s.pr.number}` : (s?.ticket?.key ?? s?.repo ?? null);
    return where ? { where, who: 'people with access to it' } : null;
  });
</script>

<GateCard kind="approval" icon="shield" title="{wait.name} asks to go ahead" {aside}>
  {#if dest}<p class="g-meta">Where: <strong dir="auto">{dest.where}</strong> · Who sees it: {dest.who}</p>{/if}
  {#if ref?.text}<p class="g-body" dir="auto">{ref.text}</p>{/if}
  {#if engineGate && sync.approvalNeedsPreview}
    {#if sync.approvalPreviewLoading || sync.approvalPreviewError}
      <LoadState what="the publication preview" variant="compact" loading={sync.approvalPreviewLoading} error={sync.approvalPreviewError} empty onretry={() => sync.retryApprovalPreview()} />
    {:else if sync.approvalPreview}
      <p class="g-body" dir="auto"><strong>{sync.approvalPreview.request.reviewed_content.title}</strong> — publish via {sync.approvalPreview.account_label}.</p>
    {/if}
  {/if}
  {#if wait.nodeId}{@const id = wait.nodeId}<button type="button" class="g-link" onclick={() => onopenstep(id, 'preview')}>Inspect full preview</button>{/if}
  <div class="g-actions">
    <ApprovalActions
      busy={busy ?? (engineGate && sync.approving ? sync.approvingKind : null)}
      disabled={engineGate && sync.approvalBlocked}
      disabledReason="Load and review the publication preview before approving."
      denyTarget="the run at {wait.name || 'this step'}"
      denyHint="Denying stops the run; nothing is posted."
      onapprove={() => decide(true)}
      ondeny={(reason) => decide(false, reason)}
    />
  </div>
</GateCard>
