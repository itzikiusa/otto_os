<script lang="ts">
  // One preset's form: identity + shortcut, steps, skills and instructions up
  // front; per-role models, run limits, behavior toggles and lenses behind
  // "Advanced". Edits a deep copy the modal owns (bind:draft); nothing saves
  // until the modal's Save. The shortcut takes `/name` or a recorded key combo.
  import type { FlowCategory, FlowPreset } from '../../../lib/api/types';
  import FlowPresetChecks from './FlowPresetChecks.svelte';
  import FlowPerformanceGoals from './FlowPerformanceGoals.svelte';
  import FlowPresetRoles from './FlowPresetRoles.svelte';
  import FlowPresetSteps from './FlowPresetSteps.svelte';
  import { chordFromEvent, clampInt, normalizeShortcut, splitList, tokenCap } from './flowModel';

  interface Props {
    draft: FlowPreset;
    presets: readonly FlowPreset[];
  }
  let { draft = $bindable(), presets }: Props = $props();

  const CATEGORIES: FlowCategory[] = ['feature', 'performance', 'review', 'testing', 'debugging', 'refactor', 'security', 'docs', 'release', 'custom'];
  const TOGGLES = [
    ['delegate_questions_to_ai', 'Let AI answer clarifying questions', 'AI handles routine choices. Approvals and unresolved blockers still need you.'],
    ['pause_after_planning', 'Pause after planning', 'Wait after the plan so you can review the checklist before code changes'],
    ['use_heavy_lock', 'Queue heavy builds & tests', 'One shared lock; waiting time extends the agent’s budget'],
    ['require_build_gate_before_review', 'Build gate before review', 'Reviews start only on a green build'],
    ['delta_only_rereviews', 'Delta-only re-reviews', 'Round 2+ reviews only what changed (saves tokens)'],
    ['shared_context_digest', 'Shared context digest', 'Repo/diff digest computed once per run'],
    ['enforce_skill_evals', 'Enforce skill evals', 'Each task proves its required skills and evals'],
    ['read_only', 'Read-only', 'No code edits (reports only)'],
    ['capture_before_after', 'Before/after comparison', 'Capture a baseline and compare at the end'],
  ] as const;

  const c = $derived(draft.config);
  const id = $props.id();
  let skillsText = $state(draft.config.skills.join(', '));
  let lensesText = $state(draft.config.review_lenses.join(', '));
  // Another preset opened: its own lists.
  let seen = draft;
  $effect.pre(() => {
    if (draft === seen) return;
    seen = draft;
    skillsText = draft.config.skills.join(', ');
    lensesText = draft.config.review_lenses.join(', ');
  });

  /** Pressing ⌃/⌥/⌘ + a key in the shortcut box records it as the combo. */
  function recordChord(e: KeyboardEvent): void {
    const chord = chordFromEvent(e);
    if (!chord) return;
    e.preventDefault();
    e.stopPropagation();
    draft.shortcut = normalizeShortcut(chord);
  }

  type NumKey = 'max_parallel_agents' | 'max_worktrees' | 'review_fix_iterations' | 'verify_fix_rounds' | 'min_free_disk_gb' | 'max_ram_percent' | 'default_step_budget_secs';
  type Box = Event & { currentTarget: HTMLInputElement };
  /** A number box: an in-range keystroke edits the draft at once (Save and the
   *  unsaved-changes prompt see it); leaving the box clamps what is left and
   *  shows the clamped value. `scale` = draft units per box unit (min → s). */
  function num(e: Box, key: NumKey, min: number, max: number, scale = 1): void {
    const box = e.currentTarget;
    const v = box.value.trim();
    const n = Number(v);
    if (e.type === 'blur') {
      draft.config[key] = clampInt(v, min, max, Math.round(draft.config[key] / scale)) * scale;
      box.value = String(Math.round(draft.config[key] / scale));
    } else if (v !== '' && Number.isInteger(n) && n >= min && n <= max) draft.config[key] = n * scale;
  }
  /** Token cap: blank or 0 is No cap (null), never 1000. */
  function cap(e: Box): void {
    const box = e.currentTarget;
    const n = Number(box.value.trim() || 0);
    if (e.type === 'blur') {
      draft.config.max_total_tokens = tokenCap(box.value);
      box.value = draft.config.max_total_tokens == null ? '' : String(draft.config.max_total_tokens);
    } else if (n === 0 || (Number.isInteger(n) && n >= 1000 && n <= 1e9)) draft.config.max_total_tokens = tokenCap(box.value);
  }
