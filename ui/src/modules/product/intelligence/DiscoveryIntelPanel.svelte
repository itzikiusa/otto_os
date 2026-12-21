<script lang="ts">
  // Discovery, Q&A owner grouping, stakeholder review diff, discussion summary,
  // and redacted discovery preview panel:
  // OT-32.04, OT-32.08, OT-32.14, OT-32.19, OT-32.22.
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { copyWithToast } from '../../../lib/clipboard';
  import { plural } from '../../../lib/plural';
  import {
    buildRedactedDiscoveryPreview,
    groupOpenQuestionsByOwner,
    linkDiscoveryAnswers,
    summarizeDiscussionPoints,
    trackSectionChangesSinceReview,
  } from './discoveryIntel';
  import type { DiscoveryMessage, QuestionSnapshot } from './types';

  interface Props {
    localDraftMd: string;
    candidateSourceLabel?: string;
    extraSections?: { title: string; body: string }[];
    reviewedBodyMd?: string;
    reviewedLabel?: string;
    remoteFixtureMd?: string | null;
    questions?: QuestionSnapshot[];
    messages?: DiscoveryMessage[];
  }

  let {
    localDraftMd,
    candidateSourceLabel = 'Story draft',
    extraSections = [],
    reviewedBodyMd = '',
    reviewedLabel = 'Last stakeholder review',
    remoteFixtureMd = null,
    questions = [],
    messages = [],
  }: Props = $props();

  let expanded = $state(false);
  let showRedacted = $state(false);
  let customRedactionInput = $state('');

  const customTerms = $derived(
    customRedactionInput
      .split(',')
      .map((s) => s.trim())
      .filter(Boolean),
  );
  const answerLinks = $derived(linkDiscoveryAnswers(questions, messages));
  const grouped = $derived(groupOpenQuestionsByOwner(questions));
  const reviewDiff = $derived(
    reviewedBodyMd
      ? trackSectionChangesSinceReview(reviewedLabel, reviewedBodyMd, localDraftMd, remoteFixtureMd)
      : null,
  );
  const discussion = $derived(summarizeDiscussionPoints(messages));
  const includedContextLabels = $derived([
    candidateSourceLabel,
    ...extraSections.filter((s) => s.body.trim().length > 0).map((s) => s.title),
  ]);
  const redacted = $derived(
    buildRedactedDiscoveryPreview(localDraftMd, extraSections, customTerms),
  );
</script>

