<script lang="ts">
  import { safeJsonParse } from '../../../lib/safeJson';
  // Start a run (ux.md §7): a form built from the Start step's inputs (else
  // the chat trigger's keys), "Run again with these inputs" pre-filled from an
  // earlier run, what the run will touch and where its result goes — the form
  // is the preview, so Run needs no second confirm. JSON is behind a
  // disclosure, both ways. Run validates the graph, starts the run and opens
  // its page; a refusal stays in the form. A Modal, a bottom sheet on a phone.
  import { tick, untrack, onDestroy } from 'svelte';
  import ReceiptRecovery from '../../../lib/receipts/ReceiptRecovery.svelte';
  import { intended, actionError, recovery } from '../../../lib/receipts/send';
  import { bodyLabel } from '../inspector/variables';
  import { startPreviews } from './startPreviews.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { api } from '../../../lib/api/client';
  import { copyWithToast } from '../../../lib/clipboard';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { announceShown } from '../../../lib/announce.svelte';
  import { router } from '../../../lib/router.svelte';
  import { elapsed } from '../../../lib/statusWords';
  import type { ReviewMode, RunWorkflowReq, Workflow, WorkflowRun, WorkflowValidationIssue } from '../../../lib/api/types';
  import RehearsalModal from './RehearsalModal.svelte';
  import { describeBound, graphSideEffects } from '../sideEffects';
  import { resultDestinations } from '../runInput';
  import { issueBlocks } from '../editor/stepRules';
  import { buildInput, chatOrigin, EXTERNAL_ROUTING_KEYS, fieldValue, fromJson, prefill as prefillState, startFields, startProblem, stripExternalRouting, type FormState } from './startForm';

  interface RecentInputEntry {
    label: string;
    savedAt: number;
    input: Record<string, unknown>;
  }
  const RECENT_PREFIX = 'otto.wf.recentInputs.';
  const DRAFT_PREFIX = 'otto.wf.startDraft.';

  function loadRecentInputs(wfId: string): RecentInputEntry[] {
    try {
      const raw = localStorage.getItem(RECENT_PREFIX + wfId);
      const parsed = safeJsonParse<unknown>(raw, []);
      return Array.isArray(parsed) ? parsed.slice(0, 5) : [];
    } catch {
      return [];
    }
  }
  function saveRecentInput(wfId: string, payload: Record<string, unknown>): void {
    const keys = Object.keys(payload);
    if (!keys.length) return;
    const summary = keys
      .slice(0, 2)
      .map((k) => {
        const v = payload[k];
        const s = typeof v === 'string' ? v : JSON.stringify(v);
        return `${k}: ${s.length > 26 ? `${s.slice(0, 26)}…` : s}`;
      })
      .join(' · ');
    const next: RecentInputEntry[] = [
      { label: summary || 'Run input', savedAt: Date.now(), input: payload },
      ...loadRecentInputs(wfId).filter((r) => JSON.stringify(r.input) !== JSON.stringify(payload)),
    ].slice(0, 5);
    try {
      localStorage.setItem(RECENT_PREFIX + wfId, JSON.stringify(next));
    } catch { /* ignore quota */ }
  }
  function loadDraft(wfId: string): FormState | null {
    try {
      const raw = sessionStorage.getItem(DRAFT_PREFIX + wfId);
      return safeJsonParse<FormState | null>(raw, null);
    } catch {
      return null;
    }
  }
  function saveDraft(wfId: string, state: FormState): void {
    try {
      sessionStorage.setItem(DRAFT_PREFIX + wfId, JSON.stringify(state));
    } catch { /* ignore */ }
  }
  function clearDraft(wfId: string): void {
    try {
      sessionStorage.removeItem(DRAFT_PREFIX + wfId);
    } catch { /* ignore */ }
  }

  interface Props {
    /** The workflow to run; null with `workflows`: the first field picks it. */
    workflow: Workflow | null;
    workflows?: readonly Workflow[];
    /** "Run again with these inputs": the earlier run's input and what it was. */
    prefill?: { input: unknown; from: string; originLabel?: string } | null;
    typicalMs?: number | null;
    /** Before the run starts (the editor saves its changes); false stops it. */
    beforeRun?: () => Promise<boolean>;
    /** "A goal…" in the workflow picker (the goal form). */
    ongoal?: () => void;
    onclose: () => void;
    /** Default: open the new run's page. */
    onstarted?: (run: WorkflowRun) => void;
  }
  let { workflow, workflows = [], prefill = null, typicalMs = null, beforeRun, ongoal, onclose, onstarted }: Props = $props();

  let pickedId = $state(untrack(() => workflow?.id ?? workflows[0]?.id ?? ''));
  let disposed = false;
  onDestroy(() => { disposed = true; });
  const wf = $derived(workflow ?? workflows.find((w) => w.id === pickedId) ?? null);
  const trigger = $derived(wf?.graph.nodes.find((n) => n.kind === 'manual_trigger')?.params ?? {});
  const fields = $derived(startFields(trigger));
  const anyRequired = $derived(fields.some((f) => f.required));

  // Restore a kept draft (e.g. after jumping to fix validation) unless prefill is active.
  let fromRun = $state(untrack(() => !!prefill));
  let form = $state<FormState>({ values: {}, extra: {} });
  let validationFailed = $state(false);
  const recentInputs = $derived(wf ? loadRecentInputs(wf.id) : []);
  let restoredId: string | undefined;
  function restoreSelection(): void {
    const f = fields;
    const id = wf?.id;
    // Save before Run and list refreshes can replace the graph while the
    // modal stays open. Restore once per selection, never over typed edits.
    if (id && id === restoredId) return;
    restoredId = id;
    const p = prefill;
    if (untrack(() => fromRun) && p) {
      form = prefillState(f, p.input);
    } else if (id) {
      form = loadDraft(id) ?? { values: {}, extra: {} };
    } else {
      form = { values: {}, extra: {} };
    }
  }
  $effect.pre(restoreSelection);
  const origin = $derived(fromRun && prefill ? chatOrigin(prefill.input) : null);
  /** "Only this page" (default, also on Run again) or the original thread. */
  let sendTo = $state<'page' | 'origin'>('page');
  const input = $derived(buildInput(fields, form, sendTo === 'origin' ? origin : null));
  const bindings = startPreviews(() => wf, () => input);
  const problem = $derived(startProblem(fields, form, input) ?? bindings.problem);
  async function focusInput(path: string) {
    const key = path.split('.')[1];
    const field = [...(formEl?.querySelectorAll<HTMLElement>('[data-testid]') ?? [])]
      .find(el => el.dataset.testid === 'wf-start-field-' + key);
    if (field) return field.focus();
    jsonOpen = true;
    await tick();
    jsonInputEl?.focus();
  }

  function openRecentMenu(e: MouseEvent): void {
    if (!recentInputs.length) return;
    const items: MenuItem[] = recentInputs.map((r) => ({
      label: r.label,
      icon: 'clock',
      action: () => {
        fromRun = false;
        sendTo = 'page';
        jsonDraft = null;
        jsonError = '';
        form = prefillState(fields, r.input);
      },
    }));
    ctxMenu.showAt(e.currentTarget as HTMLElement, items, { align: 'end' });
  }

  function jumpToFix(): void {
    if (!wf) return;
    saveDraft(wf.id, form);
    onclose();
    router.go(`workflows/${wf.id}`);
  }

  let formEl = $state<HTMLFormElement | null>(null);
  let jsonInputEl = $state<HTMLTextAreaElement | null>(null);

  function onFormKeydown(e: KeyboardEvent): void {
    if ((e.metaKey || e.ctrlKey) && e.key === 'Enter') {
      // Never steal ⌘↵ if another modal/dialog (e.g. confirmer) is stacked above us.
      if (typeof document !== 'undefined') {
        const dialogs = document.querySelectorAll('[role="dialog"]');
        const mine = formEl?.closest('[role="dialog"]');
        if (dialogs.length > 0 && mine && dialogs[dialogs.length - 1] !== mine) return;
      }
      e.preventDefault();
      void run();
    }
  }

  import { THREAD_KINDS, loopSteps } from '../inspector/util';
  import type { WorkflowThreadOptions } from '../../../lib/api/types';
  const steps = $derived(wf?.graph.nodes.flatMap(n => n.kind === 'loop' ? [n, ...loopSteps(n)] : [n]) ?? []);
  const kinds = $derived(new Set(steps.map(step => step?.kind)));
  let reviewMode = $state<'' | ReviewMode>('');
  const fullAccess = $derived(steps.some(step => THREAD_KINDS.includes(step?.kind)
    && ((step.params as WorkflowThreadOptions | null)?.access_mode ?? 'full-access') === 'full-access'));
  const touches = $derived(wf ? graphSideEffects(wf.graph) : []);
  const fixedDest = $derived(resultDestinations(trigger));
  const payloadDest = $derived(resultDestinations(input));

  // JSON: shown from the fields; while typed in, parsed back into them.
  let jsonOpen = $state(false);
  let jsonDraft = $state<string | null>(null);
  let jsonError = $state('');
  let routingStrippedNotice = $state(false);
  const jsonText = $derived(jsonDraft ?? JSON.stringify(input, null, 2));
  function onJson(text: string): void {
    jsonDraft = text;
    const parsed = fromJson(fields, text);
    if ('error' in parsed) {
      routingStrippedNotice = false;
      return void (jsonError = parsed.error);
    }
    jsonError = '';
    if (sendTo === 'origin') {
      routingStrippedNotice = false;
      for (const k of ['result_channel', 'result_chat', 'result_thread']) delete parsed.extra[k];
    } else {
      const hadRouting = EXTERNAL_ROUTING_KEYS.some((k) => k in parsed.extra);
      routingStrippedNotice = hadRouting;
      parsed.extra = stripExternalRouting(parsed.extra);
    }
    form = parsed;
  }
  function onDestinationChange(nextDest: 'page' | 'origin'): void {
    sendTo = nextDest;
    routingStrippedNotice = false;
    if (nextDest === 'page') {
      form = { ...form, extra: stripExternalRouting(form.extra) };
      if (!jsonError) jsonDraft = null;
    }
  }

  /** Picking another workflow: the effect loads that workflow's kept draft. */
  function resetChoices(): void {
    reviewMode = '';
    tried = validationFailed = false;
    error = '';
    fromRun = false;
    sendTo = 'page';
    jsonDraft = null;
    jsonError = '';
    routingStrippedNotice = false;
  }
  function clear(): void {
    if (wf) clearDraft(wf.id);
    resetChoices();
    form = { values: {}, extra: {} };
  }

  let rehearsing = $state(false);
  let busy = $state(false);
  let error = $state('');
  let unresolved = $state.raw<unknown>();
  /** Run was pressed: a missing field is said from now on. */
  let tried = $state(false);
  async function run(): Promise<void> {
    if (rehearsing) return;
    tried = true;
    validationFailed = false;
    if (jsonError) {
      jsonOpen = true;
      await tick();
      jsonInputEl?.focus();
      return;
    }
    if (!wf || problem || busy) return;
    // Snapshot workflow id, graph, and form payload atomically BEFORE awaiting
    // save/validation so mid-flight picker or field edits cannot cause a mismatch.
    const targetId = wf.id;
    const post = intended({ kind: 'workflow', workflow: targetId });
    const targetGraph = $state.snapshot(wf.graph);
    const snapForm = $state.snapshot(form);
    const snapInput = $state.snapshot(input);
    const snapReviewMode = reviewMode;
    busy = true;
    unresolved = undefined;
    error = '';
    try {
      if (beforeRun && !(await beforeRun())) return;
      const check = await api.post<{ valid: boolean; issues?: WorkflowValidationIssue[]; problems?: WorkflowValidationIssue[] }>(
        `/workflows/${targetId}/validate`, { graph: targetGraph });
      // A warning never stops a run (DR-028): count and quote only what does.
      const found = [...(check.problems ?? []), ...(check.issues ?? []).filter((i) => issueBlocks(i, 'run'))];
      if (!check.valid || found.length > 0) {
        const n = Math.max(1, found.length);
        saveDraft(targetId, snapForm);
        validationFailed = true;
        error = `Couldn’t start the run. The workflow has ${n} ${n === 1 ? 'problem' : 'problems'}${found[0] ? `: ${found[0].message}` : ''}.`;
        return;
      }
      const body: RunWorkflowReq = { input: snapInput, ...(snapReviewMode ? { review_mode: snapReviewMode } : {}) };
      const started = await post(() => api.post<WorkflowRun>(`/workflows/${encodeURIComponent(targetId)}/run`, body),
        () => !disposed && wf?.id === targetId);
      if (disposed) return;
      saveRecentInput(targetId, snapInput);
      clearDraft(targetId);
      onclose();
      if (onstarted) onstarted(started);
      else router.go(`workflows/${targetId}/runs/${started.id}`);
    } catch (e) {
      if (recovery(e)) unresolved = e;
      else error = actionError(e, 'Couldn’t start the run') + '. ' + loadErrorText(e);
    } finally {
      busy = false;
    }
  }
