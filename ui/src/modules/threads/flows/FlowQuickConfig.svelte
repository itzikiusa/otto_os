<script lang="ts">
  // The picked preset's one-glance launch config: who runs it, what it will
  // do, skills, links (pprof / OTel / trace URLs stand out for Performance
  // Optimization), the four knobs people change most, Edit preset and Launch.
  // Security Review adds its set-up (targets, accounts, scope) as one button.
  import type { FlowPreset, FlowRoleAssignment, SecurityRunConfig } from '../../../lib/api/types';
  import Icon from '../../../lib/components/Icon.svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { clampInt, presetIcon, presetSummary, shortcutLabel, type QuickConfig } from './flowModel';
  import { roleLabel } from './flowProviders';
  import { SECURITY_PRESET_ID, keptSetup, setupSummary } from './securityReview';

  interface Props {
    preset: FlowPreset;
    /** The workspace the flow starts in (the stage's, scratch included). */
    workspaceId: string;
    /** The Security Review set-up is open on this step; null = closed. */
    setupAt?: number | null;
    quick: QuickConfig;
    /** Starting (worktree, folder check, the flow itself): Launch spins and waits. */
    busy: boolean;
    viaShortcut: boolean;
    onpick?: (e: MouseEvent) => void;
    onedit: () => void;
    onclear: () => void;
    onlaunch: () => void;
  }
  let { preset, workspaceId, setupAt = $bindable(null), quick = $bindable(), busy, viaShortcut, onpick, onedit, onclear, onlaunch }: Props = $props();

  let optionsOpen = $state(false);
  const SecuritySetup = lazyComponent(() => import('./SecurityReviewSetup.svelte'));
  const security = $derived(preset.id === SECURITY_PRESET_ID);
  /** The wizard as the person left it (re-read when it closes). */
  let keptVersion = $state(0);
  const kept = $derived.by(() => {
    void keptVersion;
    return keptSetup(workspaceId);
  });
  function closeSetup(): void {
    setupAt = null;
    keptVersion++;
  }
  /** The wizard's confirmed set-up: launched now; closing without it starts nothing. */
  function startReview(cfg: SecurityRunConfig): void {
    quick.security = cfg;
    closeSetup();
    onlaunch();
  }
  const c = $derived(preset.config);
  const multi = $derived(c.steps.some((s) => s.enabled && s.multi_model && (s.kind === 'plan' || s.kind === 'scan')));
  const planners = $derived(quick.planners ?? (c.extra_planners?.length ?? 0) + 1);
  const perf = $derived(c.capture_before_after || preset.category === 'performance');
  const summary = $derived(presetSummary({ ...c, ...quick, skills: c.skills }));
  const stages = $derived(c.steps.filter((s) => s.enabled).map((s) => s.title).join(' → '));
  // An unset role inherits: say so, so "Claude · Opus" is never mistaken for a pin.
  const who = (a: FlowRoleAssignment | null | undefined): string => `${roleLabel(a)}${a?.provider ? '' : ' (default)'}`;

  /** A knob left (blur / Enter): clamped, and the box shows the clamped value
   *  even when the knob already held it (`value` alone wouldn't repaint). */
  function knob(e: Event & { currentTarget: HTMLInputElement }, k: 'max_parallel_agents' | 'max_worktrees' | 'review_fix_iterations', min: number, max: number): void {
    const v = clampInt(e.currentTarget.value, min, max, c[k]);
    quick[k] = v;
    e.currentTarget.value = String(v);
  }
</script>

