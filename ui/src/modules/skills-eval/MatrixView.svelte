<script lang="ts">
  import { getDateTimeFormat } from '../../lib/intlCache';
  const MX_TIME_FMT = getDateTimeFormat(undefined, { year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: '2-digit', second: '2-digit' });
  const fmtMxTime = (ts: string): string => { const d = new Date(ts); return Number.isNaN(d.getTime()) ? ts : MX_TIME_FMT.format(d); };
  // Matrix rows are prompts, columns are provider and skill pairs.
  import { untrack } from 'svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { skillsEvalApi } from '../../lib/api/skillsEval';
  import Icon from '../../lib/components/Icon.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { announceShown } from '../../lib/announce.svelte';
  import { toastError } from '../../lib/toastError';
  import StatusBadge from '../../lib/components/StatusBadge.svelte';
  import { runStatus, sentenceCase } from '../../lib/status';
  import { rel } from '../../lib/stores/now.svelte';
  import { plural } from '../../lib/plural';
  import { pagePollWhileVisible } from '../../lib/pagePoll.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  const pageActive = usePageActive();
  import ListDetail from '../../lib/components/side/ListDetail.svelte';
  import ListPane from '../../lib/components/side/ListPane.svelte';
  import type { EvalMatrix, MatrixCell, MatrixPrompt, SkillSourceReq, StartMatrixReq } from '../../lib/api/types';
  import { agentProviders, defaultAgentProvider, harnessLabel } from '../../lib/providers';
  import MatrixSkillPicker from './MatrixSkillPicker.svelte';
  import EvalSync from './EvalSync.svelte';
  import { firstDuplicate } from './matrixForm';
  import { keepIfSame } from '../../lib/quietRead';
  import { useResourceSync } from '../../lib/resourceSync.svelte';

  let { onopenrun }: { onopenrun?: (evalId: string) => void } = $props();

  let matrices: EvalMatrix[] = $state.raw([]);
  let loading = $state(true);
  // Inline list-load failure + Retry (instead of a toast over "No matrices yet").
  let loadError: string | null = $state(null);
  let selected: EvalMatrix | null = $state(null);
  let selectedId: string | null = $state(null);
  let showForm = $state(false);
  let creating = $state(false);
  /** Phone: the open matrix / New form is pushed over the list. */
  let phoneOpen = $state(false);
  let detailError: string | null = $state(null);
  let detailLoading = $state(false);
  let pollError: string | null = $state(null);


  // --- New-matrix form fields --------------------------------------------
  let fName = $state('');
  const providerOpts = $derived(agentProviders());
  let fProviders = $state<string[]>([defaultAgentProvider()]);
  function toggleProvider(p: string): void {
    fProviders = fProviders.includes(p) ? fProviders.filter((x) => x !== p) : [...fProviders, p];
  }
  let fSkills = $state<SkillSourceReq[]>([]);
  let fMode = $state<'generate' | 'score_only'>('generate');
  let fTestCmd = $state('');
  let fPrompts: MatrixPrompt[] = $state([{ label: '', task: '' }]);

  // Load the workspace's matrices whenever the active workspace changes.
  let workspaceGen = 0;
  let listGeneration = 0;
  let detailGeneration = 0;
  function switchWorkspace(wsId: string | null): void {
    ++workspaceGen;
    ++listGeneration;
    ++detailGeneration;
    detailLoading = false;
    // A workspace switch drops the previous workspace's open matrix & rail immediately.
    matrices = [];
    loadError = null;
    detailError = null;
    pollError = null;
    showForm = false;
    selected = null;
    selectedId = null;
    fName = fTestCmd = '';
    fPrompts = [{ label: '', task: '' }];
    fProviders = [untrack(defaultAgentProvider)];
    fMode = 'generate';
    fSkills = [];
    phoneOpen = true;
    if (wsId) void loadList(wsId);
    else loading = false;
  }
  $effect(() => switchWorkspace(ws.currentId));

  // Matrices started or stopped elsewhere (EvalSync adds the cells that settle).
  useResourceSync({ kinds: ['eval_matrix'], ignoreOwn: true, workspaceId: () => ws.currentId, refetch: () => ws.currentId && sync(ws.currentId) });
  async function sync(wsId: string): Promise<void> {
    await Promise.all([loadList(wsId, true), selectedId ? refreshSelected(selectedId, true) : null]);
  }

  async function loadList(wsId: string, quiet = false): Promise<void> {
    const generation = ++listGeneration;
    if (!quiet) { loading = true; loadError = null; }
    try {
      const next = await skillsEvalApi.listMatrices(wsId);
      if (ws.currentId !== wsId || generation !== listGeneration) return;
      matrices = keepIfSame(matrices, next);
      // Open on the newest matrix rather than an empty "pick one" pane.
      if (!showForm && selectedId === null && matrices.length > 0) void selectMatrix(matrices[0].id);
    } catch (e) {
      if (ws.currentId === wsId && generation === listGeneration && !(quiet && matrices.length)) loadError = loadErrorText(e);
    } finally {
      if (ws.currentId === wsId && generation === listGeneration) loading = false;
    }
  }

  async function selectMatrix(id: string, wg = workspaceGen): Promise<void> {
    const wsId = ws.currentId;
    const request = ++detailGeneration;
    selectedId = id;
    showForm = false;
    phoneOpen = true;
    detailError = null;
    pollError = null;
    if (selected?.id !== id) selected = null;
    detailLoading = true;
    try {
      const m = await skillsEvalApi.getMatrix(id);
      if (wg !== workspaceGen || ws.currentId !== wsId || request !== detailGeneration) return;
      if (selectedId === id) selected = m;
      syncListEntry(m);
    } catch (e) {
      if (wg !== workspaceGen || ws.currentId !== wsId || request !== detailGeneration) return;
      if (selectedId === id) detailError = loadErrorText(e);
    } finally {
      if (request === detailGeneration && wg === workspaceGen) detailLoading = false;
    }
  }

  /** Leave the form: back to the matrix that was open, else the newest one. */
  function closeForm(): void {
    showForm = false;
    const id = selectedId ?? matrices[0]?.id;
    if (id) void selectMatrix(id);
  }

  function syncListEntry(m: EvalMatrix): void {
    matrices = matrices.map((x) => (x.id === m.id ? m : x));
  }

  // Poll the selected matrix while it's running. Keyed on a derived primitive so
  // a poll that returns the same id+status does NOT churn the interval.
  const pollKey = $derived.by(() => {
    const s = selected;
    return s && s.status === 'running' ? s.id : null;
  });
  $effect(() => {
    const id = pollKey;
    if (!id) return;
    // No event covers matrix cells: a disciplined poll (in-flight guard,
    // paused while hidden, backoff) instead of a bare interval.
    const p = pagePollWhileVisible(() => refreshSelected(id), { ms: 2500, immediate: false }, pageActive);
    return () => p.stop();
  });

  async function refreshSelected(id: string, quiet = false): Promise<boolean> {
    if (detailLoading || selectedId !== id || showForm) return true;
    const request = ++detailGeneration;
    const wg = workspaceGen;
    const wsId = ws.currentId;
    try {
      const m = await skillsEvalApi.getMatrix(id);
      if (wg !== workspaceGen || ws.currentId !== wsId || request !== detailGeneration) return true;
      pollError = null;
      if (selectedId === id) selected = keepIfSame(selected, m);
      syncListEntry(m);
      return true;
    } catch (e) {
      if (!quiet && wg === workspaceGen && ws.currentId === wsId && request === detailGeneration) {
        pollError = loadErrorText(e);
      }
      return false;
    }
  }

  async function cancel(): Promise<void> {
    if (!selected) return;
    const id = selected.id;
    const workspace = ws.currentId;
    if (!(await confirmer.ask(`Stop the matrix “${selected.name}”? Cells still running are abandoned. Scored cells are kept.`, {
      title: 'Stop matrix', confirmLabel: 'Stop matrix', danger: true,
    }))) return;
    try {
      if (workspace !== ws.currentId || selected?.id !== id) return;
      const m = await skillsEvalApi.cancelMatrix(id);
      if (workspace !== ws.currentId) return;
      if (selectedId === id && !showForm) {
        ++detailGeneration;
        detailLoading = false;
        detailError = pollError = null;
        selected = m;
      }
      syncListEntry(m);
    } catch (e) {
      toastError('Couldn’t stop the matrix', e);
    }
  }

  // --- Form actions ------------------------------------------------------
  function addPrompt(): void {
    fPrompts = [...fPrompts, { label: '', task: '' }];
  }
  function removePrompt(i: number): void {
    fPrompts = fPrompts.filter((_, idx) => idx !== i);
  }
  function openForm(): void {
    ++detailGeneration;
    showForm = true;
    selected = null;
    phoneOpen = true;
  }

  const MAX_MATRIX_CELLS = 64;
  const activeProviders = $derived(providerOpts.filter((p) => fProviders.includes(p)));
  const activePrompts = $derived(
    fPrompts
      .map((p) => ({
        label: p.label.trim() || p.task.trim().slice(0, 48),
        task: p.task.trim(),
      }))
      .filter((p) => p.task.length > 0),
  );
  const cellCount = $derived(activeProviders.length * fSkills.length * activePrompts.length);
  const duplicateSkill = $derived(firstDuplicate(fSkills.map((s) => s.reference)));
  const duplicatePromptLabel = $derived(firstDuplicate(activePrompts.map((p) => p.label)));
  const formValidation = $derived.by(() => {
    if (duplicateSkill) return `Duplicate skill name “${duplicateSkill}” — matrix cells are keyed by skill name, so pick distinct skill names.`;
    if (duplicatePromptLabel) return `Duplicate prompt label “${duplicatePromptLabel}” — give each prompt a distinct label.`;
    if (cellCount > MAX_MATRIX_CELLS)
      return `Too many cells (${cellCount} of ${MAX_MATRIX_CELLS} max) — reduce agents, skills, or prompts.`;
    return '';
  });

  const canCreate = $derived(
    !creating &&
      activeProviders.length > 0 &&
      fSkills.length > 0 &&
      activePrompts.length > 0 &&
      !formValidation,
  );

  // Why "Create matrix" is disabled, for its tooltip.
  const createBlock = $derived.by(() => {
    if (creating) return 'Creating…';
    if (activeProviders.length === 0) return 'Pick at least one agent';
    if (fSkills.length === 0) return 'Pick at least one skill';
    if (activePrompts.length === 0) return 'Add at least one prompt with a task';
    if (formValidation) return formValidation;
    return '';
  });

  async function create(): Promise<void> {
    const wsId = ws.currentId;
    if (!wsId || creating || !canCreate) return;
    const providers = activeProviders;
    const skills = fSkills;
    const prompts: MatrixPrompt[] = activePrompts;

    // Create stays disabled until these hold (see canCreate / createBlock).
    if (providers.length === 0 || skills.length === 0 || prompts.length === 0) return;

    const body: StartMatrixReq = {
      name: fName.trim() || 'Untitled matrix',
      mode: fMode,
      providers,
      skills,
      prompts,
      ...(fMode === 'score_only' ? { target: { kind: 'working' } } : {}),
      test_cmd: fTestCmd.trim() || null,
      iterations: 1,
    };

    const request = detailGeneration;
    const workspace = workspaceGen;
    creating = true;
    try {
      const m = await skillsEvalApi.createMatrix(wsId, body);
      if (ws.currentId !== wsId || workspace !== workspaceGen) return;
      matrices = [m, ...matrices.filter(x => x.id !== m.id)];
      if (showForm && request === detailGeneration) await selectMatrix(m.id);
      toasts.success(
        'Matrix created',
        body.mode === 'generate'
          ? 'Cells are running selected agents and skills in isolated worktrees.'
          : 'Score-only cells are checking the current working tree (no agents run).',
      );
    } catch (e) {
      toastError('Couldn’t create the matrix', e);
    } finally {
      creating = false;
    }
  }

  // --- Grid derivations --------------------------------------------------
  const promptRows = $derived.by<string[]>(() => {
    if (!selected) return [];
    if (selected.prompts.length > 0) return selected.prompts.map((p) => p.label);
    const set = new Set<string>();
    for (const c of selected.cells) set.add(c.prompt);
    return [...set];
  });

  const cols = $derived.by<{ provider: string; skill: string }[]>(() => {
    if (!selected) return [];
    const seen = new Map<string, { provider: string; skill: string }>();
    for (const c of selected.cells) {
      const key = `${c.provider}\u0000${c.skill}`;
      if (!seen.has(key)) seen.set(key, { provider: c.provider, skill: c.skill });
    }
    return [...seen.values()];
  });

  // One pass over the cells builds both lookups; a `cells.find` per <td> and a
  // full scan per row was O(rows × cols × cells) per render (57 ms at 200×5).
  const cellIndex = $derived.by(() => {
    const byKey = new Map<string, MatrixCell>();
    const winners = new Map<string, MatrixCell>();
    for (const c of selected?.cells ?? []) {
      const key = `${c.prompt}\u0000${c.provider}\u0000${c.skill}`;
      if (!byKey.has(key)) byKey.set(key, c); // first match, as `find` did
      if (c.composite_score == null) continue;
      const best = winners.get(c.prompt);
      if (!best || (best.composite_score ?? -Infinity) < c.composite_score) winners.set(c.prompt, c);
    }
    return { byKey, winners };
  });

  function cellAt(prompt: string, provider: string, skill: string): MatrixCell | undefined {
    return cellIndex.byKey.get(`${prompt}\u0000${provider}\u0000${skill}`);
  }

  // eval_id of the winning (max composite) cell within a prompt row.
  // UX #134: never announce a cross-agent/skill winner for a score_only matrix
  // where every cell scored the identical working tree without running agents.
  function rowWinnerId(prompt: string): string | null {
    if (selected?.mode === 'score_only') return null;
    return cellIndex.winners.get(prompt)?.eval_id ?? null;
  }

  function proofClass(status: string | undefined): string {
    switch (status) {
      case 'passed':
        return 'pf-pass';
      case 'failed':
        return 'pf-fail';
      case 'partial':
        return 'pf-partial';
      default:
        return 'pf-none';
    }
  }