</script>

<svelte:window onkeydown={onFormKeydown} />

<Modal title={workflow ? `Run ${workflow.name}` : 'Run a workflow'} width={520} bottom dismissable={!busy} {onclose}>
  <form bind:this={formEl} class="sr" data-testid="wf-start-form" onsubmit={(e) => { e.preventDefault(); void run(); }}>
    <div class="sr-top-tools">
      <button type="button" class="btn small" disabled={!wf || busy || !!jsonError} onclick={() => rehearsing = true}>Rehearse…</button>
      {#if recentInputs.length}
        <button type="button" class="btn small" onclick={openRecentMenu}>Recent inputs ▾</button>
      {/if}
    </div>
    {#if !workflow}
      <label class="sr-field">
        <span class="sr-label">Workflow</span>
        <select value={pickedId} disabled={busy} data-testid="wf-start-workflow" onchange={(e) => {
          // The parent swaps dialogs. Closing first discards the picker props,
          // including the handoff callback, before we can read them.
          if (e.currentTarget.value === '__goal') { ongoal?.(); return; }
          unresolved = undefined;
          pickedId = e.currentTarget.value;
          resetChoices();
        }}>
          {#if ongoal}<option value="__goal">A goal…</option>{/if}
          {#each workflows as w (w.id)}<option value={w.id}>{w.name}</option>{/each}
        </select>
      </label>
    {/if}
    {#if fromRun && prefill}
      <p class="sr-from"><Icon name="refresh" size={12} />Filled from the run of {prefill.from}{' · '}<button type="button" class="sr-link" onclick={clear}>Clear</button></p>
    {/if}

    {#each fields as f (f.key)}
      <label class="sr-field">
        <span class="sr-label">{f.label}{#if (anyRequired && !f.required) || f.hint}<span class="sr-opt">{' · '}{[anyRequired && !f.required ? 'optional' : '', f.hint ?? ''].filter(Boolean).join(', ')}</span>{/if}</span>
        {#if f.multiline}
          <textarea dir="auto" rows="3" data-testid="wf-start-field-{f.key}" placeholder={f.placeholder ?? ''} value={fieldValue(form, f.key)}
            oninput={(e) => { form.values[f.key] = e.currentTarget.value; jsonDraft = null; jsonError = ''; }}></textarea>
        {:else}
          <input dir="auto" type="text" data-testid="wf-start-field-{f.key}" placeholder={f.placeholder ?? ''} value={fieldValue(form, f.key)}
            required={f.required} oninput={(e) => { form.values[f.key] = e.currentTarget.value; jsonDraft = null; jsonError = ''; }} />
        {/if}
      </label>
    {/each}

    {#if kinds.has('review_run')}
      <label class="sr-field">
        <span class="sr-label">Review</span>
        <select bind:value={reviewMode} data-testid="wf-start-review-mode">
          <option value="">Workflow default</option>
          <option value="fan_out">Fan-out</option>
          <option value="orchestrator">Orchestrator</option>
        </select>
      </label>
    {/if}

    <div class="sr-will">
      {#if fullAccess}
        <p><Icon name="shieldOff" size={13} />New threads with Full access can run commands and edit files without asking. Change access in the step settings.</p>
      {/if}
      <strong>What this run could do</strong>
      {#each touches as t, i (`${t.nodeId}:${i}`)}
        <p class:danger={t.danger}><Icon name="external" size={12} />
          <span class="sr-effect">{t.nodeName} · {t.summary}
            {#if t.bound}<span class="sr-bound">{describeBound(t.bound, t.kind)}</span>{/if}
          </span>
        </p>
      {/each}
      {#if kinds.has('script') || THREAD_KINDS.some(kind => kinds.has(kind))}
        <span class="sr-fixed">External calls made inside scripts or agent sessions have an unknown limit.</span>
      {/if}
      {#if touches.some(t => t.bound?.loop)}
        <span class="sr-fixed">Each loop step counts once per iteration before retries. The loop may finish early when its goal is met or time runs out. Extending the budget can raise these limits.</span>
      {/if}
      <label class="sr-dest">
        <Icon name="bell" size={12} /><span class="sr-nowrap">Send the result to:</span>
        <select value={sendTo} data-testid="wf-start-send-to" onchange={(e) => onDestinationChange(e.currentTarget.value as 'page' | 'origin')}>
          <option value="page">Only this page</option>
          {#if origin}<option value="origin">The run’s thread{prefill?.originLabel ? ` in ${prefill.originLabel}` : ''} ({origin.channel === 'slack' ? 'Slack' : 'Telegram'})</option>{/if}
        </select>
      </label>
      {#if payloadDest.length}
        <p class="sr-fixed" data-testid="wf-start-payload-dest">This run will send results to {payloadDest.join(' and ')}.</p>
      {/if}
      {#if fixedDest.length}<p class="sr-fixed">The Start step also posts it to {fixedDest.join(' and ')}.</p>{/if}
    </div>

    {#if bindings.error}
      <LoadState what="saved requests" variant="compact" empty error={bindings.error} onretry={bindings.retry} />
    {:else if bindings.rows.length}
      <details class="sr-bindings" open>
        <summary>Step previews</summary>
        {#each bindings.rows as row (row.id)}
          <div class="sr-preview">
            <strong>{row.title}</strong>
            {#if row.meta} · {row.meta.name} · {bodyLabel(row.meta.mode)}{/if}
            <pre dir="auto">{row.text}</pre>
            {#each row.sources as source (source.path)}
              {#if source.path.startsWith('input.')}
                <button type="button" class="sr-link" onclick={() => void focusInput(source.path)}>{source.name} · {source.path}</button>
              {:else}
                <span>{source.name} · {source.path}</span>
              {/if}
            {/each}
            {#if row.issue}<p class="sr-err">{row.issue}</p>{/if}
          </div>
        {/each}
      </details>
    {/if}

    <details class="sr-json" bind:open={jsonOpen}>
      <summary>
        <span>Input as JSON</span>
        {#if jsonOpen}
          <button
            type="button"
            class="btn small sr-copy-json"
            onclick={(e) => { e.preventDefault(); e.stopPropagation(); void copyWithToast(jsonText, 'Run input JSON'); }}
          >
            <Icon name="copy" size={12} />Copy JSON
          </button>
        {/if}
      </summary>
      {#if jsonOpen}
        <textarea bind:this={jsonInputEl} dir="ltr" rows="8" spellcheck="false" aria-label="Run input (JSON)" data-testid="wf-start-json"
          aria-invalid={jsonError ? 'true' : undefined} aria-describedby={jsonError ? 'wf-start-json-err' : undefined} value={jsonText} oninput={(e) => onJson(e.currentTarget.value)}
          onblur={() => { if (!jsonError) jsonDraft = null; }}></textarea>
        {#if jsonError}<p id="wf-start-json-err" class="sr-err">{jsonError}</p>{/if}
        {#if routingStrippedNotice && sendTo === 'page'}<p class="sr-fixed">External result routing fields were omitted because “Only this page” is selected.</p>{/if}
      {/if}
    </details>
    {#if unresolved}
      <ReceiptRecovery error={unresolved} {onclose} />
    {:else if error || (tried && (jsonError || problem))}
      <p class="sr-err" data-testid="wf-start-error" use:announceShown={{ text: error || jsonError || problem || '', assertive: true }}>
        {error || jsonError || problem}
        {#if validationFailed && wf}
          {' '}<button type="button" class="sr-link" onclick={jumpToFix}>Open workflow to fix (keeps draft)</button>
        {/if}
      </p>
    {/if}
  </form>
  {#snippet footer()}
    <span class="sr-usual">{#if typicalMs}<Icon name="clock" size={12} />Usually about {elapsed(typicalMs)}{/if}</span>
    <button type="button" class="btn" onclick={onclose} disabled={busy}>Cancel</button>
    <button type="button" class="btn primary" data-testid="wf-start-run" title="Run (⌘↵)" disabled={!wf || busy} onclick={() => void run()}>
      <Icon name="play" size={12} />{busy ? 'Starting…' : 'Run'}
    </button>
  {/snippet}
</Modal>

{#if rehearsing && wf}
  <RehearsalModal workflow={wf} {input} onclose={() => rehearsing = false} />
{/if}

<style>
  .sr-bindings { min-inline-size: 0; font-size: var(--fs-s); }
  .sr-bindings summary { cursor: pointer; font-weight: 600; }
  .sr-preview { margin-block-start: var(--sp-3); overflow-wrap: anywhere; }
  .sr-preview pre { font-size: var(--fs-s); white-space: pre-wrap; overflow: auto; max-block-size: 20vh;
    padding: var(--sp-2); background: var(--surface-2); border-radius: var(--radius-s); margin-block: var(--sp-2); }
  .sr-preview :is(span, button) { display: block; text-align: start; white-space: normal; color: var(--text-dim); }
  .sr-preview button { color: var(--accent-text); }
  @media (max-width: 640px) {
    .sr-preview button, .sr-bindings summary { min-block-size: 36px; }
  }

  .sr {
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
  }
  .sr-top-tools {
    display: flex;
    gap: var(--sp-2);
    justify-content: flex-end;
  }
  .sr-field {
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
    min-inline-size: 0;
  }
  .sr-label {
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text);
  }
  .sr-opt {
    font-weight: 400;
    color: var(--text-dim);
  }
  .sr input,
  .sr textarea,
  .sr select {
    inline-size: 100%;
    font: inherit;
    font-size: var(--fs-m);
    padding: 6px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text);
  }
  .sr textarea {
    resize: vertical;
  }
  .sr-json textarea {
    font-family: var(--font-mono);
    font-size: var(--fs-s);
  }
  .sr input:focus,
  .sr textarea:focus,
  .sr select:focus {
    outline: none;
    border-color: var(--accent-text);
    box-shadow: 0 0 0 3px var(--accent-soft-strong);
  }
  .sr-from {
    display: flex;
    align-items: center;
    gap: var(--sp-1);
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .sr-link {
    border: none;
    background: none;
    padding: 0;
    color: var(--accent-text);
    font: inherit;
    cursor: pointer;
  }
  .sr-will {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    padding: var(--sp-3);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface-2);
    font-size: var(--fs-s);
  }
  .sr-will p,
  .sr-dest {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    margin: 0;
    color: var(--text);
  }
  .sr-will p.danger :global(svg) {
    color: var(--warning);
  }
  .sr-dest {
    flex-wrap: wrap;
  }
  .sr-nowrap {
    white-space: nowrap;
  }
  .sr .sr-dest select {
    flex: 1 1 12em;
    inline-size: auto;
    min-inline-size: 0;
    max-inline-size: 22em;
    padding: 2px 6px;
    font-size: var(--fs-s);
  }
  .sr-effect { min-inline-size: 0; overflow-wrap: anywhere; }
  .sr-bound { display: block; color: var(--text-dim); overflow-wrap: anywhere; }
  .sr-fixed {
    color: var(--text-dim);
  }
  .sr-json summary {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    cursor: pointer;
    font-size: var(--fs-s);
    color: var(--text);
  }
  .sr-copy-json {
    margin-inline-start: auto;
  }
  .sr-json textarea {
    margin-block-start: var(--sp-2);
  }
  .sr-err {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--danger);
  }
  .sr-usual {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-1);
    margin-inline-end: auto;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
</style>
