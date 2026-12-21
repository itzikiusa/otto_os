<script lang="ts">
  import { announceShown } from '../announce.svelte';
  import { radioKey } from '../radioKey';
  import { trackLocalEdits } from '../pwaEdits';
  // Narrow-viewport mobile approval card combining:
  // - OT-36.04: current machine name beside sensitive actions
  // - OT-36.12: multiline composer kept visible above software keyboard
  // - OT-36.13: deliberate press-and-hold gesture for approval commit
  // - OT-36.14: compact change excerpt with file summary and bounded hunks
  import { onMount } from 'svelte';
  import HoldActionButton from './HoldActionButton.svelte';
  import { plural } from '../plural';
  import { formatMachineActionBadge, type MachineIdentity } from '../remoteComputer';
  import { buildCompactChangeExcerpt, computeKeyboardComposerLayout } from './mobileUx';

  export interface MobileApproveOption {
    decision: string;
    label: string;
  }

  export interface MobileQuestionField {
    id: string;
    header?: string;
    prompt: string;
    required?: boolean;
  }

  interface Props {
    title: string;
    prompt: string;
    diff: string;
    machine: MachineIdentity;
    idempotencyKey: string;
    draft?: string;
    disabled?: boolean;
    reconnectEpoch?: number;
    divergentDraftNotice?: string | null;
    triageSummary?: string | null;
    approveOptions?: readonly MobileApproveOption[];
    questions?: readonly MobileQuestionField[];
    answers?: Record<string, string>;
    onSaveDraft?: (note: string) => void;
    onLoadFullDetails?: () => void;
    onapprove: (payload: { idempotencyKey: string; note: string; decision?: string; answers?: Record<string, string> }) => void;
    ondeny?: () => void;
  }

  let {
    title,
    prompt,
    diff,
    machine,
    idempotencyKey,
    // OT-36.04 / OT-36.12 / OT-36.14: no non-undefined fallback on $bindable so
    // parents binding `mobileDrafts[id]` on first mount (when undefined) never
    // trigger Svelte 5 `props_invalid_value`.
    draft = $bindable<string | undefined>(),
    disabled = false,
    reconnectEpoch = 0,
    divergentDraftNotice = null,
    triageSummary = null,
    approveOptions = [],
    questions = [],
    answers = $bindable<Record<string, string> | undefined>(),
    onSaveDraft,
    onLoadFullDetails,
    onapprove,
    ondeny,
  }: Props = $props();

  let showFullDiff = $state(false);
  let selectedDecision = $state<string>('');
  let retry = $state(0);
  let validationError = $state('');
  const draftValue = $derived(draft ?? '');
  const normalizedApproveOptions = $derived<readonly MobileApproveOption[]>(
    approveOptions.length > 0 ? approveOptions : [{ decision: 'accept', label: 'Approve' }],
  );
  const activeOption = $derived<MobileApproveOption>(
    normalizedApproveOptions.find((o) => o.decision === selectedDecision) ?? normalizedApproveOptions[0],
  );
  const hasMultipleQuestions = $derived(questions.length > 1);
  // A controlled draft is tracked by the parent through saves and drawer closure.
  $effect(() => {
    if (!onSaveDraft) {
      return trackLocalEdits('Approval note', () => ({
        dirty: draftValue.length > 0 || Object.values(answers ?? {}).some((v) => v.length > 0),
      }));
    }
  });
  let keyboardInsetPx = $state(0);
  let composerMaxHeightPx = $state(180);

  const badge = $derived(formatMachineActionBadge(machine));
  const excerpt = $derived(buildCompactChangeExcerpt(diff));

  function updateAnswer(questionId: string, value: string): void {
    answers = { ...(answers ?? {}), [questionId]: value };
    validationError = '';
  }

  function handleCommit(key: string): void {
    if (questions.length > 0) {
      const currentAnswers: Record<string, string> = Object.create(null);
      if (hasMultipleQuestions) {
        for (const q of questions) {
          const val = (answers && Object.hasOwn(answers, q.id) ? answers[q.id] : '').trim();
          if (q.required !== false && !val) {
            retry++;
            validationError = `Answer “${q.header || q.prompt}” before submitting.`;
            return;
          }
          currentAnswers[q.id] = val;
        }
      } else {
        const only = questions[0];
        const val = draftValue.trim();
        if (only.required !== false && !val) {
          retry++;
          validationError = 'Enter a response before submitting.';
          return;
        }
        currentAnswers[only.id] = val;
      }
      validationError = '';
      onapprove({
        idempotencyKey: key,
        note: hasMultipleQuestions
          ? questions.map((q) => `${q.header || q.id}: ${currentAnswers[q.id]}`).join('\n')
          : (currentAnswers[questions[0].id] ?? draftValue),
        decision: activeOption.decision,
        answers: currentAnswers,
      });
      return;
    }
    validationError = '';
    onapprove({
      idempotencyKey: key,
      note: draftValue,
      decision: activeOption.decision,
    });
  }

  function syncViewport(): void {
    if (typeof window === 'undefined') return;
    const vv = window.visualViewport;
    const layout = computeKeyboardComposerLayout({
      layoutViewportHeight: window.innerHeight,
      visualViewportHeight: vv?.height ?? window.innerHeight,
      visualViewportOffsetTop: vv?.offsetTop ?? 0,
    });
    keyboardInsetPx = layout.stickyBottomOffsetPx;
    composerMaxHeightPx = layout.composerMaxHeightPx;
  }

  onMount(() => {
    syncViewport();
    const vv = window.visualViewport;
    vv?.addEventListener('resize', syncViewport);
    vv?.addEventListener('scroll', syncViewport);
    window.addEventListener('resize', syncViewport);
    return () => {
      vv?.removeEventListener('resize', syncViewport);
      vv?.removeEventListener('scroll', syncViewport);
      window.removeEventListener('resize', syncViewport);
    };
  });
