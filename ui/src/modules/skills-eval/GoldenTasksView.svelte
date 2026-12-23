<script lang="ts">
  // Golden tasks: the per-repo evaluation corpus + saved regression cases. Each
  // task is a reusable prompt paired with the commands that decide whether the
  // result is good (test/lint/build) and an optional rubric. From here you can
  // add/edit/delete a task and kick off a single score-only run against the
  // workspace's working tree — the result opens in the run detail via `onopenrun`.
  import { untrack } from 'svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { router } from '../../lib/router.svelte';
  import { defaultAgentProvider } from '../../lib/providers';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { skillsEvalApi } from '../../lib/api/skillsEval';
  import type { GoldenTask, GoldenTaskReq, SkillEval } from '../../lib/api/types';
  import Icon from '../../lib/components/Icon.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { toastError } from '../../lib/toastError';
  import { keepIfSame } from '../../lib/quietRead';
  import { editedRow } from '../../lib/heldRow.svelte';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import ChangedElsewhere from '../../lib/components/ChangedElsewhere.svelte';

  let { onopenrun }: { onopenrun?: (e: SkillEval) => void } = $props();

  let tasks: GoldenTask[] = $state.raw([]);
  let loading = $state(true);
  // Inline load failure + Retry (a failed load used to fall through to the
  // "No golden tasks" empty state, which reads as "you have none").
  let loadError: string | null = $state(null);
  let runningId: string | null = $state(null);

  // Inline create/edit form. `editingId === null` while creating.
  let showForm = $state(false);
  let editingId: string | null = $state(null);
  let saving = $state(false);
  let formGeneration = 0;
  let fName = $state('');
  let fPrompt = $state('');
  let fSkill = $state('');
  let fTest = $state('');
  let fLint = $state('');
  let fBuild = $state('');
  let fRubric = $state('');
  let fTags = $state('');
  let fEnabled = $state(true);
  let initialSnapshot = $state('');

  function currentSnapshot(): string {
    return JSON.stringify([
      (fName ?? '').trim(),
      (fPrompt ?? '').trim(),
      (fSkill ?? '').trim(),
      (fTest ?? '').trim(),
      (fLint ?? '').trim(),
      (fBuild ?? '').trim(),
      (fRubric ?? '').trim(),
      (fTags ?? '').trim(),
      fEnabled ?? true,
    ]);
  }

  /** The part of a saved task the form edits. */
  const taskText = (t: GoldenTask): string =>
    JSON.stringify([t.name, t.prompt, t.skill, t.test_cmd, t.lint_cmd, t.build_cmd ?? '', t.rubric, t.tags ?? [], t.enabled ?? true]);

  function isFormDirty(): boolean {
    if (!showForm) return false;
    return currentSnapshot() !== initialSnapshot;
  }

  // UX #128: preserve unsaved golden task drafts across workspace switches and
  // guard Evaluator tab / route switches via router.guard().
  interface GoldenDraft {
    editingId: string | null;
    fName: string;
    fPrompt: string;
    fSkill: string;
    fTest: string;
    fLint: string;
    fBuild: string;
    fRubric: string;
    fTags: string;
    fEnabled: boolean;
    initialSnapshot: string;
  }
  const draftsByWs = new Map<string, GoldenDraft>();
  let activeWs = '';

  $effect(() => router.guard(() => confirmDiscardForm()));

  // Reload whenever the active workspace changes.
  $effect(() => {
    const wsId = ws.currentId ?? '';
    untrack(() => {
      if (activeWs && activeWs !== wsId && showForm && isFormDirty()) {
        draftsByWs.set(activeWs, {
          editingId,
          fName,
          fPrompt,
          fSkill,
          fTest,
          fLint,
          fBuild,
          fRubric,
          fTags,
          fEnabled,
          initialSnapshot,
        });
        toasts.info('Saved golden task draft', 'Switch back to that workspace to resume editing.');
      } else if (activeWs && activeWs !== wsId) {
        draftsByWs.delete(activeWs);
      }
      activeWs = wsId;
      // UX #127: clear previous workspace's rows immediately so a failed load
      // in workspace B never leaves workspace A's tasks editable/actionable.
      tasks = [];
      loadError = null;
      const saved = wsId ? draftsByWs.get(wsId) : undefined;
      if (saved) {
        draftsByWs.delete(wsId);
        formGeneration++;
        editingId = saved.editingId;
        fName = saved.fName;
        fPrompt = saved.fPrompt;
        fSkill = saved.fSkill;
        fTest = saved.fTest;
        fLint = saved.fLint;
        fBuild = saved.fBuild;
        fRubric = saved.fRubric;
        fTags = saved.fTags;
        fEnabled = saved.fEnabled;
        initialSnapshot = saved.initialSnapshot;
        showForm = true;
      } else {
        showForm = false;
        editingId = null;
      }
      if (wsId) {
        void load(wsId);
      } else {
        loading = false;
      }
    });
  });

  let listGeneration = 0;
  const deletingIds = new Set<string>();
  let destroyed = false;
  $effect(() => () => {
    destroyed = true;
    listGeneration++;
  });
  // Tasks added, edited or deleted in another window or saved by a run.
  useResourceSync({ kinds: ['golden_task'], ignoreOwn: true, workspaceId: () => ws.currentId, refetch: () => ws.currentId && load(ws.currentId, true) });
  const edited = editedRow({
    rows: () => tasks,
    id: () => (showForm ? editingId : null),
    text: taskText,
    dirty: () => isFormDirty() || saving,
    refill: (t) => fillForm(t),
    close: () => closeForm(),
  });

  async function load(wsId: string, quiet = false): Promise<void> {
    const generation = ++listGeneration;
    if (!quiet) { loading = true; loadError = null; }
    try {
      const next = await skillsEvalApi.listGolden(wsId);
      if (ws.currentId !== wsId || generation !== listGeneration) return;
      tasks = keepIfSame(tasks, next);
      loadError = null;
    } catch (e) {
      if (ws.currentId === wsId && generation === listGeneration && !(quiet && tasks.length)) {
        tasks = [];
        loadError = loadErrorText(e);
      }
    } finally {
      if (ws.currentId === wsId && generation === listGeneration) loading = false;
    }
  }

  // Group by repo so a workspace with several repos reads cleanly.
  const groups = $derived.by(() => {
    const map = new Map<string, GoldenTask[]>();
    for (const t of edited.rows) {
      const key = t.repo_key || '';
      const arr = map.get(key) ?? [];
      arr.push(t);
      map.set(key, arr);
    }
    return [...map.entries()].map(([repoKey, items]) => ({ repoKey, items }));
  });

  function repoLabel(key: string): string {
    if (!key) return 'Unknown repository';
    return key === ws.currentId ? 'This workspace' : key;
  }

  function truncate(s: string, n = 140): string {
    return s.length > n ? `${s.slice(0, n).trimEnd()}…` : s;
  }

  function resetFields(): void {
    formGeneration++;
    fName = '';
    fPrompt = '';
    fSkill = '';
    fTest = '';
    fLint = '';
    fBuild = '';
    fRubric = '';
    fTags = '';
    fEnabled = true;
    initialSnapshot = currentSnapshot();
  }

  async function confirmDiscardForm(): Promise<boolean> {
    if (!isFormDirty()) return true;
    return confirmer.ask('You have unsaved changes to this golden task. Discard them?', {
      title: 'Discard unsaved changes?',
      confirmLabel: 'Discard',
      cancelLabel: 'Keep editing',
      danger: true,
    });
  }

  async function toggleCreate(): Promise<void> {
    if (showForm && editingId === null) {
      await cancelForm();
      return;
    }
    const workspace = ws.currentId;
    if (!(await confirmDiscardForm()) || workspace !== ws.currentId) return;
    editingId = null;
    resetFields();
    showForm = true;
  }

  async function openEdit(t: GoldenTask): Promise<void> {
    if (editingId === t.id) return;
    if (!(await confirmDiscardForm()) || t.workspace_id !== ws.currentId) return;
    formGeneration++;
    editingId = t.id;
    fillForm(t);
    showForm = true;
  }

  function fillForm(t: GoldenTask): void {
    fName = t.name;
    fPrompt = t.prompt;
    fSkill = t.skill;
    fTest = t.test_cmd;
    fLint = t.lint_cmd;
    fBuild = t.build_cmd ?? '';
    fRubric = t.rubric;
    fTags = (t.tags ?? []).join(', ');
    fEnabled = t.enabled ?? true;
    initialSnapshot = currentSnapshot();
  }

  function closeForm(): void {
    showForm = false;
    editingId = null;
    resetFields();
  }

  async function cancelForm(): Promise<void> {
    const workspace = ws.currentId;
    if (!(await confirmDiscardForm()) || workspace !== ws.currentId) return;
    closeForm();
  }

  async function submit(): Promise<void> {
    const wsId = ws.currentId;
    if (!wsId || saving) return;
    // Save stays disabled until both are filled (see canSave).
    if (!fName.trim() || !fPrompt.trim()) return;
    const id = editingId;
    if (id) {
      const existing = tasks.find((t) => t.id === id);
      if (existing?.workspace_id && existing.workspace_id !== wsId) return;
    }
    const generation = formGeneration;
    const submitted = currentSnapshot();
    saving = true;
    const rawBuild = typeof fBuild === 'string' ? fBuild.trim() : '';
    // Deduped: the list keys chips by position, but a repeated tag is still noise.
    const rawTags = typeof fTags === 'string' ? [...new Set(fTags.split(',').map((s) => s.trim()).filter(Boolean))] : undefined;
    const body: GoldenTaskReq = {
      name: fName.trim(),
      prompt: fPrompt.trim(),
      skill: fSkill.trim() || undefined,
      test_cmd: fTest.trim() || undefined,
      lint_cmd: fLint.trim() || undefined,
      ...(rawBuild ? { build_cmd: rawBuild } : {}),
      rubric: fRubric.trim() || undefined,
      ...(rawTags && rawTags.length > 0 ? { tags: rawTags } : {}),
      ...(id && typeof fEnabled === 'boolean' ? { enabled: fEnabled } : {}),
    };
    try {
      let savedId = id;
      if (id) {
        const updated = await skillsEvalApi.updateGolden(id, body);
        if (ws.currentId !== wsId) return;
        tasks = tasks.map((t) => (t.id === updated.id ? updated : t));
        toasts.success('Golden task updated', updated.name);
      } else {
        const created = await skillsEvalApi.createGolden(wsId, body);
        if (ws.currentId !== wsId) return;
        savedId = created.id;
        tasks = [created, ...tasks.filter(t => t.id !== created.id)];
        toasts.success('Golden task added', created.name);
      }
      if (generation !== formGeneration) return;
      if (currentSnapshot() === submitted) closeForm();
      else {
        // Keep typing that happened during the write. The next Save must
        // update the newly created task, not create a second one.
        editingId = savedId;
        initialSnapshot = submitted;
        edited.rebase();
      }
    } catch (e) {
      toastError('Couldn’t save the golden task', e);
    } finally {
      saving = false;
    }
  }

  async function run(t: GoldenTask, mode: 'generate' | 'score_only' = t.skill.trim() ? 'generate' : 'score_only'): Promise<void> {
    if (runningId) return;
    const workspace = ws.currentId;
    if (t.workspace_id && t.workspace_id !== workspace) return;
    runningId = t.id;
    try {
      const req = mode === 'generate'
        ? { mode: 'generate', provider: defaultAgentProvider() }
        : { mode: 'score_only', target: { kind: 'working' as const } };
      const result = await skillsEvalApi.runGolden(t.id, req);
      if (ws.currentId !== workspace) return;
      onopenrun?.(result);
      toasts.success(
        mode === 'generate' ? 'Agent evaluation started' : 'Score-only check started',
        mode === 'generate'
          ? `Running “${t.name}” with ${t.skill} in an isolated worktree.`
          : `Running test/lint checks for “${t.name}” against the working tree (no agent; build command and rubric aren’t executed).`,
      );
    } catch (e) {
      toastError('Couldn’t run the golden task', e);
    } finally {
      runningId = null;
    }
  }

  async function remove(t: GoldenTask): Promise<void> {
    if (
      t.workspace_id !== ws.currentId ||
      (typeof deletingIds !== 'undefined' && deletingIds.has(t.id)) ||
      (typeof destroyed === 'boolean' && destroyed)
    ) return;
    if (!(await confirmer.ask(`Delete golden task “${t.name}”? This cannot be undone.`, { title: 'Delete golden task' }))) return;
    if (
      t.workspace_id !== ws.currentId ||
      (typeof deletingIds !== 'undefined' && deletingIds.has(t.id)) ||
      (typeof destroyed === 'boolean' && destroyed)
    ) return;
    const workspace = t.workspace_id;
    if (typeof deletingIds !== 'undefined') deletingIds.add(t.id);
    try {
      await skillsEvalApi.deleteGolden(t.id);
      if ((typeof destroyed === 'boolean' && destroyed) || ws.currentId !== workspace) return;
      tasks = tasks.filter((x) => x.id !== t.id);
      if (editingId === t.id) closeForm();
      toasts.success('Golden task deleted', t.name);
    } catch (e) {
      if (!(typeof destroyed === 'boolean' && destroyed)) toastError('Couldn’t delete the golden task', e);
    } finally {
      if (typeof deletingIds !== 'undefined') deletingIds.delete(t.id);
    }
  }

  const canSave = $derived(!saving && edited.change !== 'deleted' && fName.trim().length > 0 && fPrompt.trim().length > 0);
