<script lang="ts">
  // The merge dialog's revision-change notice (pr-merge-gate.ts / OT-13.27):
  // keeps an unreviewed base-branch update distinct from a push to the PR head,
  // lists changed integration results, and reports whether CI tested the
  // current (head + base) combination before the user confirms merge.
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { plural } from '../../lib/plural';
  import {
    unseenDetailText,
    unseenText,
    type RevisionChangeAssessment,
    type UnseenHead,
  } from './pr-merge-gate';
  import { loadUnpublishedNotes } from './prNoteAnchors';

  interface Props {
    unseen: UnseenHead;
    /** Full base-vs-head revision assessment (OT-13.27). Falls back to `unseen` when omitted. */
    assessment?: RevisionChangeAssessment | null;
    /** Explicit acknowledgement — bound by the merge dialog. */
    ack: boolean;
    disabled?: boolean;
    /** Close the dialog and re-read the PR + its diff. */
    onreload: () => void;
    /** Optional PR identity key (`repoId#prNumber`) to surface unpublished local notes. */
    prKey?: string;
    /** Optional explicit count of unpublished local notes needing re-anchoring. */
    unpublishedCount?: number;
  }
  let { unseen, assessment = null, ack = $bindable(), disabled = false, onreload, prKey, unpublishedCount }: Props = $props();

  const kind = $derived(assessment?.kind ?? (unseen.moved ? 'pr_head_pushed' : unseen.status === 'unread' ? 'unread' : 'unchanged'));
  const isBaseOnly = $derived(kind === 'base_branch_advanced');
  const isBoth = $derived(kind === 'both_advanced');
  const headline = $derived(assessment ? assessment.headline : unseenText(unseen));
  const detail = $derived(assessment ? assessment.detail : unseenDetailText(unseen));
  const requiresAck = $derived(assessment ? assessment.requiresAck : unseen.moved);
  const ackText = $derived(assessment?.ackLabel || 'Merge including changes I have not reviewed');
  const localDraftCount = $derived(unpublishedCount ?? (prKey ? loadUnpublishedNotes(prKey).length : 0));
  const ciTone = $derived<'ok' | 'warn' | 'bad' | 'neutral'>(
    assessment?.ciCoverage === 'current_combination'
      ? 'ok'
      : assessment?.ciCoverage === 'head_only_stale_base' || assessment?.ciCoverage === 'stale_head'
        ? 'warn'
        : 'neutral',
  );
  const calmBase = $derived(isBaseOnly && !requiresAck);
</script>

<div
  class="unseen"
  class:base-calm={calmBase}
  role="group"
  aria-label={isBaseOnly ? 'Target branch updated' : 'Unreviewed changes'}
  data-testid="pr-merge-unseen"
  data-change-kind={kind}
  data-ci-coverage={assessment?.ciCoverage ?? ''}
  data-count-state={unseen.count === null ? 'unknown' : 'verified'}
  data-count-reason={unseen.countReason ?? ''}
  data-reviewed-head={unseen.reviewedHead ?? ''}
  data-live-head={unseen.liveHead ?? ''}
  data-reviewed-base={assessment?.reviewedBase ?? ''}
  data-live-base={assessment?.liveBase ?? ''}
  use:announceShown={{ text: headline }}