<section class="di-panel" aria-label="Discovery and stakeholder insights">
  <button
    type="button"
    class="di-toggle"
    aria-expanded={expanded}
    onclick={() => (expanded = !expanded)}
  >
    <span class="di-row">
      <Icon name={expanded ? 'chevronDown' : 'chevronRight'} size={14} />
      <span class="di-title">Discovery &amp; stakeholder insights</span>
    </span>
    <span class="di-row">
      {#if grouped.total_open > 0}
        <Badge tone="info" label={`${grouped.product.length}P · ${grouped.design.length}D · ${grouped.engineering.length}E`} />
      {/if}
      {#if discussion.contested.length > 0}
        <Badge tone="warn" label={plural(discussion.contested.length, 'contested point')} />
      {/if}
      {#if reviewDiff && reviewDiff.changed_section_count > 0}
        <Badge tone="accent" variant="outline" label={plural(reviewDiff.changed_section_count, 'changed section')} />
      {/if}
    </span>
  </button>

  {#if expanded}
    <div class="di-body">
      {#if answerLinks.links.length > 0}
        <div class="di-block">
          <div class="di-row">
            <span class="di-label">Discovery answers linked to questions</span>
            <Badge tone="ok" label={`${answerLinks.linked_count}/${answerLinks.total_questions}`} />
          </div>
          {#each answerLinks.links as link (link.question_id)}
            <div class="di-item">
              <div class="di-meta">{link.answer_author} · {link.match_reason}</div>
              <p class="di-copy">{link.question_text}</p>
              <p class="di-excerpt">{link.answer_excerpt}</p>
            </div>
          {/each}
        </div>
      {/if}

      {#if grouped.total_open > 0}
        <div class="di-block">
          <span class="di-label">Open questions by owner</span>
          <div class="di-owners">
            <div class="di-owner-col">
              <div class="di-meta">Product ({grouped.product.length})</div>
              {#each grouped.product as q (q.id)}
                <p class="di-copy">{q.text}</p>
              {/each}
            </div>
            <div class="di-owner-col">
              <div class="di-meta">Design ({grouped.design.length})</div>
              {#each grouped.design as q (q.id)}
                <p class="di-copy">{q.text}</p>
              {/each}
            </div>
            <div class="di-owner-col">
              <div class="di-meta">Engineering ({grouped.engineering.length})</div>
              {#each grouped.engineering as q (q.id)}
                <p class="di-copy">{q.text}</p>
              {/each}
            </div>
          </div>
        </div>
      {/if}

      {#if reviewDiff && reviewDiff.changed_section_count > 0}
        <div class="di-block">
          <div class="di-row">
            <span class="di-label">Changed since {reviewDiff.reviewed_label}</span>
            <Badge tone="warn" label={plural(reviewDiff.changed_section_count, 'section')} />
          </div>
          {#each reviewDiff.sections.filter((s) => s.needs_re_review) as sec (sec.heading)}
            <div class="di-item">
              <div class="di-meta">{sec.heading} · {sec.status}</div>
              <p class="di-copy">{sec.local_excerpt}</p>
            </div>
          {/each}
        </div>
      {/if}

      {#if discussion.agreed.length > 0 || discussion.contested.length > 0}
        <div class="di-block">
          <span class="di-label">Discussion summary</span>
          {#each discussion.agreed as p (p.id)}
            <div class="di-item">
              <div class="di-meta">Agreed · {p.participants.join(', ')}</div>
              <p class="di-copy">{p.summary}</p>
            </div>
          {/each}
          {#each discussion.contested as p (p.id)}
            <div class="di-item di-contested">
              <div class="di-meta">Contested · {p.participants.join(', ')}</div>
              <p class="di-copy">{p.summary}</p>
            </div>
          {/each}
        </div>
      {/if}

      <div class="di-block">
        <div class="di-row">
          <span class="di-label">Redacted discovery context preview</span>
          <Badge tone="neutral" variant="outline" label={plural(redacted.total_redactions, 'redaction')} />
          <button
            type="button"
            class="btn small ghost"
            onclick={() => (showRedacted = !showRedacted)}
          >
            {showRedacted ? 'Hide preview' : 'Preview redacted context'}
          </button>
        </div>
        {#if showRedacted}
          <p class="di-meta">
            Included before delegation: {includedContextLabels.join(' · ')}
          </p>
          <input
            type="text"
            class="input"
            dir="auto"
            aria-label="Extra comma-separated terms to redact before discovery"
            placeholder="Extra sensitive terms (comma-separated)…"
            bind:value={customRedactionInput}
          />
          <pre class="di-pre">{redacted.redacted_markdown}</pre>
          <button
            type="button"
            class="btn small"
            onclick={() => void copyWithToast(redacted.redacted_markdown, 'Redacted discovery preview')}
          >
            Copy redacted preview
          </button>
        {/if}
      </div>
    </div>
  {/if}
</section>

<style>
  .di-panel {
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    margin-block: var(--sp-4);
  }
  .di-toggle {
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
  .di-toggle:hover {
    background: var(--hover);
  }
  .di-row {
    display: flex;
    align-items: center;
    gap: var(--sp-3);
    flex-wrap: wrap;
  }
  .di-title,
  .di-label {
    font-weight: 500;
    font-size: var(--fs-s);
  }
  .di-body {
    border-top: 1px solid var(--border);
    padding-block: var(--sp-4);
    padding-inline: var(--sp-5);
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
  }
  .di-block {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
  }
  .di-owners {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(180px, 1fr));
    gap: var(--sp-3);
  }
  .di-owner-col {
    padding: var(--sp-3);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
  }
  .di-item {
    padding-inline-start: var(--sp-4);
    border-inline-start: 2px solid var(--border-strong);
  }
  .di-contested {
    border-inline-start-color: var(--warning);
  }
  .di-meta {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .di-copy,
  .di-excerpt {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text);
  }
  .di-excerpt {
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .di-pre {
    margin: 0;
    padding: var(--sp-4);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    border: 1px solid var(--border);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    white-space: pre-wrap;
    max-block-size: 220px;
    overflow: auto;
  }
</style>