</script>

<EvalSync refetch={sync} />
<div class="mx" data-testid="matrix-view">
<ListDetail module="skills-eval" pane="matrices" name="Matrices" open={phoneOpen} onback={() => (phoneOpen = false)} empty={!!ws.currentId && !loading && !loadError && matrices.length === 0}>
  {#snippet list()}
    <!-- The pane's + opens the New matrix form (the form's "Create matrix" is the view's primary). -->
    <ListPane
      count={matrices.length}
      primary={{ icon: 'plus', label: 'New matrix', onclick: openForm, testid: 'matrix-new-btn' }}
      loading={!!ws.currentId && loading && matrices.length === 0}
      error={matrices.length === 0 ? loadError : null}
      onretry={() => ws.currentId && loadList(ws.currentId)}
      testid="matrices-list"
    >
      {#if !ws.currentId}
        <div class="mx-muted">No workspace selected.</div>
      {:else}
        {#each matrices as m (m.id)}
          <div class="side-row two-line" class:selected={!showForm && selectedId === m.id}>
            <button
              type="button"
              class="side-row-main mx-item"
              class:active={!showForm && selectedId === m.id}
              data-side-row
              aria-current={!showForm && selectedId === m.id ? 'true' : undefined}
              onclick={() => selectMatrix(m.id)}
            >
              <span class="side-row-text">
                <span class="mx-item-top">
                  <span class="side-row-title mx-item-name" title={m.name}>{m.name}</span>
                  <span class="mx-dot st-{m.status}" role="img" aria-label={runStatus(m.status).label} title={runStatus(m.status).label}></span>
                </span>
                <span class="side-row-meta mx-item-meta">
                  <span title="{m.providers.length} providers × {m.skills.length} skills × {m.prompts.length} prompts">{m.providers.length} × {m.skills.length} × {m.prompts.length}</span>
                  <span class="grow"></span>
                  <span title={fmtMxTime(m.created_at)}>{rel(m.created_at)}</span>
                </span>
              </span>
            </button>
          </div>
        {/each}
      {/if}
    </ListPane>
  {/snippet}

  <main class="mx-main">
    {#if !ws.currentId}
      <EmptyState icon="grid" title="No workspace selected" body="Pick a workspace to build a matrix." />
    {:else if showForm}
      <div class="mx-form">
        <h2>New matrix</h2>
        <p class="lede">
          {#if fMode === 'generate'}
            A provider × skill × prompt grid — each cell runs its selected agent and skill in an isolated worktree and scores the result.
          {:else}
            Score-only mode checks the current working tree without running the selected agents, skills, or prompts.
          {/if}
        </p>

        <section class="card block">
          <div class="field">
            <label class="field-label" for="mx-name">Name</label>
            <input dir="auto" id="mx-name" class="input" data-testid="matrix-name" placeholder="e.g. Logging skill bake-off" bind:value={fName} />
          </div>
          <div class="field">
            <label class="field-label" for="mx-mode">Execution mode</label>
            <select id="mx-mode" class="input" data-testid="matrix-mode" bind:value={fMode}>
              <option value="generate">Run agents in isolated worktrees (compares agents, skills &amp; prompts)</option>
              <option value="score_only">Score working tree only (no agents — same tree for every cell)</option>
            </select>
          </div>
          <div class="field">
            <span class="field-label" id="mx-prov-lbl">Agents</span>
            <div class="provider-chips" role="group" aria-labelledby="mx-prov-lbl" data-testid="matrix-providers">
              {#each providerOpts as p (p)}
                <label class="chip-toggle" class:on={fProviders.includes(p)}>
                  <input type="checkbox" checked={fProviders.includes(p)} onchange={() => toggleProvider(p)} />
                  <span>{harnessLabel(p)}</span>
                </label>
              {/each}
            </div>
          </div>
          <div class="field">
            <span class="field-label">Skills</span>
            <MatrixSkillPicker wsId={ws.currentId} bind:selected={fSkills} />
          </div>
          <div class="field">
            <label class="field-label" for="mx-test">Test command <span class="hint-inline">optional</span></label>
            <input dir="ltr" id="mx-test" class="input" data-testid="matrix-test-cmd" placeholder="go test ./..." bind:value={fTestCmd} />
          </div>
        </section>

        <section class="card block">
          <div class="block-head">
            <span class="field-label">Prompts</span>
            <span class="grow"></span>
            <button class="btn small" type="button" onclick={addPrompt}>
              <Icon name="plus" size={12} /> Add prompt
            </button>
          </div>
          {#each fPrompts as p, i (i)}
            <div class="prompt">
              <div class="row">
                <input dir="auto" class="input grow" data-testid="matrix-prompt-label" aria-label="Prompt {i + 1} label" placeholder="Happy path" bind:value={p.label} />
                {#if fPrompts.length > 1}
                  <button class="icon-btn" type="button" title="Remove prompt" aria-label="Remove prompt {i + 1}" onclick={() => removePrompt(i)}>
                    <Icon name="trash" size={14} />
                  </button>
                {/if}
              </div>
              <textarea dir="auto"
                class="grow input"
                style:--min-rows={3}
                data-testid="matrix-prompt-task"
                aria-label="Prompt {i + 1} task"
                placeholder="What the agent should do…"
                bind:value={p.task}
              ></textarea>
            </div>
          {/each}
        </section>

        {#if formValidation}
          <p class="mx-form-err" data-testid="matrix-form-error" use:announceShown={{ text: formValidation, assertive: true }}>{formValidation}</p>
        {/if}

        <div class="actions">
          <span class="mx-cell-count" class:over={cellCount > MAX_MATRIX_CELLS} data-testid="matrix-cell-count">
            {activeProviders.length} × {fSkills.length} × {activePrompts.length} = {plural(cellCount, 'cell')} (max {MAX_MATRIX_CELLS})
          </span>
          <span class="grow"></span>
          <button class="btn" type="button" onclick={closeForm}>Cancel</button>
          <button class="btn primary" data-testid="matrix-create" disabled={!canCreate} title={canCreate ? undefined : createBlock} onclick={create}>
            {creating ? 'Creating…' : 'Create matrix'}
          </button>
        </div>
      </div>
    {:else if selectedId && (detailError || !selected)}
      <LoadState
        what="this matrix"
        variant="page"
        loading={detailLoading || !detailError}
        error={detailError}
        empty
        onretry={() => selectedId && selectMatrix(selectedId)}
      />
    {:else if selected}
      <div class="mx-detail">
        <div class="mx-detail-head">
          <div class="mx-detail-title">
            <h2>{selected.name}</h2>
            <span class="mx-sub">
              {selected.mode === 'score_only' ? 'Score only (working tree — no agents ran)' : sentenceCase(selected.mode)} · {selected.repo_key && selected.repo_key !== ws.currentId ? selected.repo_key : 'This workspace'}
            </span>
          </div>
          <span class="grow"></span>
          <StatusBadge status={runStatus(selected.status)} />
          {#if selected.status === 'running'}
            <!-- Red + "…" + confirm: stopping abandons agent cells mid-run. -->
            <button class="btn small danger" type="button" onclick={cancel}>
              <Icon name="stop" size={12} /> Stop matrix…
            </button>
          {/if}
        </div>

        {#if pollError}
          <LoadState what="matrix updates" variant="compact" error={pollError} empty onretry={() => selected && void refreshSelected(selected.id)} />
        {/if}
        {#if cols.length === 0}
          <EmptyState icon="grid" title="No cells yet" body="Cells appear as the matrix begins running." />
        {:else}
          <div class="table-wrap">
            <table data-testid="matrix-grid">
              <thead>
                <tr>
                  <th class="rowlabel" scope="col"><span class="sr-only">Prompt</span></th>
                  {#each cols as col (col.provider + '\u0000' + col.skill)}
                    <th scope="col">
                      <div class="col-prov">{col.provider}</div>
                      <div class="col-skill mono">{col.skill}</div>
                    </th>
                  {/each}
                </tr>
              </thead>
              <tbody>
                {#each promptRows as prompt (prompt)}
                  {@const winnerId = rowWinnerId(prompt)}
                  <tr>
                    <th class="rowlabel" scope="row">{prompt}</th>
                    {#each cols as col (col.provider + '\u0000' + col.skill)}
                      {@const cell = cellAt(prompt, col.provider, col.skill)}
                      <td
                        class="cell"
                        class:winner={cell != null && winnerId != null && cell.eval_id === winnerId}
                        data-testid="matrix-cell"
                      >
                        {#snippet cellBody(c: MatrixCell)}
                          {#if c.composite_score != null}
                            <span class="score">{#if winnerId != null && c.eval_id === winnerId}<Icon name="check" size={12} /><span class="sr-only">Top score: </span>{/if}{c.composite_score.toFixed(0)}</span>
                          {:else}
                            <span class="cell-status">{runStatus(c.status).label}</span>
                          {/if}
                          <span class="proof {proofClass(c.proof_status)}" title="Proof pack status">{sentenceCase(c.proof_status || 'missing')}</span>
                        {/snippet}
                        {#if cell?.eval_id}
                          {@const evalId = cell.eval_id}
                          <button
                            type="button"
                            class="cell-in clickable"
                            title={winnerId != null && cell.eval_id === winnerId ? 'Top score in this row · open this run' : 'Open this run'}
                            onclick={() => onopenrun?.(evalId)}
                          >{@render cellBody(cell)}</button>
                        {:else if cell}
                          <div class="cell-in">{@render cellBody(cell)}</div>
                        {:else}
                          <span class="dash">—</span>
                        {/if}
                      </td>
                    {/each}
                  </tr>
                {/each}
              </tbody>
            </table>
          </div>
        {/if}
      </div>
    {:else}
      <EmptyState
        icon="grid"
        title="No matrices yet"
        body="A matrix scores several providers and skills against the same prompts in one grid, so you can see which combination does best."
        actionLabel="New matrix"
        actionIcon="plus"
        onaction={openForm}
      />
    {/if}
  </main>
</ListDetail>
</div>

<style>
  .mx {
    display: flex;
    height: 100%;
    min-height: 0;
  }
  .mx-muted {
    padding: 16px 8px;
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .sr-only {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
  .mx-item-top {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .mx-item-name {
    flex: 1;
  }
  .mx-item-meta {
    display: flex;
    align-items: center;
    gap: 4px;
  }
  /* Same tones as runStatus / the Runs list: running = info (pulsing), done =
     success, error = danger, cancelled/queued = neutral. */
  .mx-dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    flex-shrink: 0;
    background: var(--status-idle);
  }
  .mx-dot.st-running {
    background: var(--info);
    animation: otto-pulse 1.4s ease-in-out infinite;
  }
  .mx-dot.st-done {
    background: var(--status-working);
  }
  .mx-dot.st-error {
    background: var(--status-exited);
  }
  @media (prefers-reduced-motion: reduce) {
    .mx-dot.st-running {
      animation: none;
    }
  }
  
  .mx-main {
    flex: 1;
    min-width: 0;
    min-height: 0;
    overflow: hidden;
  }

  /* Form */
  .mx-form > :global(*) {
    max-width: 760px;
    width: 100%;
    box-sizing: border-box;
  }
  .mx-form {
    padding: 18px 20px 60px;
    display: flex;
    flex-direction: column;
    gap: 12px;
    height: 100%;
    overflow-y: auto;
    box-sizing: border-box;
  }
  h2 {
    margin: 0;
    font-size: var(--fs-l);
  }
  .lede {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
    line-height: 1.5;
  }
  .block {
    padding: 12px 14px;
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  /* Shared .field (app.css); the block's gap spaces the rows. */
  .field {
    margin-bottom: 0;
    min-width: 0;
  }
  /* Same field-label style as every other Otto form (app.css .field > label). */
  .field-label {
    font-size: var(--fs-s);
    font-weight: 500;
    color: var(--text-dim);
  }
  .hint-inline {
    font-weight: 400;
    font-size: var(--fs-xs);
  }
  .hint-inline::before {
    content: '· ';
  }
  /* Agent picker: the same toggle chips as the evaluation form's validations. */
  .provider-chips {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  .chip-toggle {
    position: relative;
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 2px 8px;
    border: 1px solid var(--border);
    border-radius: 999px;
    font-size: var(--fs-xs);
    cursor: pointer;
    user-select: none;
  }
  .chip-toggle.on {
    background: var(--accent-soft);
    border-color: var(--accent-line);
    color: var(--text);
  }
  .chip-toggle input {
    position: absolute;
    width: 1px;
    height: 1px;
    margin: -1px;
    padding: 0;
    overflow: hidden;
    clip-path: inset(50%);
    border: 0;
  }
  .chip-toggle:has(input:focus-visible) {
    outline: 2px solid color-mix(in srgb, var(--accent-text) 70%, transparent);
    outline-offset: 1px;
  }
  .block-head {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .row {
    display: flex;
    gap: 8px;
    align-items: center;
  }
  .prompt { padding: 10px; display: flex; flex-direction: column; gap: 8px; border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--surface-2); }
  textarea.input { resize: vertical; }
  .actions { display: flex; align-items: center; gap: 8px; padding-top: 4px; flex-wrap: wrap; }
  .mx-cell-count { font-size: var(--fs-xs); color: var(--text-dim); font-variant-numeric: tabular-nums; }
  .mx-cell-count.over { color: var(--danger); font-weight: 600; }
  .mx-form-err { margin: 0; font-size: var(--fs-s); color: var(--danger); }

  /* Detail / grid */
  .mx-detail { padding: 16px 18px 60px; overflow: auto; height: 100%; box-sizing: border-box; }
  .mx-detail-head { display: flex; align-items: center; gap: 10px; margin-bottom: 14px; }
  .mx-detail-title { min-width: 0; }
  .mx-sub { display: block; font-size: var(--fs-xs); color: var(--text-dim); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .table-wrap { overflow-x: auto; }
  table { border-collapse: collapse; width: 100%; font-size: var(--fs-s); }
  th, td { border: 1px solid var(--border); padding: 8px 10px; text-align: center; vertical-align: middle; }
  thead th { background: var(--surface-2); }
  .rowlabel { text-align: start; font-weight: 600; color: var(--text-dim); white-space: nowrap; }
  .col-prov { font-weight: 600; }
  .col-skill { font-size: var(--fs-xs); color: var(--text-dim); }
  .cell-in { display: flex; flex-direction: column; align-items: center; gap: 4px; width: 100%; padding: 2px 0; border: none; border-radius: var(--radius-s); background: transparent; color: inherit; font: inherit; }
  .cell-in.clickable { cursor: pointer; }
  .cell-in.clickable:hover { background: var(--hover); }
  .cell.winner { outline: 2px solid var(--success); outline-offset: -2px; }
  .score { display: inline-flex; align-items: center; gap: 2px; font-weight: 600; font-size: var(--fs-m); }
  .cell.winner .score :global(svg) { color: var(--success); }
  .cell-status { font-size: var(--fs-xs); color: var(--text-dim); }
  .dash { color: var(--text-dim); }
  .proof { font-size: var(--fs-xs); font-weight: 500; padding: 1px 8px; border-radius: 999px; }
  .pf-pass { background: var(--success-soft); color: var(--success); }
  .pf-fail { background: var(--danger-soft); color: var(--danger); }
  .pf-partial { background: var(--warning-soft); color: var(--warning); }
  .pf-none { background: var(--surface-2); color: var(--text-dim); }
  .grow:not(textarea) { flex: 1; }
  .mono { font-family: var(--font-mono); }
</style>