</script>

<div class="gt" data-testid="golden-tasks">
  <!-- The Evaluator tab already names the view; the header row says what a
       golden task is and holds the one primary action. -->
  <header class="gt-head">
    <p class="gt-hint">
      Reusable, per-repo evaluation cases — a prompt plus a test command. Failed evaluations can be
      saved here as regression cases.
    </p>
    <!-- While the list is empty its EmptyState owns the one "New" action; while
         the form is open, the form's submit button is the only primary CTA. -->
    {#if tasks.length > 0 || showForm}
      <button
        class="btn small"
        class:primary={!showForm}
        data-testid="golden-new-btn"
        onclick={() => void toggleCreate()}
        disabled={!ws.currentId}
        aria-expanded={showForm && editingId === null}
      >
        <Icon name="plus" size={12} /> New golden task
      </button>
    {/if}
  </header>

  {#if showForm}
    <form class="gt-form card" onsubmit={(e: SubmitEvent) => { e.preventDefault(); void submit(); }}>
      <div class="gt-form-head">
        <h3 class="gt-form-title">{editingId ? 'Edit golden task' : 'New golden task'}</h3>
        <span class="grow"></span>
        <button type="button" class="icon-btn" onclick={() => void cancelForm()} title="Close form" aria-label="Close form">
          <Icon name="x" size={14} />
        </button>
      </div>

      <label class="field-label" for="gt-name">Name</label>
      <input dir="auto"
        id="gt-name"
        class="input"
        data-testid="golden-name"
        placeholder="e.g. Add a player bonus-balance endpoint"
        bind:value={fName}
      />

      <label class="field-label" for="gt-prompt">Prompt</label>
      <textarea dir="auto"
        id="gt-prompt"
        class="grow input"
        style:--min-rows={5}
        data-testid="golden-prompt"
        placeholder="What the agent should implement…"
        bind:value={fPrompt}
      ></textarea>

      <div class="gt-grid">
        <div>
          <label class="field-label" for="gt-skill">Skill</label>
          <input dir="auto" id="gt-skill" class="input" placeholder="skill name (optional)" bind:value={fSkill} />
        </div>
        <div>
          <label class="field-label" for="gt-test">Test command</label>
          <input dir="auto"
            id="gt-test"
            class="input"
            data-testid="golden-test-cmd"
            placeholder="cargo test · npm test"
            bind:value={fTest}
          />
        </div>
        <div>
          <label class="field-label" for="gt-lint">Lint command</label>
          <input dir="auto" id="gt-lint" class="input" placeholder="cargo clippy · npm run check" bind:value={fLint} />
        </div>
        <div>
          <label class="field-label" for="gt-build">Build command</label>
          <input dir="auto" id="gt-build" class="input" placeholder="cargo build · npm run build (optional)" bind:value={fBuild} />
        </div>
        <div>
          <label class="field-label" for="gt-tags">Tags</label>
          <input dir="auto" id="gt-tags" class="input" placeholder="regression, auth (optional)" bind:value={fTags} />
        </div>
      </div>

      <label class="field-label" for="gt-rubric">Rubric</label>
      <textarea dir="auto"
        id="gt-rubric"
        class="grow input"
        style:--min-rows={4}
        placeholder="How to judge a passing result (optional)"
        bind:value={fRubric}
      ></textarea>

      <ChangedElsewhere change={edited.change} noun="golden task" />
      <div class="gt-form-actions">
        <span class="grow"></span>
        <button type="button" class="btn small ghost" onclick={() => void cancelForm()}>Cancel</button>
        <button type="submit" class="btn small primary" data-testid="golden-save" disabled={!canSave}>
          {saving ? 'Saving…' : editingId ? 'Save changes' : 'Add golden task'}
        </button>
      </div>
    </form>
  {/if}

  <div class="gt-body">
    {#if !ws.currentId}
      <EmptyState icon="zap" title="No workspace selected" body="Pick a workspace to manage its golden tasks." />
    {:else if (loading || loadError) && tasks.length === 0}
      <LoadState what="golden tasks" {loading} error={loadError} empty={true} onretry={() => ws.currentId && load(ws.currentId)} />
    {:else if tasks.length === 0}
      {#if !showForm}
      <EmptyState
        icon="target"
        title="No golden tasks yet"
        body="A golden task is a repo-specific prompt plus a test command — a fixed case to score skills against, run after run."
        actionLabel="New golden task"
        actionIcon="plus"
        onaction={toggleCreate}
      />
      {/if}
    {:else}
      {#each groups as g (g.repoKey)}
        <section class="gt-group">
          <h3 class="gt-group-head">
            <Icon name="folder" size={12} />
            {repoLabel(g.repoKey)}
            <span class="gt-count">{g.items.length}</span>
          </h3>
          {#each g.items as t (t.id)}
            <article class="gt-card" data-testid="golden-card" class:disabled={!t.enabled}>
              <div class="gt-card-top">
                <span class="gt-name" title={t.name}>{t.name}</span>
                {#if t.origin === 'regression'}
                  <span class="gt-badge regression" data-testid="golden-regression-badge">Regression</span>
                {/if}
                {#if !t.enabled}<span class="gt-badge muted">Disabled</span>{/if}
                <span class="grow"></span>
                <div class="gt-actions">
                  {#if t.skill.trim()}
                    <button
                      class="btn small gt-run"
                      data-testid="golden-run"
                      onclick={() => run(t, 'generate')}
                      disabled={runningId !== null}
                      title={runningId !== null && runningId !== t.id ? 'Another golden task is starting…' : `Run an agent with skill “${t.skill}” in an isolated worktree`}
                    >
                      <Icon name="play" size={12} /> {runningId === t.id ? 'Starting…' : 'Run agent'}
                    </button>
                  {/if}
                  <button
                    class="btn small ghost gt-run"
                    data-testid={t.skill.trim() ? 'golden-score-only' : 'golden-run'}
                    onclick={() => run(t, 'score_only')}
                    disabled={runningId !== null}
                    title={runningId !== null && runningId !== t.id ? 'Another golden task is starting…' : 'Score-only: runs test and lint checks against the working tree (no agent; build command and rubric are not run)'}
                  >
                    <Icon name="check" size={12} /> {runningId === t.id && !t.skill.trim() ? 'Running…' : 'Score checks'}
                  </button>
                  <button class="btn small ghost" onclick={() => openEdit(t)}>
                    <Icon name="edit" size={12} /> Edit
                  </button>
                  <button class="icon-btn" onclick={() => remove(t)} title="Delete golden task" aria-label="Delete golden task {t.name}">
                    <Icon name="trash" size={14} />
                  </button>
                </div>
              </div>

              <div class="gt-meta">
                {#if t.skill}<span class="gt-pill"><Icon name="zap" size={12} /> {t.skill}</span>{/if}
                {#if t.test_cmd}<code class="gt-code" title={t.test_cmd}>{t.test_cmd}</code>{/if}
              </div>

              {#if t.prompt}<p class="gt-prompt">{truncate(t.prompt)}</p>{/if}

              {#if t.tags.length > 0}
                <div class="gt-tags">
                  {#each t.tags as tag, i (i)}
                    <span class="gt-tag"><Icon name="tag" size={12} /> {tag}</span>
                  {/each}
                </div>
              {/if}
            </article>
          {/each}
        </section>
      {/each}
    {/if}
  </div>
</div>

<style>
  .gt {
    height: 100%;
    overflow-y: auto;
    padding: 16px 20px 60px;
    display: flex;
    flex-direction: column;
    gap: 12px;
    box-sizing: border-box;
  }
  .gt-head {
    display: flex;
    align-items: center;
    gap: 12px;
  }
  .grow:not(textarea) {
    flex: 1;
  }
  .gt-hint {
    flex: 1;
    min-width: 0;
    margin: 0;
    font-size: var(--fs-s);
    line-height: 1.45;
    color: var(--text-dim);
  }
  /* Same field-label style as every other Otto form (app.css .field > label). */
  .field-label {
    font-size: var(--fs-s);
    font-weight: 500;
    color: var(--text-dim);
  }
  .gt-form-title {
    margin: 0;
    font-size: var(--fs-m);
    font-weight: 600;
  }

  /* Form */
  .gt-form {
    padding: 12px 14px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .gt-form-head {
    display: flex;
    align-items: center;
    margin-bottom: 2px;
  }
  .gt-grid {
    display: grid;
    grid-template-columns: 1fr 1fr 1fr;
    gap: 10px;
  }
  .gt-grid > div {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-width: 0;
  }
  .gt-form-actions {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-top: 6px;
  }
  textarea.input {
    resize: vertical;
  }

  /* Groups + cards */
  .gt-body {
    display: flex;
    flex-direction: column;
    gap: 16px;
  }
  .gt-group {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .gt-group-head {
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 0;
    font-size: var(--fs-xs);
    font-weight: 600;
    letter-spacing: .06em;
    text-transform: uppercase;
    color: var(--text-dim);
  }
  .gt-count {
    font-weight: 600;
    color: var(--text-dim);
    background: color-mix(in srgb, var(--text-dim) 12%, transparent);
    border-radius: 999px;
    padding: 0 6px;
    font-size: var(--fs-xs);
  }
  .gt-card {
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    padding: 10px 12px;
    display: flex;
    flex-direction: column;
    gap: 6px;
    background: var(--surface);
  }
  .gt-card.disabled {
    opacity: var(--disabled-opacity);
  }
  .gt-card-top {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .gt-name {
    min-width: 0;
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--text);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .gt-actions {
    display: flex;
    align-items: center;
    gap: 4px;
    flex-shrink: 0;
  }
  .gt-badge {
    font-size: var(--fs-xs);
    font-weight: 500;
    padding: 2px 8px;
    border-radius: 999px;
    flex-shrink: 0;
  }
  .gt-badge.regression {
    color: var(--warning);
    background: var(--warning-soft);
    border: 1px solid color-mix(in srgb, var(--warning) 35%, transparent);
  }
  .gt-badge.muted {
    color: var(--text-dim);
    background: color-mix(in srgb, var(--text-dim) 12%, transparent);
    border: 1px solid var(--border);
  }
  .gt-meta {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
  }
  .gt-pill {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    border: 1px solid var(--border);
    border-radius: 999px;
    padding: 1px 8px;
  }
  .gt-code {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    color: var(--text);
    background: color-mix(in srgb, var(--text-dim) 10%, transparent);
    border-radius: var(--radius-s);
    padding: 1px 6px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-width: 100%;
  }
  .gt-prompt {
    margin: 0;
    font-size: var(--fs-s);
    line-height: 1.5;
    color: var(--text-dim);
  }
  .gt-tags {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }
  .gt-tag {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  @media (max-width: 640px) {
    .gt {
      padding: 12px 14px 40px;
    }
    .gt-head {
      flex-wrap: wrap;
    }
    .gt-grid {
      grid-template-columns: minmax(0, 1fr);
    }
  }
</style>