>
  <div class="unseen-head">
    <Icon name={calmBase ? 'info' : 'warning'} size={14} />
    <span class="unseen-title">{headline}</span>
    {#if isBaseOnly}
      <Badge tone="info" label="PR head unchanged" />
    {:else if isBoth}
      <Badge tone="warn" label="Head + base moved" />
    {/if}
    {#if !isBaseOnly && unseen.reviewedHead && unseen.liveHead}
      <span class="unseen-revs mono" dir="ltr" title="Reviewed head {unseen.reviewedHead} → live head {unseen.liveHead}">
        {unseen.reviewedHead.slice(0, 7)} → {unseen.liveHead.slice(0, 7)}
      </span>
    {:else if assessment?.reviewedBase && assessment?.liveBase}
      <span class="unseen-revs mono" dir="ltr" title="Reviewed {assessment.targetBranch} {assessment.reviewedBase} → live {assessment.liveBase}">
        {assessment.targetBranch}: {assessment.reviewedBase.slice(0, 7)} → {assessment.liveBase.slice(0, 7)}
      </span>
    {/if}
  </div>
  <p class="unseen-text">{detail}</p>

  {#if assessment && (isBaseOnly || isBoth)}
    <div class="unseen-meta" data-testid="pr-merge-integration-meta">
      <div class="unseen-ci-row">
        <Badge tone={ciTone} label={assessment.ciCoverageLabel} />
        {#if isBoth && assessment.reviewedBase && assessment.liveBase}
          <span class="mono dim" dir="ltr">
            {assessment.targetBranch} {assessment.reviewedBase.slice(0, 7)} → {assessment.liveBase.slice(0, 7)}
          </span>
        {/if}
      </div>
      <p class="unseen-ci-detail">{assessment.ciCoverageDetail}</p>
      {#if assessment.integration.summary.length > 0}
        <ul class="unseen-deltas" aria-label="Changed integration results">
          {#each assessment.integration.summary as line (line)}
            <li>{line}</li>
          {/each}
        </ul>
      {/if}
    </div>
  {/if}

  {#if !isBaseOnly && localDraftCount > 0}
    <p class="unseen-drafts" data-testid="pr-merge-unseen-drafts">
      {plural(localDraftCount, 'unpublished local note')} anchored to the earlier revision will stay local until you reload and re-anchor {localDraftCount === 1 ? 'it' : 'them'}.
    </p>
  {/if}
  <div class="unseen-actions">
    <button class="btn small unseen-reload" {disabled} onclick={onreload} title="Close this dialog and load the latest diff">
      <Icon name="refresh" size={12} /> {isBaseOnly ? 'Reload PR & diff' : 'Reload the diff'}
    </button>
  </div>
  {#if requiresAck}
    <label class="unseen-ack">
      <input type="checkbox" bind:checked={ack} {disabled} />
      <span>{ackText}</span>
    </label>
  {/if}
</div>

<style>
  .unseen {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 10px 12px;
    border-radius: var(--radius-m);
    border: 1px solid color-mix(in srgb, var(--warning) 45%, var(--border));
    background: var(--warning-soft);
    font-size: var(--fs-s);
  }
  .unseen.base-calm {
    border-color: color-mix(in srgb, var(--info) 45%, var(--border));
    background: var(--info-soft);
  }
  .unseen-head {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
    color: var(--warning);
  }
  .unseen.base-calm .unseen-head {
    color: var(--info);
  }
  .unseen-title {
    font-weight: 600;
    color: var(--text);
  }
  .unseen-revs {
    margin-inline-start: auto;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .unseen-text {
    margin: 0;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    line-height: 1.45;
  }
  .unseen-meta {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 6px 8px;
    border-radius: var(--radius-s);
    border: 1px solid var(--border);
    background: var(--surface);
  }
  .unseen-ci-row {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
    font-size: var(--fs-xs);
  }
  .unseen-ci-detail {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    line-height: 1.45;
  }
  .unseen-deltas {
    margin: 2px 0 0;
    padding-inline-start: 16px;
    font-size: var(--fs-xs);
    color: var(--text);
    line-height: 1.45;
  }
  .unseen-drafts {
    margin: 0;
    padding: 4px 8px;
    border-radius: var(--radius-s);
    background: var(--surface);
    border: 1px solid var(--border);
    color: var(--text);
    font-size: var(--fs-xs);
    line-height: 1.45;
  }
  .unseen-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  .unseen-ack {
    display: flex;
    align-items: center;
    gap: 8px;
    cursor: pointer;
  }
  .unseen-ack input {
    accent-color: var(--accent);
    flex: none;
  }
  .dim {
    color: var(--text-dim);
  }
  .mono {
    font-family: var(--font-mono);
  }
  @media (max-width: 1024px) {
    .unseen-reload {
      height: 34px;
    }
    .unseen-ack input {
      width: 18px;
      height: 18px;
    }
  }
</style>
