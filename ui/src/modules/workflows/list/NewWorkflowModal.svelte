<script lang="ts">
  // "New workflow" (ux.md §8; a lazy chunk): describe the flow and Generate,
  // start from a template, or start blank. Each lands in the editor of the
  // new workflow (`oncreated`). The describe-it text survives closing (it is
  // workflowsUi.prompt), so a half-written description is never lost.
  import { onDestroy, untrack } from 'svelte';
  import { focusOnMount } from '../../../lib/focusOnMount';
  import Badge from '../../../lib/components/Badge.svelte';
  import Icon, { asIcon } from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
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

  let templates = $state<WorkflowTemplate[]>([]);
  let tplLoading = $state(true);
  let tplError = $state<string | null>(null);
  let tplRetry = $state(0);
  let tplQuery = $state('');
  let tplCat = $state('All');
  let busy = $state(false);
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
    const nodes = t.graph?.nodes ?? [];
    const nonTrigger = nodes.filter((n) => !n.kind.endsWith('_trigger'));
    return nonTrigger.length || nodes.length;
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
  const generate = () => void done(workflowsUi.generate(workspaceId), false);
  const blank = () => void done(createBlankWorkflow(workspaceId));
  const fromTemplate = (t: WorkflowTemplate) => void done(
    api.post<Workflow>(`/workspaces/${workspaceId}/workflows/from-template`, { template_id: t.id }).then(
      (wf) => {
        if (!closed && alive) toasts.success(`Created “${wf.name}”`, 'Ready to run.');
        return wf;
      },
      (e) => { toastError('Couldn’t create the workflow from the template', e); return null; },
    ),
  );
</script>

<Modal title={templatesOnly ? 'Workflow templates' : 'New workflow'} width={640} onclose={cancel} dismissable={!workflowsUi.generating}>
  <div class="nw" data-testid="wf-new-workflow">
    {#if !templatesOnly}
    <label for="wf-prompt">Describe the flow</label>
    <textarea dir="auto" id="wf-prompt" rows="4" use:focusOnMount bind:value={workflowsUi.prompt}
      placeholder="e.g. Ask an agent to summarize the repo, then POST the summary to our webhook."
      onkeydown={(e) => { if (e.key === 'Enter' && (e.metaKey || e.ctrlKey)) generate(); }}></textarea>
    {/if}
    <div class="tpl-head">
      {#if !templatesOnly}<h3>Or start from a template</h3>{/if}
      {#if templates.length > 2}
        <input
          type="search"
          dir="auto"
          class="tpl-search"
          placeholder="Filter templates…"
          aria-label="Filter templates"
          bind:value={tplQuery}
          onkeydown={(e) => { if (e.key === 'Escape' && tplQuery) { e.stopPropagation(); tplQuery = ''; } }}
        />
      {/if}
    </div>
    <LoadState what="workflow templates" variant="compact" loading={tplLoading} error={tplError} empty={templates.length === 0} onretry={() => tplRetry++}>
      {#snippet emptyView()}
        <p class="ts">No workflow templates available yet.</p>
      {/snippet}
      {#if categories.length > 2}
        <div class="tpl-cats" role="group" aria-label="Template categories">
          {#each categories as cat (cat)}
            <button type="button" class="chip" aria-pressed={tplCat === cat} onclick={() => (tplCat = cat)}>{cat}</button>
          {/each}
        </div>
      {/if}
      {#if filteredTemplates.length}
        <div class="tpls">
          {#each filteredTemplates as t (t.id)}
            <button type="button" class="tpl" disabled={busy} title={t.description} onclick={() => fromTemplate(t)}>
              <span class="ic"><Icon name={asIcon(t.icon, 'box')} size={14} /></span>
              <span class="tb">
                <span class="tn-row">
                  <span class="tn">{t.name}</span>
                  <Badge label={plural(stepCount(t), 'step')} />
                </span>
                {#if t.description}<span class="ts">{t.description}</span>{/if}
              </span>
            </button>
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
  {#snippet footer()}
    {#if !templatesOnly}<button type="button" class="btn ghost" disabled={busy} onclick={blank}><Icon name="plus" size={13} /> Start blank</button>{/if}
    {#if !templatesOnly}
      {#if recorded}
        <button type="button" class="btn ghost" disabled={busy} onclick={review} data-testid="wf-rec-open-draft"><Icon name="note" size={13} /> Review recorded draft</button>
      {:else}
        <button type="button" class="btn ghost" disabled={busy || recorder.active} onclick={record} data-testid="wf-rec-start"
          title={recorder.active ? 'A recording is already on' : 'Record named actions you take, then review them as a workflow'}><Icon name="dot" size={13} /> Record steps…</button>
      {/if}
      <button type="button" class="btn ghost" disabled={busy} onclick={investigations} data-testid="wf-inv-open"
        title="Saved investigations: evidence, hypotheses and a reviewed handoff"><Icon name="search" size={13} /> Investigations…</button>
    {/if}
    <span class="grow"></span>
    <button type="button" class="btn" onclick={cancel}>Cancel</button>
    {#if !templatesOnly}<button type="button" class="btn primary" disabled={busy || workflowsUi.generating || !workflowsUi.prompt.trim()}
      title={workflowsUi.prompt.trim() ? 'Generate the workflow (⌘↵)' : 'Describe the flow first'} onclick={generate}>
      {#if workflowsUi.generating}<span class="spinner" style="--spinner-size: 11px" aria-hidden="true"></span> Building…{:else}<Icon name="zap" size={13} /> Generate{/if}
    </button>{/if}
  {/snippet}
</Modal>

<style>
  .nw {
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
  }
  label,
  h3 {
    margin: 0;
    font-size: var(--fs-m);
    font-weight: 600;
  }
  h3 {
    margin-block-start: var(--sp-5);
  }
  textarea {
    inline-size: 100%;
    padding: 6px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text);
    font: inherit;
    font-size: var(--fs-m);
    resize: vertical;
  }
  .tpls {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(240px, 1fr));
    gap: var(--sp-3);
  }
  .tpl {
    display: flex;
    gap: var(--sp-4);
    align-items: flex-start;
    min-block-size: 44px;
    padding: var(--sp-4);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    color: var(--text);
    text-align: start;
    cursor: pointer;
  }
  .tpl:hover:not(:disabled) {
    border-color: var(--border-strong);
    background: var(--surface-2);
  }
  .ic {
    flex: none;
    color: var(--text-dim);
  }
  .tpl-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-3);
    margin-block-start: var(--sp-4);
  }
  .tpl-head h3 {
    margin: 0;
  }
  .tpl-search {
    inline-size: 180px;
    padding: 4px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text);
    font: inherit;
    font-size: var(--fs-s);
  }
  .tpl-cats {
    display: flex;
    flex-wrap: wrap;
    gap: var(--sp-1);
  }
  .tn-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-2);
  }
  .tb {
    display: flex;
    flex-direction: column;
    gap: 2px;
    flex: 1;
    min-inline-size: 0;
  }
  .tn {
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .ts {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .grow {
    flex: 1;
  }
</style>
