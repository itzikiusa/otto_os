<script lang="ts">
  // Delivery, attachment staleness, mockup revision vs AC, pre-analysis access gaps,
  // estimate delta, and release-notes traceability panel:
  // OT-32.12, OT-32.13, OT-32.18, OT-32.23, OT-32.24.
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { plural } from '../../../lib/plural';
  import {
    checkSourceAccessGaps,
    compareMockupRevisionsWithCriteria,
    compareScopeEstimates,
    detectReplacedAttachments,
    linkReleaseNotesToOutcomes,
  } from './deliveryIntel';
  import type {
    AttachmentSnapshot,
    MockupRevisionSnapshot,
    ReplacedAttachmentsReport,
    SourceDocumentRef,
  } from './types';

  interface Props {
    storyKey: string;
    localDraftMd: string;
    baselineMd?: string;
    remoteFixtureMd?: string | null;
    latestAnalysisAt?: string | null;
    analyzedAttachments?: AttachmentSnapshot[];
    currentAttachments?: AttachmentSnapshot[];
    replacedAttachmentsOverride?: ReplacedAttachmentsReport | null;
    baseMockup?: MockupRevisionSnapshot | null;
    latestMockup?: MockupRevisionSnapshot | null;
    sourceRefs?: SourceDocumentRef[];
  }

  let {
    storyKey,
    localDraftMd,
    baselineMd = '',
    remoteFixtureMd = null,
    latestAnalysisAt = null,
    analyzedAttachments = [],
    currentAttachments = [],
    replacedAttachmentsOverride = null,
    baseMockup = null,
    latestMockup = null,
    sourceRefs = [],
  }: Props = $props();

  let expanded = $state(false);
  let releaseNotesDraft = $state('');

  const localAttachmentDrift = $derived(
    detectReplacedAttachments(latestAnalysisAt, analyzedAttachments, currentAttachments),
  );
  const attachmentDrift = $derived(replacedAttachmentsOverride ?? localAttachmentDrift);
  const mockupComparison = $derived(
    baseMockup && latestMockup
      ? compareMockupRevisionsWithCriteria(localDraftMd, baseMockup, latestMockup)
      : null,
  );
  const accessPreflight = $derived(checkSourceAccessGaps(sourceRefs));
  const estimateDelta = $derived(
    baselineMd ? compareScopeEstimates(baselineMd, localDraftMd) : null,
  );
  const releaseTrace = $derived(
    releaseNotesDraft.trim()
      ? linkReleaseNotesToOutcomes(releaseNotesDraft, storyKey, localDraftMd, remoteFixtureMd)
      : null,
  );
</script>

