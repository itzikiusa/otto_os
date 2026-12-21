<script lang="ts">
  import type { Finding, FindingDetail, FindingEvent } from '../../lib/api/types';
  import { sentenceCase as statusLabel } from '../../lib/labels';
  import { plural } from '../../lib/plural';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { fromApiFinding } from './reviewFindingsModel';
  import {
    extractSourceCitationsFromFinding,
    validateSourceCitations,
    type FindingCitationAudit,
  } from './reviewScopeHygiene';
  import { extractBeforeAfterFromEvents } from './reviewFixEvidence';

  interface Props {
    f: Finding;
    detail?: FindingDetail;
    loading: boolean;
    error: boolean;
    reviewedRevision: string;
    reviewedBaseRevision: string | null;
    sourceBranch: string | null;
    fileLineBounds: Readonly<Record<string, number | null>>;
    baseFileLineBounds?: Readonly<Record<string, number | null>>;
    onretry: () => void;
  }
  let {
    f, detail, loading, error, reviewedRevision, reviewedBaseRevision, sourceBranch,
    fileLineBounds, baseFileLineBounds = {}, onretry,
  }: Props = $props();

  /** Validate source citations in a finding's evidence against the reviewed
   *  base & head revisions using actual per-revision file line counts (or
   *  unknown `null` bounds — never capped at diff hunk line — OT-15.20). */
  function auditFindingCitations(f: Finding): FindingCitationAudit | null {
    if (!f.evidence?.trim()) return null;
    const anchored = fromApiFinding(f, {
      revision: reviewedRevision,
      baseRevision: reviewedBaseRevision,
      detail: detail ?? null,
      sourceBranch,
    });
    const citations = extractSourceCitationsFromFinding(anchored, f.evidence, reviewedRevision);
    if (citations.length === 0) return null;
    const headBounds: Record<string, number | null> = { ...fileLineBounds };
    const baseBounds: Record<string, number | null> = { ...baseFileLineBounds };
    if (anchored.path && !(anchored.path in headBounds)) {
      headBounds[anchored.path] = null;
    }
    if (anchored.path && !(anchored.path in baseBounds)) {
      baseBounds[anchored.path] = null;
    }
    return validateSourceCitations(anchored, citations, {
      reviewed_revision: reviewedRevision,
      base_revision: reviewedBaseRevision,
      file_line_bounds: headBounds,
      base_file_line_bounds: baseBounds,
    });
  }

  /** Format extra verification/attempt details on a timeline event so distinct
   *  failed commits and failure reasons are clearly visible (OT-15.09 / OT-15.10). */
  function eventDetailSummary(ev: FindingEvent): string {
    if (!ev.detail || typeof ev.detail !== 'object' || Array.isArray(ev.detail)) return '';
    const d = ev.detail as Record<string, unknown>;
    const parts: string[] = [];
    const commit =
      (typeof d.verified_commit === 'string' && d.verified_commit.trim()) ||
      (typeof d.commit === 'string' && d.commit.trim()) ||
      '';
    if (commit) parts.push(`commit ${commit.slice(0, 10)}`);
    if (typeof d.diff_side === 'string' && d.diff_side.trim()) parts.push(`${d.diff_side} side`);
    if (typeof d.runner === 'string' && d.runner.trim()) parts.push(d.runner.trim());
    if (typeof d.reason === 'string' && d.reason.trim()) parts.push(d.reason.trim());
    if (typeof d.test === 'string' && d.test.trim()) parts.push(`test ${d.test.trim()}`);
    if (typeof d.baseline_commit === 'string' && typeof d.baseline_outcome === 'string') {
      parts.push(`before ${d.baseline_commit.slice(0, 8)}: ${d.baseline_outcome}`);
    }
    return parts.length > 0 ? ` · ${parts.join(' · ')}` : '';
  }

  function transitionLabel(from: string | null, to: string | null): string {
    if (from && to) return ` · ${statusLabel(from)} → ${statusLabel(to)}`;
    return '';
  }
</script>

