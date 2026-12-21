<script lang="ts">
  import { onDestroy } from 'svelte';
  import { plural } from '../../lib/plural';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  // The "new evaluation" form: pick a skill (library / provider / a path or
  // archive), describe the task, choose the implementation CLI + iterations,
  // add validation dimensions (each fanned across one or more agent CLIs), and
  // pick the improver agent. Prefilled from the saved defaults (/settings/skill-eval).
  import { guardUnsaved } from '../../lib/leaveGuard';
  import { announceShown } from '../../lib/announce.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { skillsEvalApi } from '../../lib/api/skillsEval';
  import type {
    SkillEvalValidationCfg,
    SkillSourceInfo,
    StartSkillEvalReq,
  } from '../../lib/api/types';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import FolderPicker from '../../lib/components/FolderPicker.svelte';
  import { agentProviders, defaultAgentProvider } from '../../lib/providers';

  interface Props {
    starting: boolean;
    onstart: (req: StartSkillEvalReq) => void;
    /** Pre-select this skill ("Evaluate <skill>" from the Skills tab). `source`
     *  is "library" | "bundled" | a provider name. */
    initialSkill?: { name: string; source: string } | null;
    /** Report unsaved draft state up to SkillsEvalPage so switching runs/views can guard it. */
    ondirty?: (dirty: boolean) => void;
  }
  let { starting, onstart, initialSkill = null, ondirty }: Props = $props();

  // The matching source row: the same copy when listed (a provider copy, or
  // the library), else any copy with that name. Bundled skills aren't eval
  // sources, so a bundled hand-off falls back to the library copy if present.
  function matchSource(list: SkillSourceInfo[], want: { name: string; source: string }): number {
    const isProvider = want.source !== 'library' && want.source !== 'bundled';
    let i = list.findIndex((s) =>
      s.name === want.name && (isProvider ? s.kind === 'provider' && s.provider === want.source : s.kind === 'library'),
    );
    if (i < 0) i = list.findIndex((s) => s.name === want.name);
    return i;
  }

  // Agent CLIs available for implementation / validation / improvement.
  const providerOpts = $derived(agentProviders());

  let sources: SkillSourceInfo[] = $state.raw([]);
  // 'custom' = the path/archive branch; otherwise an index into `sources`.
  let sourceSel = $state<'custom' | number>('custom');
  let customPath = $state('');
  let showPicker = $state(false);

  let task = $state('');
  let implCli = $state(defaultAgentProvider());
  let iterations = $state(2);
  let validatorPasses = $state(1);
  let improverProvider = $state(defaultAgentProvider());
  let baseRef = $state('');
  // Repo-specific commands → scored as tests/lint signals.
  let testCmd = $state('');
  let lintCmd = $state('');
  // Optional metadata persisted through launch for reproducibility & privacy (OT-33.24, OT-33.25).
  let taskLanguage = $state('');
  let taskType = $state('');
  let isPrivateTask = $state(false);
  // Saved defaults (Settings → Skill eval). A blank field falls back to these
  // on the daemon, so the placeholder shows what will actually run.
  let testDefault = $state('');
  let lintDefault = $state('');
  let validations: SkillEvalValidationCfg[] = $state([]);
  // Advanced options (commands, passes, improver, base ref) sit behind a
  // disclosure: most runs only need the skill, the task and validations.
  let advancedOpen = $state(false);
  const advancedSummary = $derived.by(() => {
    const parts: string[] = [];
    const t = testCmd.trim() || testDefault;
    parts.push(t ? `Tests: ${t}` : 'No test command');
    if (Number.isInteger(validatorPasses)) parts.push(`${Math.max(1, Math.floor(validatorPasses))} validation pass${Math.floor(validatorPasses) === 1 ? '' : 'es'}`);
    parts.push(`improver ${improverProvider}`);
    if (baseRef.trim()) parts.push(`from ${baseRef.trim()}`);
    return parts.join(' · ');
  });

  let loaded = $state(false);
  let loadedWs = '';
  let loadSeq = 0;
  let disposed = false;
  onDestroy(() => { disposed = true; loadSeq++; });
  // A failed defaults/sources load is shown inline with Retry: the form would
  // otherwise look ready with no skills and no validations.
  let loadError = $state<string | null>(null);
  // Hand-off target from Skills Lab that wasn't present in `sources` (e.g. an
  // uninstalled bundled skill): show it explicitly instead of silently picking
  // an unrelated skill.
  let missingInitial = $state<{ name: string; source: string } | null>(null);
  // The improver model saved in Settings → Skills evaluator (sent with the run
  // so the setting isn't silently dropped).
  let improverModel = $state('');

  const dirty = $derived(
    task.trim().length > 0 ||
      customPath.trim().length > 0 ||
      testCmd.trim().length > 0 ||
      lintCmd.trim().length > 0 ||
      baseRef.trim().length > 0,
  );
  $effect(() => {
    ondirty?.(dirty);
  });
  $effect(() => () => ondirty?.(false));
  $effect(() => guardUnsaved(() => dirty, { what: 'your evaluation draft' }));

  $effect(() => {
    const targetWs = ws.currentId ?? '';
    if (!loaded || loadedWs !== targetWs) {
      if (loaded && loadedWs !== targetWs) {
        // Workspace switch: never leak the previous workspace's draft into a new repo.
        task = '';
        customPath = '';
        testCmd = '';
        lintCmd = '';
        baseRef = '';
        missingInitial = null;
      }
      loadedWs = targetWs;
      void load(targetWs);
    }
  });

  async function load(wsId = ws.currentId ?? ''): Promise<void> {
    const seq = ++loadSeq;
    loadError = null;
    try {
      const [cfg, src] = await Promise.all([
        skillsEvalApi.getConfig(),
        wsId ? skillsEvalApi.listSources(wsId) : Promise.resolve({ sources: [] }),
      ]);
      if (disposed || seq !== loadSeq) return;
      validations = cfg.validations.map((v) => ({ ...v, providers: [...v.providers] }));
      iterations = cfg.iterations ?? 2;
      validatorPasses = cfg.validator_passes ?? 1;
      testDefault = cfg.default_test_cmd ?? '';
      lintDefault = cfg.default_lint_cmd ?? '';
      sources = src.sources;
      implCli = defaultAgentProvider();
      improverProvider = cfg.improver?.provider || implCli;
      improverModel = cfg.improver?.model ?? '';
      const want = initialSkill ? matchSource(sources, initialSkill) : -1;
      if (initialSkill) {
        if (want >= 0) {
          sourceSel = want;
          missingInitial = null;
        } else {
          // Do not silently pick an unrelated skill when the user asked to
          // evaluate a specific skill that isn't an available eval source.
          missingInitial = initialSkill;
          sourceSel = 'custom';
        }
      } else {
        missingInitial = null;
        sourceSel = sources.length > 0 ? 0 : 'custom';
      }
    } catch (e) {
      if (disposed || seq !== loadSeq) return;
      loadError = loadErrorText(e);
    } finally {
      if (!disposed && seq === loadSeq) loaded = true;
    }
  }

  function addValidation(): void {
    validations = [
      ...validations,
      { name: '', criteria: '', providers: [implCli], model: '' },
    ];
  }
  function removeValidation(i: number): void {
    validations = validations.filter((_, idx) => idx !== i);
  }
  function toggleValProvider(i: number, p: string): void {
    const v = validations[i];
    const has = v.providers.includes(p);
    const next = has ? v.providers.filter((x) => x !== p) : [...v.providers, p];
    validations = validations.map((vv, idx) => (idx === i ? { ...vv, providers: next } : vv));
  }

  // Match the daemon's admission limits before submitting a run.
  function validationError(): string {
    if (!Number.isInteger(iterations) || iterations < 1 || iterations > 10) return 'Choose 1 to 10 whole iterations.';
    if (!Number.isInteger(validatorPasses) || validatorPasses < 1 || validatorPasses > 3) return 'Choose 1 to 3 whole validation passes in Advanced.';
    const names = new Set(validations.map(v => v.name.trim()).filter(Boolean));
    if (names.size < validations.filter(v => v.name.trim()).length) return 'Give each validation a different name.';
    const count = validations.reduce((n, v) => n + Math.max(1, v.providers.length), 0);
    return count > 16 ? 'Choose at most 16 validation agents across all validations.' : '';
  }
  const invalid = $derived(validationError());

  const canStart = $derived(
    !starting &&
      !invalid &&
      loaded &&
      task.trim().length > 0 &&
      implCli.length > 0 &&
      (sourceSel === 'custom' ? customPath.trim().length > 0 : sources.length > 0) &&
      validations.length > 0 &&
      validations.every((v) => v.name.trim() && v.criteria.trim()),
  );

  // Why Start is disabled, for its tooltip (a greyed button with no reason
  // leaves the user hunting through the form).
  const blockReason = $derived.by(() => {
    if (starting) return 'Starting…';
    if (invalid) return invalid;
    if (!loaded) return 'Loading the evaluator defaults…';
    if (sourceSel === 'custom' ? !customPath.trim() : sources.length === 0) return 'Choose the skill under test';
    if (!task.trim()) return 'Describe the task to implement';
    if (validations.length === 0) return 'Add at least one validation';
    if (!validations.every((v) => v.name.trim() && v.criteria.trim())) return 'Every validation needs a name and criteria';
    return '';
  });

  // Rough agent-session count so the user sees the scope before launching.
  // Per iteration: 1 implementation + Σ(validation providers) × passes; plus
  // one improver between iterations (worst case: no early perfect-score exit).
  const estAgents = $derived.by(() => {
    const iters = Math.max(1, Math.floor(iterations));
    const passes = Math.max(1, Math.floor(validatorPasses));
    const valsPerIter = validations.reduce(
      (sum, v) => sum + (v.providers.length > 0 ? v.providers.length : 1) * passes,
      0,
    );
    return iters * (1 + valsPerIter) + Math.max(0, iters - 1);
  });

  function submit(): void {
    if (validationError()) return;
    let source: StartSkillEvalReq['source'];
    if (sourceSel === 'custom') {
      source = { kind: 'path', reference: customPath.trim() };
    } else {
      const s = sources[sourceSel as number];
      source = { kind: s.kind, reference: s.name, provider: s.provider ?? null };
    }
    const req: StartSkillEvalReq = {
      source,
      task: task.trim(),
      impl_cli: implCli,
      iterations: Math.max(1, Math.floor(iterations)),
      validator_passes: Math.max(1, Math.min(3, Math.floor(validatorPasses))),
      validations: validations.map((v) => ({
        name: v.name.trim(),
        criteria: v.criteria.trim(),
        providers: v.providers.length > 0 ? v.providers : [implCli],
        model: v.model ?? '',
      })),
      improver: { provider: improverProvider, model: improverProvider === improverDefaultProvider ? improverModel : '' },
      base_ref: baseRef.trim() || null,
      test_cmd: testCmd.trim() || null,
      lint_cmd: lintCmd.trim() || null,
      ...(typeof taskLanguage === 'string' && taskLanguage.trim() ? { language: taskLanguage.trim() } : {}),
      ...(typeof taskType === 'string' && taskType.trim() ? { task_type: taskType.trim() } : {}),
      ...(typeof isPrivateTask === 'boolean' && isPrivateTask ? { private: true } : {}),
    } as StartSkillEvalReq;
    onstart(req);
  }

  // The saved improver model belongs to the saved improver provider; picking a
  // different agent here falls back to that agent's default model.
  let improverDefaultProvider = $state('');
  $effect(() => {
    if (loaded && !improverDefaultProvider) improverDefaultProvider = improverProvider;
  });

  function sourceLabel(s: SkillSourceInfo): string {
    const origin = s.kind === 'provider' ? s.provider : 'library';
    return `${s.name}  ·  ${origin}`;
  }