<section class="dl-panel" aria-label="Delivery and artifact readiness">
  <button
    type="button"
    class="dl-toggle"
    aria-expanded={expanded}
    onclick={() => (expanded = !expanded)}
  >
    <span class="dl-row">
      <Icon name={expanded ? 'chevronDown' : 'chevronRight'} size={14} />
      <span class="dl-title">Artifacts, estimates &amp; release traceability</span>
    </span>
    <span class="dl-row">
      {#if attachmentDrift.replaced_count > 0}
        <Badge tone="warn" label={plural(attachmentDrift.replaced_count, 'replaced file')} />
      {/if}
      {#if accessPreflight.gap_count > 0}
        <Badge tone="bad" label={plural(accessPreflight.gap_count, 'access gap')} />
      {/if}
      {#if estimateDelta && estimateDelta.delta !== 0}
        <Badge tone={estimateDelta.delta > 0 ? 'warn' : 'ok'} label={`${estimateDelta.delta > 0 ? '+' : ''}${estimateDelta.delta} ${estimateDelta.unit}`} />
      {/if}
    </span>
  </button>

  {#if expanded}
    <div class="dl-body">
      {#if attachmentDrift.analysis_stale}
        <div class="dl-block">
          <div class="dl-row">
            <span class="dl-label">Attachments changed since latest analysis</span>
            <Badge tone="warn" label={plural(attachmentDrift.replaced_count, 'replaced')} />
          </div>
          {#each attachmentDrift.items.filter((i) => i.status !== 'unchanged') as item (item.filename)}
            <div class="dl-item">
              <div class="dl-meta">{item.filename} · {item.status}</div>
              <p class="dl-copy">{item.detail}</p>
            </div>
          {/each}
        </div>
      {/if}

      {#if mockupComparison}
        <div class="dl-block">
          <div class="dl-row">
            <span class="dl-label">Mockup revision vs affected criteria ({mockupComparison.mockup_name})</span>
            <Badge tone="info" label={`${mockupComparison.base_revision} → ${mockupComparison.latest_revision}`} />
          </div>
          {#if mockupComparison.added_elements.length > 0}
            <p class="dl-meta">Added: {mockupComparison.added_elements.join(', ')}</p>
          {/if}
          {#each mockupComparison.affected_criteria as c (c.criterion_id)}
            <div class="dl-item">
              <div class="dl-meta">{c.criterion_id} · matched {c.matched_terms.join(', ')}</div>
              <p class="dl-copy">{c.criterion_text}</p>
            </div>
          {/each}
        </div>
      {/if}

      {#if accessPreflight.gap_count > 0}
        <div class="dl-block">
          <div class="dl-row">
            <span class="dl-label">Pre-analysis source access gaps</span>
            <Badge tone="bad" label={plural(accessPreflight.gap_count, 'gap')} />
          </div>
          {#each accessPreflight.gaps as g (`${g.kind}:${g.reference}`)}
            <div class="dl-item dl-bad">
              <div class="dl-meta">{g.kind} · {g.reference} · {g.status}</div>
              <p class="dl-copy">{g.reason} — {g.remediation}</p>
            </div>
          {/each}
        </div>
      {/if}

      {#if estimateDelta}
        <div class="dl-block">
          <div class="dl-row">
            <span class="dl-label">Scope estimate comparison</span>
            <Badge tone={estimateDelta.risk_level === 'high' ? 'warn' : 'neutral'} label={`${estimateDelta.baseline_estimate} → ${estimateDelta.revised_estimate} ${estimateDelta.unit}`} />
          </div>
          <p class="dl-copy">
            {estimateDelta.direction} by {estimateDelta.delta} {estimateDelta.unit} ({estimateDelta.delta_pct}%) · +{estimateDelta.added_requirements} / -{estimateDelta.removed_requirements} criteria
          </p>
        </div>
      {/if}

      <div class="dl-block">
        <span class="dl-label">Release notes ↔ delivered issue outcomes</span>
        <textarea
          class="input dl-notes"
          dir="auto"
          rows="3"
          aria-label="Draft release notes to trace against delivered outcomes"
          placeholder="- Paste release note bullets to trace back to delivered issue outcomes…"
          bind:value={releaseNotesDraft}
        ></textarea>
        {#if releaseTrace}
          <div class="dl-row">
            <Badge tone="ok" label={`${releaseTrace.links.length} delivered`} />
            {#if (releaseTrace.tentative_links?.length ?? 0) > 0}
              <Badge tone="warn" variant="outline" label={`${releaseTrace.tentative_links?.length ?? 0} tentative (unfinished)`} />
            {/if}
            <Badge tone="neutral" variant="outline" label={`${releaseTrace.delivered_outcome_coverage_pct}% outcome coverage`} />
            {#if releaseTrace.withdrawn_leaks.length > 0}
              <Badge tone="bad" label={plural(releaseTrace.withdrawn_leaks.length, 'withdrawn leak')} />
            {/if}
          </div>
          {#each releaseTrace.withdrawn_leaks as leak (leak)}
            <p class="dl-err">{leak}</p>
          {/each}
          {#each releaseTrace.links as link (`${link.outcome_id}:${link.release_note}`)}
            <div class="dl-item">
              <div class="dl-meta">{link.issue_key} · {link.outcome_id} · {link.match_reason}</div>
              <p class="dl-copy">{link.release_note}</p>
            </div>
          {/each}
          {#each releaseTrace.tentative_links ?? [] as link (`tentative:${link.outcome_id}:${link.release_note}`)}
            <div class="dl-item">
              <div class="dl-meta">Tentative · {link.issue_key} · {link.outcome_id} · {link.match_reason}</div>
              <p class="dl-copy">{link.release_note}</p>
            </div>
          {/each}
        {/if}
      </div>
    </div>
  {/if}
</section>

<style>
  .dl-panel {
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    margin-block: var(--sp-4);
  }
  .dl-toggle {
    width: 100%;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-4);
    padding-block: var(--sp-3);
    padding-inline: var(--sp-5);
    background: transparent;
    border: 0;
    color: var(--text);
    cursor: pointer;
    text-align: start;
    font-size: var(--fs-s);
  }
  .dl-toggle:hover {
    background: var(--hover);
  }
  .dl-row {
    display: flex;
    align-items: center;
    gap: var(--sp-3);
    flex-wrap: wrap;
  }
  .dl-title,
  .dl-label {
    font-weight: 500;
    font-size: var(--fs-s);
  }
  .dl-body {
    border-top: 1px solid var(--border);
    padding-block: var(--sp-4);
    padding-inline: var(--sp-5);
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
  }
  .dl-block {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
  }
  .dl-item {
    padding-inline-start: var(--sp-4);
    border-inline-start: 2px solid var(--border-strong);
  }
  .dl-bad {
    border-inline-start-color: var(--danger);
  }
  .dl-meta {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .dl-copy {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text);
  }
  .dl-err {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--danger);
  }
  .dl-notes {
    inline-size: 100%;
    resize: vertical;
  }
</style>