</script>

<div class="fpe" data-testid="flow-preset-editor">
  <div class="fpe-grid">
    <label class="fpe-field">
      <span>Name</span>
      <input class="input" bind:value={draft.name} maxlength="80" dir="auto" data-testid="flow-edit-name" />
    </label>
    <label class="fpe-field">
      <span>Shortcut</span>
      <input class="input mono" dir="ltr" placeholder="/myflow or ⌥⇧F" aria-describedby="{id}-sc" value={draft.shortcut ?? ''} oninput={(e) => (draft.shortcut = e.currentTarget.value || null)} onkeydown={recordChord} data-testid="flow-edit-shortcut" />
      <small id="{id}-sc" class="fpe-hint">Type /name, or press a key combo to record it.</small>
    </label>
    <label class="fpe-field">
      <span>Category</span>
      <select class="input" bind:value={draft.category}>
        {#each CATEGORIES as cat (cat)}<option value={cat}>{cat}</option>{/each}
      </select>
    </label>
  </div>
  <label class="fpe-field">
    <span>Description</span>
    <textarea class="input" rows="2" dir="auto" bind:value={draft.description}></textarea>
  </label>

  <FlowPresetSteps bind:steps={draft.config.steps} defaultBudgetSecs={c.default_step_budget_secs} />

  <label class="fpe-field">
    <span>Skills every task uses</span>
    <input class="input" dir="ltr" placeholder="golang-testing, svelte-component" value={skillsText} oninput={(e) => { skillsText = e.currentTarget.value; draft.config.skills = splitList(skillsText); }} />
  </label>
  <label class="fpe-field" for="{id}-instr">
    <span>Standing instructions</span>
    <textarea id="{id}-instr" class="input" rows="3" dir="auto" placeholder="Anything every agent in this flow should know" bind:value={draft.config.instructions}></textarea>
  </label>

  <FlowPresetChecks bind:checks={draft.config.checks} />

  <details class="fpe-adv" data-testid="flow-edit-advanced">
    <summary>Advanced <span>models per role · run limits · {TOGGLES.length} behaviors · review lenses</span></summary>
    <div class="fpe-adv-body">
      <FlowPresetRoles bind:roles={draft.config.roles} />
      {#if c.steps.some((s) => s.enabled && s.key === 'perf_scan' && s.kind === 'scan')}
        <fieldset class="fpe-set">
          <legend>Performance goals</legend>
          <FlowPerformanceGoals bind:values={draft.config} replay={c.steps.some((s) => s.enabled && s.key === 'record_cases')} />
        </fieldset>
      {/if}

      <fieldset class="fpe-set">
        <legend>Run limits</legend>
        <div class="fpe-grid">
          <label class="fpe-field"><span>Parallel agents</span><input class="input" type="number" min="1" max="32" value={c.max_parallel_agents} oninput={(e) => num(e, 'max_parallel_agents', 1, 32)} onblur={(e) => num(e, 'max_parallel_agents', 1, 32)} data-testid="flow-edit-parallel" /></label>
          <label class="fpe-field"><span>Worktrees</span><input class="input" type="number" min="1" max="32" value={c.max_worktrees} oninput={(e) => num(e, 'max_worktrees', 1, 32)} onblur={(e) => num(e, 'max_worktrees', 1, 32)} /></label>
          <label class="fpe-field"><span>Review + fix rounds</span><input class="input" type="number" min="0" max="10" value={c.review_fix_iterations} oninput={(e) => num(e, 'review_fix_iterations', 0, 10)} onblur={(e) => num(e, 'review_fix_iterations', 0, 10)} /></label>
          <label class="fpe-field" title="Fix rounds a failing check gets before it needs your decision"><span>Verify fix rounds</span><input class="input" type="number" min="1" max="10" value={c.verify_fix_rounds} oninput={(e) => num(e, 'verify_fix_rounds', 1, 10)} onblur={(e) => num(e, 'verify_fix_rounds', 1, 10)} data-testid="flow-edit-verify-rounds" /></label>
          <label class="fpe-field">
            <span>Sessions</span>
            <select class="input" bind:value={draft.config.session_mode}>
              <option value="new">New session per task (default)</option>
              <option value="reuse">Reuse sessions</option>
            </select>
          </label>
          <label class="fpe-field" title="Each step’s time budget unless the step sets its own; 0 = no time limit"><span>Step budget (min, 0 = none)</span><input class="input" type="number" min="0" max="10080" value={Math.round(c.default_step_budget_secs / 60)} oninput={(e) => num(e, 'default_step_budget_secs', 0, 10080, 60)} onblur={(e) => num(e, 'default_step_budget_secs', 0, 10080, 60)} data-testid="flow-edit-step-budget" /></label>
          <label class="fpe-field" title="Blank or 0 = no cap; otherwise at least 1,000"><span>Token cap (blank = none)</span><input class="input" type="number" min="0" placeholder="No cap" value={c.max_total_tokens ?? ''} oninput={cap} onblur={cap} data-testid="flow-edit-token-cap" /></label>
          <label class="fpe-field"><span>Min free disk (GB)</span><input class="input" type="number" min="1" max="2000" value={c.min_free_disk_gb} oninput={(e) => num(e, 'min_free_disk_gb', 1, 2000)} onblur={(e) => num(e, 'min_free_disk_gb', 1, 2000)} /></label>
          <label class="fpe-field"><span>Max RAM use (%)</span><input class="input" type="number" min="50" max="99" value={c.max_ram_percent} oninput={(e) => num(e, 'max_ram_percent', 50, 99)} onblur={(e) => num(e, 'max_ram_percent', 50, 99)} /></label>
        </div>
      </fieldset>

      <fieldset class="fpe-set">
        <legend>Behavior</legend>
        <div class="fpe-toggles">
          {#each TOGGLES as [key, label, hint] (key)}
            <label class="fpe-toggle" title={hint}>
              <input type="checkbox" bind:checked={draft.config[key]} />
              <span>{label}<small>{hint}</small></span>
            </label>
          {/each}
        </div>
      </fieldset>

      <label class="fpe-field">
        <span>Review lenses</span>
        <input class="input" dir="ltr" placeholder="correctness, security, performance" value={lensesText} oninput={(e) => { lensesText = e.currentTarget.value; draft.config.review_lenses = splitList(lensesText); }} />
      </label>
    </div>
  </details>
  {#if presets.length === 0}<p class="fpe-hint">Presets load from the daemon.</p>{/if}
</div>

<style>
  .fpe {
    display: flex;
    flex-direction: column;
    gap: 12px;
    padding-block-end: 8px;
  }
  .fpe-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(170px, 1fr));
    gap: 10px;
  }
  .fpe-field {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-inline-size: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fpe-set {
    margin: 0;
    padding: 8px 10px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
  }
  .fpe-set legend {
    padding-inline: 4px;
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
  }
  .fpe-toggles {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(240px, 1fr));
    gap: 6px 12px;
  }
  .fpe-toggle {
    display: flex;
    align-items: flex-start;
    gap: 6px;
    font-size: var(--fs-s);
    color: var(--text);
  }
  .fpe-toggle small {
    display: block;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fpe-hint {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fpe-adv {
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
  }
  .fpe-adv summary {
    padding: 8px 10px;
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text);
    cursor: pointer;
  }
  .fpe-adv summary span {
    font-weight: 400;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fpe-adv-body {
    display: flex;
    flex-direction: column;
    gap: 12px;
    padding: 0 10px 10px;
  }
  .mono {
    font-family: var(--font-mono);
  }
  @media (max-width: 1024px) {
    .fpe :global(.input) {
      font-size: 16px; /* ui-guards: allow — 16px stops iOS zoom-on-focus */
    }
  }
</style>