</script>

<div class="form-wrap">
  <h2>New skill evaluation</h2>
  <p class="lede">
    A coding agent uses the skill to implement your task in a fresh git worktree, validation agents
    grade the result, and (between iterations) an improver edits a copy of the skill and re-runs —
    each round scored.
  </p>

  {#if loadError}
    <!-- The form stays usable (custom path), so the failure is one compact
         line + Retry above it, not a page-level error. -->
    <LoadState
      what="the evaluator defaults"
      variant="compact"
      error={`${loadError} The skill list and saved validations stay missing until they load.`}
      empty
      onretry={() => void load()}
    />
  {/if}

  <!-- What to test: the skill and the task (the fields every run needs). -->
  <section class="card block">
    <div class="field">
      <label class="field-label" for="se-source">Skill under test</label>
      {#if !loaded && !loadError}
        <Skeleton rows={1} height={27} label="skills" />
      {:else}
        <select id="se-source" class="input" bind:value={sourceSel} onchange={() => (missingInitial = null)} disabled={!loaded}>
          {#each sources as s, i (s.kind + s.name + (s.provider ?? ''))}
            <option value={i}>{sourceLabel(s)}</option>
          {/each}
          <option value="custom">Custom path or archive (.zip / .gz / .tgz)…</option>
        </select>
      {/if}

      {#if missingInitial}
        <p class="source-missing" data-testid="eval-source-missing" use:announceShown={`${missingInitial.name} (${missingInitial.source}) isn’t available as an evaluation source.`}>
          <Icon name="warning" size={12} />
          <span>
            <strong class="mono">{missingInitial.name}</strong> ({missingInitial.source}) isn’t available as an evaluation source{missingInitial.source === 'bundled' ? ' until installed to your library' : ' in this workspace'}. Pick another skill above or point to its path below.
          </span>
        </p>
      {/if}

      {#if sourceSel === 'custom'}
        <div class="row">
          <input dir="ltr"
            class="input grow"
            aria-label="Skill path or archive"
            placeholder="/path/to/skill-folder · SKILL.md · skill.zip"
            bind:value={customPath}
          />
          <button class="btn small" onclick={() => (showPicker = true)} type="button">
            <Icon name="folder" size={12} /> Browse…
          </button>
        </div>
      {:else if sources[sourceSel as number]?.description}
        <p class="hint clamp" title={sources[sourceSel as number].description}>{sources[sourceSel as number].description}</p>
      {/if}
    </div>

    <div class="field">
      <label class="field-label" for="se-task">Task to implement</label>
      <textarea dir="auto"
        id="se-task"
        class="input"
        rows="3"
        placeholder="e.g. Add a new endpoint that returns a player’s bonus balance history"
        bind:value={task}
      ></textarea>
    </div>

    <div class="grid2">
      <div class="field">
        <label class="field-label" for="se-cli">Implementation agent</label>
        <select id="se-cli" class="input" bind:value={implCli}>
          {#each providerOpts as p (p)}<option value={p}>{p}</option>{/each}
        </select>
      </div>
      <div class="field">
        <label class="field-label" for="se-iter">Iterations</label>
        <input id="se-iter" class="input" type="number" min="1" max="10" bind:value={iterations} />
      </div>
    </div>
  </section>

  <!-- Validations -->
  <section class="card block">
    <div class="block-head">
      <span class="field-label">Validations</span>
      <span class="grow"></span>
      <button class="btn small" onclick={addValidation} type="button">
        <Icon name="plus" size={12} /> Add validation
      </button>
    </div>
    {#if validations.length === 0}
      <p class="hint">Add at least one validation (e.g. logging, docs, naming). Each runs as its own agent.</p>
    {/if}
    {#each validations as v, i (i)}
      <div class="val">
        <div class="row">
          <input dir="auto" class="input grow" placeholder="logging" aria-label="Validation {i + 1} name" bind:value={v.name} />
          <button class="icon-btn" onclick={() => removeValidation(i)} type="button" title="Remove validation" aria-label="Remove validation {v.name.trim() || i + 1}">
            <Icon name="trash" size={14} />
          </button>
        </div>
        <textarea dir="auto"
          class="input"
          rows="2"
          aria-label="Validation {i + 1} criteria"
          placeholder="What to check and how to judge it (passed to the agent)"
          bind:value={v.criteria}
        ></textarea>
        <div class="provider-chips" role="group" aria-label="Agents that run validation {i + 1}">
          {#each providerOpts as p (p)}
            <label class="chip-toggle" class:on={v.providers.includes(p)}>
              <input
                type="checkbox"
                checked={v.providers.includes(p)}
                onchange={() => toggleValProvider(i, p)}
              />
              <span class="mono">{p}</span>
            </label>
          {/each}
        </div>
      </div>
    {/each}
  </section>

  <!-- Advanced: scoring commands, validation passes, improver, base ref. -->
  <section class="card adv">
    <button class="adv-toggle" type="button" aria-expanded={advancedOpen} aria-controls="se-advanced" onclick={() => (advancedOpen = !advancedOpen)}>
      <Icon name={advancedOpen ? 'chevronDown' : 'chevronRight'} size={12} />
      <span>Advanced</span>
      <span class="adv-sum dim">{advancedSummary}</span>
    </button>
    {#if advancedOpen}
      <div class="block adv-body" id="se-advanced">
        <div class="grid2">
          <div class="field">
            <label class="field-label" for="se-test">Test command <span class="hint-inline">scored</span></label>
            <input dir="ltr" id="se-test" class="input" bind:value={testCmd} placeholder={testDefault ? `Default: ${testDefault}` : 'e.g. cargo test  /  npm test'} data-testid="eval-test-cmd" />
          </div>
          <div class="field">
            <label class="field-label" for="se-lint">Lint command <span class="hint-inline">optional</span></label>
            <input dir="ltr" id="se-lint" class="input" bind:value={lintCmd} placeholder={lintDefault ? `Default: ${lintDefault}` : 'e.g. cargo clippy  /  npm run check'} data-testid="eval-lint-cmd" />
          </div>
          <div class="field">
            <label class="field-label" for="se-passes">Validation passes</label>
            <input id="se-passes" class="input" type="number" min="1" max="3" bind:value={validatorPasses} />
          </div>
          <div class="field">
            <label class="field-label" for="se-imp">Improver agent</label>
            <select id="se-imp" class="input" bind:value={improverProvider}>
              {#each providerOpts as p (p)}<option value={p}>{p}</option>{/each}
            </select>
          </div>
        </div>
        <div class="field">
          <label class="field-label" for="se-base">Base git ref</label>
          <input dir="auto" id="se-base" class="input" placeholder="HEAD" bind:value={baseRef} />
          <p class="hint">
            Each iteration’s worktree is created from this ref of the workspace’s git repo. If the
            workspace root isn’t a git repo, Otto uses a scratch repo at <span class="mono">~/Otto/SkillsEvaluator</span>
            (created automatically).
          </p>
        </div>
        <div class="grid2">
          <div class="field">
            <label class="field-label" for="se-lang">Language <span class="hint-inline">optional</span></label>
            <input dir="ltr" id="se-lang" class="input" bind:value={taskLanguage} placeholder="e.g. rust, typescript, python" />
          </div>
          <div class="field">
            <label class="field-label" for="se-task-type">Task type <span class="hint-inline">optional</span></label>
            <input dir="ltr" id="se-task-type" class="input" bind:value={taskType} placeholder="e.g. bugfix, refactor, feature" />
          </div>
        </div>
        <label class="check-row">
          <input type="checkbox" bind:checked={isPrivateTask} data-testid="eval-private-task" />
          <span>Private task (redact prompt from exported evaluation recipes)</span>
        </label>
      </div>
    {/if}
  </section>

  {#if invalid}
    <p class="source-missing" use:announceShown={{ text: invalid, assertive: true }}>{invalid}</p>
  {/if}
  <div class="actions">
    <span class="cost" title="Approximate — improver runs are skipped on a perfect score">
      {#if !invalid}≈ {plural(estAgents, 'agent session')}{/if}
    </span>
    <span class="grow"></span>
    <button class="btn primary" disabled={!canStart} onclick={submit} title={canStart ? undefined : blockReason}>
      {starting ? 'Starting…' : 'Start evaluation'}
    </button>
  </div>
</div>

{#if showPicker}
  <FolderPicker
    title="Choose a skill folder, SKILL.md, or archive"
    files={true}
    start={customPath}
    onpick={(p) => {
      customPath = p;
      showPicker = false;
    }}
    onclose={() => (showPicker = false)}
  />
{/if}

<style>
  /* Left-aligned readable column (never a centred island); the scroller spans
     the whole pane so its scrollbar sits at the pane edge. */
  .form-wrap > :global(*) {
    max-width: 760px;
    width: 100%;
    box-sizing: border-box;
  }
  .form-wrap {
    padding: 18px 20px 60px;
    display: flex;
    flex-direction: column;
    gap: 12px;
    /* The parent `.se-main` is overflow:hidden (other views self-scroll), so the
       form must self-scroll too — otherwise the lower validations + the Run
       button are clipped and unreachable. Mirrors RunDetail/CompareView roots. */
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
  .grid2 {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 12px;
    /* Bottom-align so the inputs line up even when a label wraps. */
    align-items: end;
  }
  .clamp {
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
  }
  .adv {
    display: flex;
    flex-direction: column;
  }
  .adv-toggle {
    display: flex;
    align-items: center;
    gap: 6px;
    min-height: 40px;
    padding: 0 14px;
    border: none;
    border-radius: var(--radius-m);
    background: transparent;
    color: var(--text);
    font: inherit;
    font-weight: 500;
    text-align: start;
    cursor: pointer;
  }
  .adv-toggle:hover {
    background: var(--hover);
  }
  .adv-toggle > :global(svg) {
    color: var(--text-dim);
    flex: none;
  }
  .adv-sum {
    flex: 1;
    min-width: 0;
    font-size: var(--fs-xs);
    font-weight: 400;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .adv-body {
    padding-top: 4px;
    border-top: 1px solid var(--border);
  }
  .hint-inline {
    font-weight: 400;
    font-size: var(--fs-xs);
  }
  .hint-inline::before {
    content: '· ';
  }
  .cost {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    align-self: center;
  }
  /* Same field-label style as every other Otto form (app.css .field > label). */
  .field-label {
    font-size: var(--fs-s);
    font-weight: 500;
    color: var(--text-dim);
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
  .val {
    padding: 10px;
    display: flex;
    flex-direction: column;
    gap: 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface-2);
  }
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
  /* Visually hidden but still focusable (display:none dropped the chips out
     of the tab order); the label shows the focus ring instead. */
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
  .hint {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    line-height: 1.45;
  }
  .source-missing {
    margin: 0;
    padding: 8px 10px;
    border-radius: var(--radius-s);
    border: 1px solid var(--border);
    background: var(--warning-soft);
    color: var(--text);
    font-size: var(--fs-xs);
    line-height: 1.45;
    display: flex;
    align-items: flex-start;
    gap: 6px;
  }
  .source-missing > :global(svg) {
    flex: none;
    margin-top: 2px;
    color: var(--warning);
  }
  textarea.input {
    resize: vertical;
  }
  .actions {
    display: flex;
    align-items: center;
    gap: 8px;
    padding-top: 4px;
  }
  .grow {
    flex: 1;
  }
  .dim {
    color: var(--text-dim);
  }
  @media (max-width: 640px) {
    .grid2 {
      grid-template-columns: minmax(0, 1fr);
    }
  }
  .mono {
    font-family: var(--font-mono);
  }
  .check-row {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-xs);
    color: var(--text);
    cursor: pointer;
  }
</style>
