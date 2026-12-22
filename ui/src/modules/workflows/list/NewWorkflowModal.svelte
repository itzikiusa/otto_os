<script lang="ts">
  import { isImeComposing } from '../../../lib/safeNum';
  // "New workflow" (ux.md §8; a lazy chunk): describe the flow and Generate,
  // start from a template, or start blank. Each lands in the editor of the
  // new workflow (`oncreated`). The describe-it text survives closing (it is
  // workflowsUi.prompt), so a half-written description is never lost.
  import { onDestroy, untrack } from 'svelte';
  import { focusOnMount } from '../../../lib/focusOnMount';
  import Icon, { asIcon } from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import { api } from '../../../lib/api/client';
  import type { Workflow, WorkflowTemplate } from '../../../lib/api/types';
  import { loadErrorText } from '../../../lib/loadError';
  import { plural } from '../../../lib/plural';
  import { toasts } from '../../../lib/toast.svelte';
  import { toastError } from '../../../lib/toastError';
  import { workflowsUi } from '../workflowsUiState.svelte';
  import { createBlankWorkflow } from './workflowActions';
  import { loadDraft, recorder } from '../recording/recorder.svelte';
  import { openInvestigations } from '../investigations/investigations.svelte';

  interface Props {
    workspaceId: string;
    templatesOnly?: boolean;
    oncreated: (wf: Workflow) => void;
    onclose: () => void;
  }
  let { workspaceId, templatesOnly = false, oncreated, onclose }: Props = $props();

  let templates = $state.raw<WorkflowTemplate[]>([]);
  let tplLoading = $state(true);
  let tplError = $state<string | null>(null);
  let tplRetry = $state(0);
  let tplQuery = $state('');
  let tplCat = $state('All');
  let busy = $state(false);
  let failure = $state.raw<{ template: WorkflowTemplate; detail: string } | null>(null);
  let closed = false;
  let alive = true;
  onDestroy(() => { alive = false; });

  $effect(() => {
    void tplRetry;
    const ac = new AbortController();
    tplLoading = true;
    tplError = null;
    untrack(() => void api.get<WorkflowTemplate[]>('/workflows/templates', ac.signal).then(
      (t) => {
        if (ac.signal.aborted) return;
        templates = t;
        tplError = null;
      },
      (e) => {
        if (!ac.signal.aborted) tplError = loadErrorText(e);
      },
    ).finally(() => {
      if (!ac.signal.aborted) tplLoading = false;
    }));
    return () => ac.abort();
  });

  function templateCategory(t: WorkflowTemplate): string {
    const kinds = new Set((t.graph?.nodes ?? []).map((n) => n.kind));
    const hay = `${t.name} ${t.description}`.toLowerCase();
    if (kinds.has('review_run') || kinds.has('post_review_comments') || hay.includes('review')) return 'Review';
    if (kinds.has('git_pr') || kinds.has('git_checkout') || /\b(pr|prs|pull request|git)\b/.test(hay)) return 'Git & PR';
    if (kinds.has('agent_prompt')) return 'Agent';
    return 'Automation';
  }
  function stepCount(t: WorkflowTemplate): number {
    return t.graph?.nodes?.length ?? 0;
  }
  const categories = $derived.by(() => {
    const set = new Set<string>(['All']);
    for (const t of templates) set.add(templateCategory(t));
    return [...set];
  });
  const filteredTemplates = $derived.by(() => {
    const q = tplQuery.trim().toLowerCase();
    return templates.filter((t) => {
      if (tplCat !== 'All' && templateCategory(t) !== tplCat) return false;
      if (!q) return true;
      return `${t.name} ${t.description}`.toLowerCase().includes(q);
    });
  });

  function cancel(): void {
    closed = true;
    onclose();
  }

  async function done(p: Promise<Workflow | null>, notifyOnDismiss = true): Promise<void> {
    busy = true;
    try {
      const wf = await p;
      if (!wf) return;
      if (closed || !alive) {
        if (notifyOnDismiss) {
          toasts.info(`Created “${wf.name}”`, 'Added to your Workflows list — you stayed on this page.');
        }
        return;
      }
      oncreated(wf);
    } finally {
      busy = false;
    }
  }
  // Recording (opt-in, asks first): close this dialog, then the recorder
  // explains exactly what it keeps before anything is observed.
  const recorded = $derived(recorder.scope ? loadDraft(recorder.scope.user, workspaceId) : null);
  const record = () => { cancel(); void recorder.start(); };
  const review = () => { cancel(); void recorder.openReview(); };
  const investigations = () => { cancel(); void openInvestigations(); };
  function generate(): void {
    if (!busy && workflowsUi.prompt.trim()) void done(workflowsUi.generate(workspaceId), false);
  }
  const blank = () => void done(createBlankWorkflow(workspaceId));
  function fromTemplate(t: WorkflowTemplate): void {
    if (busy) return;
    failure = null;
    void done(api.post<Workflow>(`/workspaces/${encodeURIComponent(workspaceId)}/workflows/from-template`, { template_id: t.id }).then(
      (wf) => {
        if (!closed && alive) toasts.success(`Created “${wf.name}”`, 'Review the steps before running.');
        return wf;
      },
      (e) => {
        if (closed || !alive) toastError('Couldn’t create the workflow from the template', e);
        else failure = { template: t, detail: loadErrorText(e) };
        return null;
      },
    ));
  }