{#if f.evidence}
  {@const citationAudit = auditFindingCitations(f)}
  <div class="fb-field">
    <div class="fb-field-head">
      <span class="fb-field-label">Evidence</span>
      {#if citationAudit && citationAudit.outside_count > 0}
        <Badge
          tone="warn"
          label={`${plural(citationAudit.outside_count, 'out-of-revision citation')}`}
        />
      {/if}
      <button
        type="button"
        class="btn small ghost fb-copy-btn"
        aria-label="Copy evidence"
        title="Copy evidence"
        onclick={() => void copyWithToast(f.evidence!, 'Evidence')}
      ><Icon name="copy" size={12} /> Copy</button>
    </div>
    <pre class="fb-pre">{f.evidence}</pre>
    {#if citationAudit && citationAudit.outside_count > 0}
      <ul class="fb-citation-warns" role="list" aria-label="Out-of-revision source citations">
        {#each citationAudit.citations.filter((c) => c.outside_reviewed_revision) as bad (bad.citation.citation_id)}
          <li class="fb-citation-warn">
            <Icon name="warning" size={12} />
            <span class="mono">{bad.citation.path}:{bad.citation.line}</span>
            <span>({bad.citation.side} · rev <code>{bad.citation.cited_revision}</code>)</span>
            <span>— {bad.detail}</span>
          </li>
        {/each}
      </ul>
    {/if}
  </div>
{/if}
{#if f.agent_reasoning_summary}
  <div class="fb-field">
    <span class="fb-field-label">Agent reasoning</span>
    <p class="fb-field-text">{f.agent_reasoning_summary}</p>
  </div>
{/if}
{#if f.suggested_fix}
  <div class="fb-field">
    <div class="fb-field-head">
      <span class="fb-field-label">Suggested fix</span>
      <button
        type="button"
        class="btn small ghost fb-copy-btn"
        aria-label="Copy suggested fix"
        title="Copy suggested fix"
        onclick={() => void copyWithToast(f.suggested_fix!, 'Suggested fix')}
      ><Icon name="copy" size={12} /> Copy</button>
    </div>
    <pre class="fb-pre">{f.suggested_fix}</pre>
  </div>
{/if}
{#if !f.evidence && !f.agent_reasoning_summary && !f.suggested_fix}
  <p class="fb-field-text">{f.body}</p>
{/if}

<!-- Timeline -->
<div class="fb-field">
  <span class="fb-field-label">Timeline</span>
  {#if loading && !detail}
    <Skeleton rows={2} height={14} label="the timeline" />
  {:else if detail && detail.events.length > 0}
    {@const beforeAfter = extractBeforeAfterFromEvents(detail.events)}
    {#if beforeAfter}
      <div class="fb-before-after" role="note" aria-label="Before and after verification behavior">
        <Badge tone="ok" label="Verified before → after" />
        <span>Before (<code>{beforeAfter.before_revision.slice(0, 8)}</code>, exit {beforeAfter.before_exit_code}): {beforeAfter.before_behavior}</span>
        <span>→ After (<code>{beforeAfter.after_revision.slice(0, 8)}</code>, exit {beforeAfter.after_exit_code}): {beforeAfter.after_behavior}</span>
      </div>
    {/if}
    <ul class="fb-timeline">
      {#each detail.events as ev (ev.id)}
        <li class="fb-event">
          <span class="fb-event-kind">{statusLabel(ev.kind)}</span>
          <span class="dim fb-event-meta">{ev.actor}{transitionLabel(ev.from_status, ev.to_status)}{eventDetailSummary(ev)}</span>
        </li>
      {/each}
    </ul>
  {:else if detail}
    <p class="dim" style="font-size: var(--fs-xs)">No events yet.</p>
  {:else if error}
    <LoadState variant="compact" what="the timeline" error="Try again." empty {onretry} />
  {/if}
</div>

<style>
  .fb-field { display: flex; flex-direction: column; gap: 2px; }
  .fb-field-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .fb-copy-btn {
    padding: 0 6px;
    height: 22px;
    font-size: var(--fs-xs);
  }
  .fb-field-label {
    font-size: var(--fs-xs);
    font-weight: 600;
    letter-spacing: .06em;
    text-transform: uppercase;
    color: var(--text-dim);
  }
  .fb-field-text { margin: 0; font-size: var(--fs-s); line-height: 1.5; white-space: pre-wrap; }
  .fb-pre {
    margin: 0;
    padding: 6px 8px;
    background: var(--surface-2);
    border-radius: var(--radius-s);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    line-height: 1.45;
    white-space: pre-wrap;
    overflow-x: auto;
    max-height: 200px;
  }
  .fb-timeline { list-style: none; margin: 0; padding: 0; }
  .fb-event { font-size: var(--fs-xs); line-height: 1.55; display: flex; gap: 6px; flex-wrap: wrap; }
  .fb-event-kind { font-weight: 600; text-transform: capitalize; }
  .fb-citation-warns {
    list-style: none;
    margin: 4px 0 0;
    padding: 6px 8px;
    border-radius: var(--radius-s);
    border: 1px solid color-mix(in srgb, var(--warning) 45%, var(--border));
    background: var(--warning-soft);
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .fb-citation-warn {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
    font-size: var(--fs-xs);
    color: var(--text);
  }
  .fb-before-after {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
    padding-block: 6px;
    padding-inline: 8px;
    margin-block-end: 6px;
    border-radius: var(--radius-s);
    border: 1px solid color-mix(in srgb, var(--success) 40%, var(--border));
    background: var(--success-soft);
    font-size: var(--fs-xs);
    color: var(--text);
  }
  .dim { color: var(--text-dim); }
  .mono { font-family: var(--font-mono); }
</style>