</script>

<section
  class="mac-approval"
  aria-label="Mobile approval for {badge.machineName}"
  style:padding-block-end={`${keyboardInsetPx}px`}
>
  <header class="ma-head">
    <h2 class="ma-title">{title}</h2>
    <p class="ma-prompt">{prompt}</p>
    {#if triageSummary}
      <div class="ma-triage-row">
        <span class="ma-triage-meta">{triageSummary}</span>
        {#if onLoadFullDetails}
          <button type="button" class="btn small ghost" onclick={onLoadFullDetails}>Load full details</button>
        {/if}
      </div>
    {/if}
    {#if divergentDraftNotice}
      <p class="ma-divergent" use:announceShown={divergentDraftNotice}>{divergentDraftNotice}</p>
    {/if}
  </header>

  {#if diff.trim()}
    <div class="ma-excerpt" role="region" aria-label="Compact change excerpt">
      {#if excerpt.files.length || excerpt.totalAdditions || excerpt.totalDeletions}
        <div class="ma-stats">
          <span class="ma-stat-add">+{excerpt.totalAdditions}</span>
          <span class="ma-stat-del">−{excerpt.totalDeletions}</span>
          {#each excerpt.files.slice(0, 3) as file (file.path)}
            <span class="mono ma-file" dir="ltr">{file.path}</span>
          {/each}
        </div>
      {/if}
      <pre class="ma-diff mono" dir="ltr">{showFullDiff ? diff : excerpt.excerpt}</pre>
      {#if excerpt.truncated}
        <button type="button" class="btn small ghost" onclick={() => (showFullDiff = !showFullDiff)}>
          {showFullDiff ? 'Show compact excerpt' : `Show full diff (${plural(excerpt.omittedLines, 'more line')})`}
        </button>
      {/if}
    </div>
  {/if}

  <div class="ma-composer">
    {#if hasMultipleQuestions}
      {#each questions as q (q.id)}
        <label class="ma-label" for={`ma-q-${idempotencyKey}-${q.id}`}>{q.header || q.prompt}</label>
        {#if q.header && q.prompt && q.header !== q.prompt}
          <p class="ma-prompt">{q.prompt}</p>
        {/if}
        <textarea
          id={`ma-q-${idempotencyKey}-${q.id}`}
          class="input ma-textarea"
          dir="auto"
          rows="2"
          style:max-block-size={`${composerMaxHeightPx}px`}
          placeholder="Type your response…"
          value={answers && Object.hasOwn(answers, q.id) ? answers[q.id] : ''}
          oninput={(e) => updateAnswer(q.id, e.currentTarget.value)}
          onfocus={(e) => e.currentTarget.scrollIntoView({ block: 'nearest' })}
          {disabled}
        ></textarea>
      {/each}
    {:else}
      <label class="ma-label" for={`ma-note-${idempotencyKey}`}>
        {questions.length === 1 ? (questions[0].header || 'Your answer') : 'Approval note (optional)'}
      </label>
      <textarea
        id={`ma-note-${idempotencyKey}`}
        class="input ma-textarea"
        dir="auto"
        rows="2"
        style:max-block-size={`${composerMaxHeightPx}px`}
        placeholder={questions.length === 1 ? 'Type your response…' : 'Add context for your Mac…'}
        value={draftValue}
        oninput={(e) => {
          draft = e.currentTarget.value;
          if (questions.length === 1) updateAnswer(questions[0].id, e.currentTarget.value);
          validationError = '';
        }}
        onfocus={(e) => e.currentTarget.scrollIntoView({ block: 'nearest' })}
        {disabled}
      ></textarea>
    {/if}
    {#if validationError}
      <p class="ma-divergent" use:announceShown={{ text: validationError, assertive: true }}>{validationError}</p>
    {/if}
    {#if onSaveDraft}
      <button type="button" class="btn small ghost ma-save-draft" {disabled} onclick={() => onSaveDraft(draftValue)}>
        Save draft
      </button>
    {/if}
  </div>

  {#if normalizedApproveOptions.length > 1}
    <div class="ma-choices" role="radiogroup" aria-label="Approval choice">
      {#each normalizedApproveOptions as opt (opt.decision)}
        {@const checked = activeOption.decision === opt.decision}
        <button
          type="button"
          role="radio"
          aria-checked={checked}
          tabindex={checked ? 0 : -1}
          onkeydown={radioKey}
          class="btn small"
          class:primary={checked}
          class:ghost={!checked}
          {disabled}
          onclick={() => (selectedDecision = opt.decision)}
        >
          {opt.label}
        </button>
      {/each}
    </div>
  {/if}

  <div class="ma-actions">
    {#if ondeny}
      <button type="button" class="btn danger ma-deny" {disabled} onclick={ondeny}>Deny</button>
    {/if}
    {#key JSON.stringify([idempotencyKey, activeOption.decision, retry, disabled])}
      <HoldActionButton
        label={activeOption.label}
        machineName={badge.machineName}
        shortFingerprint={badge.shortFp}
        {idempotencyKey}
        {reconnectEpoch}
        {disabled}
        oncommit={handleCommit}
      />
    {/key}
  </div>
</section>

<style>
  .mac-approval {
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
    padding: var(--sp-3) var(--sp-5);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    text-align: start;
    inline-size: 100%;
    box-sizing: border-box;
  }
  .ma-head {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
  }
  .ma-title {
    margin: 0;
    font-size: var(--fs-l);
    font-weight: 600;
    color: var(--text);
  }
  .ma-prompt {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
    line-height: 1.45;
  }
  .ma-excerpt {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    padding: var(--sp-3);
    border-radius: var(--radius-s);
    border: 1px solid var(--separator);
    background: var(--surface-2);
  }
  .ma-stats {
    display: flex;
    align-items: center;
    gap: var(--sp-3);
    flex-wrap: wrap;
    font-size: var(--fs-xs);
  }
  .ma-stat-add {
    color: var(--success);
    font-weight: 600;
  }
  .ma-stat-del {
    color: var(--danger);
    font-weight: 600;
  }
  .ma-file {
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }
  .ma-diff {
    margin: 0;
    padding: var(--sp-3);
    border-radius: var(--radius-s);
    background: var(--bg);
    color: var(--text);
    font-size: var(--fs-xs);
    max-block-size: 180px;
    overflow: auto;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .ma-composer {
    display: grid;
    grid-template-columns: minmax(0, 1fr) auto;
    gap: var(--sp-2);
  }
  .ma-label {
    grid-column: 1 / -1;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .ma-textarea {
    inline-size: 100%;
    resize: vertical;
    min-block-size: 64px;
    box-sizing: border-box;
  }
  .ma-choices {
    display: flex;
    flex-wrap: wrap;
    gap: var(--sp-2);
  }
  .ma-actions {
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
  }
  .ma-choices button,
  .ma-deny {
    min-block-size: max(44px, var(--hit-min));
  }
  .ma-triage-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-2);
    flex-wrap: wrap;
  }
  .ma-triage-meta {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .ma-divergent {
    margin: 0;
    padding: var(--sp-2) var(--sp-3);
    border-radius: var(--radius-s);
    background: var(--warning-soft);
    color: var(--warning);
    font-size: var(--fs-xs);
  }
  .ma-save-draft {
    min-block-size: max(44px, var(--hit-min));
    align-self: center;
  }
</style>