<section class="fqc" aria-label="{preset.name} launch settings" data-testid="flow-quick-config">
  <header class="fqc-head">
    {#if onpick}
      <button type="button" class="fqc-pick" aria-haspopup="menu" data-testid="flow-picker" onclick={onpick}>
        <Icon name={presetIcon(preset.icon)} size={13} />
        <strong class="ellipsis">{preset.name}</strong>
        <Icon name="chevronDown" size={12} />
      </button>
    {:else}
      <Icon name={presetIcon(preset.icon)} size={13} />
      <strong class="ellipsis">{preset.name}</strong>
    {/if}
    {#if viaShortcut && preset.shortcut}<span class="fqc-via">via {shortcutLabel(preset.shortcut)}</span>{/if}
    <span class="fqc-sum ellipsis" data-testid="flow-quick-summary">{summary}</span>
    <span class="fqc-grow"></span>
    <button
      type="button"
      class="btn small ghost"
      aria-expanded={optionsOpen}
      data-testid="flow-quick-options-toggle"
      onclick={() => (optionsOpen = !optionsOpen)}
    >
      Options <Icon name={optionsOpen ? 'chevronUp' : 'chevronDown'} size={12} />
    </button>
    <button type="button" class="btn small primary" disabled={busy} aria-busy={busy} data-testid="flow-launch" onclick={onlaunch}>
      {#if busy}<span class="spinner" aria-hidden="true"></span>{:else}<Icon name="play" size={12} />{/if}
      Launch
    </button>
    <button type="button" class="icon-btn" aria-label="Clear flow preset" title="Clear flow preset" onclick={onclear}><Icon name="x" size={12} /></button>
  </header>
  {#if security}
    <div class="fqc-sec" data-testid="flow-security-setup">
      <Icon name="shield" size={13} />
      <span class="fqc-sum ellipsis" data-testid="flow-security-summary">{setupSummary(kept?.cfg)}</span>
      <button type="button" class="btn small" disabled={busy} onclick={() => { quick.security = null; setupAt = kept?.step ?? 0; }} data-testid="flow-security-open">
        {kept ? 'Edit set-up' : 'Set up review'}
      </button>
    </div>
  {/if}
  {#if setupAt !== null}
    <LazyMount
      lazy={SecuritySetup}
      what="security review set-up"
      quiet
      onerror={closeSetup}
      props={{ workspaceId, startStep: setupAt, onclose: closeSetup, onstart: startReview }}
    />
  {/if}
  {#if optionsOpen}
    <div class="fqc-more">
      <div class="fqc-models-row">
        <p class="fqc-models" title="(default) = your default agent on its most capable model. Change it in Edit preset." data-testid="flow-quick-models">
          Plan · {who(c.roles.planner)} &nbsp;·&nbsp; Build · {who(c.roles.implementer)} &nbsp;·&nbsp; Review · {who(c.roles.lens_reviewer)}
        </p>
        <button type="button" class="btn small ghost" data-testid="flow-quick-edit" onclick={onedit}>Edit preset</button>
      </div>
      <p class="fqc-models" data-testid="flow-quick-stages">{stages}</p>
      <div class="fqc-grid">
        <label class="fqc-field">
          <span>Skills</span>
          <input class="input" dir="ltr" placeholder="golang-testing, svelte-component" bind:value={quick.skills} data-testid="flow-quick-skills" />
        </label>
        <label class="fqc-field" class:fqc-hl={perf}>
          <span>{perf ? 'Profiles & traces (pprof, OTel, URLs)' : 'Links'}</span>
          <input class="input fqc-links" dir="ltr" placeholder={perf ? 'https://…/pprof, trace or dashboard URLs' : 'Tickets, docs, PRs'} bind:value={quick.links} data-testid="flow-quick-links" />
        </label>
      </div>
      <div class="fqc-knobs">
        {#if multi}
          <label>Planners <input class="input fqc-num" type="number" min="1" max="17" value={planners}
            data-testid="flow-quick-planners" onchange={(e) => {
              quick.planners = clampInt(e.currentTarget.value, 1, 17, planners);
              e.currentTarget.value = String(quick.planners);
            }} /></label>
        {/if}
        <label>Parallel agents <input data-testid="flow-quick-parallel" class="input fqc-num" type="number" min="1" max="32" value={quick.max_parallel_agents} onchange={(e) => knob(e, 'max_parallel_agents', 1, 32)} /></label>
        {#if !c.read_only}
          <label>Worktrees <input class="input fqc-num" type="number" min="1" max="32" value={quick.max_worktrees} onchange={(e) => knob(e, 'max_worktrees', 1, 32)} /></label>
          <label>Review rounds <input class="input fqc-num" type="number" min="0" max="10" value={quick.review_fix_iterations} onchange={(e) => knob(e, 'review_fix_iterations', 0, 10)} /></label>
        {/if}
        <label class="fqc-check"><input type="checkbox" bind:checked={quick.delegate_questions_to_ai} /> Let AI answer questions</label>
        {#if !c.read_only}
          <label class="fqc-check" title="Wait after planning so you can review the checklist before any code changes"><input type="checkbox" bind:checked={quick.pause_after_planning} data-testid="flow-quick-pause" /> Pause after planning</label>
        {/if}
      </div>
      <span class="fqc-cap">
        {#if multi && planners > 1}
          {planners} planners, then one synthesis.
        {/if}
        {#if c.max_total_tokens != null}
          The token budget allows one worker at a time.
        {:else}
          Linked jobs also respect the limit in Threads settings.{!c.read_only ? ' Each parallel writer needs a worktree.' : ''}
        {/if}
      </span>
    </div>
  {/if}
</section>

<style>
  .fqc-cap { color: var(--text-dim); font-size: var(--fs-s); }
  .fqc {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 6px 10px;
    border: 1px solid var(--accent-line);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  .fqc-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    min-inline-size: 0;
    font-size: var(--fs-s);
    color: var(--text);
  }
  .fqc-pick {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    min-inline-size: 0;
    max-inline-size: 240px;
    padding-block: 2px;
    padding-inline: 2px 6px;
    border: 0;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text);
    font: inherit;
    cursor: pointer;
  }
  .fqc-pick:hover {
    background: var(--hover);
  }
  .fqc-head :global(svg) {
    color: var(--accent-text);
    flex: none;
  }
  .fqc-pick :global(svg:last-child) {
    color: var(--text-dim);
  }
  .fqc-via {
    font-size: var(--fs-xs);
    color: var(--accent-text);
  }
  .fqc-sum {
    min-inline-size: 0;
    max-inline-size: 280px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fqc-grow {
    flex: 1;
  }
  .fqc-sec {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    min-inline-size: 0;
  }
  .fqc-sec :global(svg) {
    color: var(--accent-text);
    flex: none;
  }
  .fqc-more {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding-block-start: 8px;
    border-block-start: 1px solid var(--border);
  }
  .fqc-models-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
  }
  .fqc-models {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }
  .fqc-grid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(200px, 1fr));
    gap: 8px;
  }
  .fqc-field {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-inline-size: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fqc-hl span {
    color: var(--warning);
    font-weight: 500;
  }
  .fqc-hl .fqc-links {
    border-color: var(--warning);
  }
  .fqc-knobs {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 10px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fqc-knobs label {
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .fqc-num {
    inline-size: 52px;
  }
  @media (max-width: 1024px) {
    .fqc input {
      font-size: 16px; /* ui-guards: allow — 16px stops iOS zoom-on-focus */
    }
  }
</style>