</script>

<Modal title={templatesOnly ? 'Workflow templates' : 'New workflow'} width={700} height={730} onclose={cancel} dismissable={!workflowsUi.generating}>
  <div class="nw" data-testid="wf-new-workflow">
    {#if !templatesOnly}
      <div class="paths">
        <button type="button" class="btn ghost" disabled={busy} onclick={blank}><Icon name="plus" size={13} /> Start blank</button>
        {#if recorded}
          <button type="button" class="btn ghost" disabled={busy} onclick={review} data-testid="wf-rec-open-draft"><Icon name="note" size={13} /> Review recorded draft</button>
        {:else}
          <button type="button" class="btn ghost" disabled={busy || recorder.active} onclick={record} data-testid="wf-rec-start"
            title={recorder.active ? 'A recording is already on' : 'Record named actions you take, then review them as a workflow'}><Icon name="dot" size={13} /> Record steps…</button>
        {/if}
        <button type="button" class="btn ghost" disabled={busy} onclick={investigations} data-testid="wf-inv-open"
          title="Saved investigations: evidence, hypotheses and a reviewed handoff"><Icon name="search" size={13} /> Investigations…</button>
      </div>
      <label for="wf-prompt">Describe the workflow</label>
      <textarea class="grow" dir="auto" id="wf-prompt" style:--min-rows={4} use:focusOnMount bind:value={workflowsUi.prompt} disabled={busy}
        placeholder="Summarize changes since the last release and draft a Slack update for review."
        onkeydown={(e) => { if (e.key === 'Enter' && !isImeComposing(e) && (e.metaKey || e.ctrlKey)) { e.preventDefault(); generate(); } }}></textarea>
      <div class="generate">
        <span class="ts">An agent drafts the steps. You decide when to run them.</span>
        <button type="button" class="btn primary" disabled={busy || workflowsUi.generating || !workflowsUi.prompt.trim()}
          title={workflowsUi.prompt.trim() ? 'Generate the workflow (⌘↵)' : 'Describe the flow first'} onclick={generate}>
          {#if workflowsUi.generating}<span class="spinner" style="--spinner-size: 11px" aria-hidden="true"></span> Building…{:else}<Icon name="zap" size={13} /> Generate workflow{/if}
        </button>
      </div>
    {/if}
    <div class="tpl-head">
      {#if !templatesOnly}<h3>Create from a template</h3>{/if}
      {#if templates.length > 2}
        <input type="search" dir="auto" class="input tpl-search" placeholder="Find a template"
          aria-label="Filter templates" bind:value={tplQuery}
          onkeydown={(e) => { if (e.key === 'Escape' && tplQuery) { e.stopPropagation(); tplQuery = ''; } }} />
      {/if}
      {#if categories.length > 2}
        <button type="button" class="btn ghost tpl-cat" aria-haspopup="menu" aria-label="Template category: {tplCat === 'All' ? 'All categories' : tplCat}" data-testid="wf-template-category"
          onclick={(e) => { const el = e.currentTarget; ctxMenu.showAt(el, categories.map((cat) => ({ label: cat === 'All' ? 'All categories' : cat, checked: cat === tplCat, action: () => { tplCat = cat; el.focus(); } }))); }}>
          {tplCat === 'All' ? 'All categories' : tplCat}<Icon name="chevronDown" size={12} />
        </button>
      {/if}
    </div>
    <LoadState what="workflow templates" variant="compact" loading={tplLoading} error={tplError} empty={templates.length === 0} onretry={() => tplRetry++}>
      {#snippet emptyView()}
        <p class="ts">No workflow templates available yet.</p>
      {/snippet}
      {#if filteredTemplates.length}
        <div class="tpls">
          {#each filteredTemplates as t (t.id)}
            <button type="button" class="tpl" disabled={busy} aria-label="Create from {t.name}, {plural(stepCount(t), 'step')}" title="Create from {t.name}" onclick={() => fromTemplate(t)}>
              <span class="ic"><Icon name={asIcon(t.icon, 'box')} size={14} /></span>
              <span class="tb">
                <span class="tn" dir="auto">{t.name}</span>
                {#if t.description}<span class="ts">{t.description}</span>{/if}
              </span>
              <span class="steps ts">{plural(stepCount(t), 'step')}</span>
              <Icon name="chevronRight" size={13} />
            </button>
            {#if failure?.template.id === t.id}
              <LoadState what="template" variant="compact" errorTitle="Couldn’t create workflow" error={failure.detail} empty onretry={() => fromTemplate(t)} />
            {/if}
          {/each}
        </div>
      {:else}
        <p class="ts">
          {tplQuery.trim() ? `No templates match “${tplQuery.trim()}”.` : `No templates in “${tplCat}”.`}
          {#if tplQuery.trim() || tplCat !== 'All'}
            <button type="button" class="btn small ghost" onclick={() => { tplQuery = ''; tplCat = 'All'; }}>Reset filter</button>
          {/if}
        </p>
      {/if}
    </LoadState>
  </div>
</Modal>

<style>
  .nw { display: flex; flex-direction: column; gap: var(--sp-4); }
  .paths, .generate, .tpl-head { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-3); }
  .paths { padding-block-end: var(--sp-4); border-block-end: 1px solid var(--separator); }
  .generate { justify-content: space-between; }
  .tpl-head {
    position: sticky; inset-block-start: 0; padding-block: var(--sp-5) var(--sp-3);
    border-block-start: 1px solid var(--separator); background: var(--surface); z-index: var(--z-sticky);
  }
  label, h3 { margin: 0; font-size: var(--fs-m); font-weight: 600; }
  h3 { margin-inline-end: auto; }
  textarea {
    inline-size: 100%; padding: var(--sp-4);
    border: 1px solid var(--border-strong); border-radius: var(--radius-m);
    background: var(--surface); color: var(--text); font: inherit; font-size: var(--fs-m); resize: vertical;
  }
  .tpl-search { inline-size: min(200px, 100%); }
  .tpl-cat { display: inline-flex; align-items: center; gap: var(--sp-2); inline-size: auto; max-inline-size: 100%; }
  .tpl {
    display: flex; gap: var(--sp-4); align-items: center; inline-size: 100%; min-block-size: 44px;
    padding: var(--sp-4); scroll-margin-block-start: 96px;
    border: 0; border-block-end: 1px solid var(--separator); background: transparent;
    color: var(--text-dim); text-align: start; cursor: pointer;
  }
  .tpl:hover:not(:disabled) { background: var(--hover); color: var(--accent-text); }
  .ic { flex: none; align-self: flex-start; }
  .tb { display: flex; flex-direction: column; gap: var(--sp-2); flex: 1; min-inline-size: 0; }
  .tn { font-size: var(--fs-m); font-weight: 600; color: var(--text); }
  .ts { font-size: var(--fs-s); line-height: 1.45; color: var(--text-dim); overflow-wrap: anywhere; }
  .steps { min-inline-size: 56px; white-space: nowrap; text-align: end; }
  @media (max-width: 640px), (max-height: 580px) {
    .tpl-head { position: static; }
    .tpl {padding-inline: 0; }
    .ic { display: none; }
  }
</style>
