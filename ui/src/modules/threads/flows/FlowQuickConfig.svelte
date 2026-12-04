<script lang="ts">
  // The picked preset's one-glance launch config: who runs it, what it will
  // do, skills, links (pprof / OTel / trace URLs stand out for Performance
  // Optimization), the four knobs people change most, Edit preset and Launch.
  import type { FlowPreset, FlowRoleAssignment } from '../../../lib/api/types';
  import Icon from '../../../lib/components/Icon.svelte';
  import { clampInt, presetIcon, presetSummary, shortcutLabel } from './flowModel';
  import { roleLabel } from './flowProviders';

  interface Quick {
    skills: string;
    links: string;
    max_parallel_agents: number;
    max_worktrees: number;
    review_fix_iterations: number;
    delegate_questions_to_ai: boolean;
  }
  interface Props {
    preset: FlowPreset;
    quick: Quick;
    busy: boolean;
    viaShortcut: boolean;
    onedit: () => void;
    onclear: () => void;
    onlaunch: () => void;
  }
  let { preset, quick = $bindable(), busy, viaShortcut, onedit, onclear, onlaunch }: Props = $props();

  const c = $derived(preset.config);
  const perf = $derived(c.capture_before_after || preset.category === 'performance');
  const summary = $derived(presetSummary({ ...c, ...quick, skills: c.skills }));
  // An unset role inherits: say so, so "Claude · Opus" is never mistaken for a pin.
  const who = (a: FlowRoleAssignment | null | undefined): string => `${roleLabel(a)}${a?.provider ? '' : ' (default)'}`;
</script>

<section class="fqc" aria-label="{preset.name} launch settings" data-testid="flow-quick-config">
  <header class="fqc-head">
    <Icon name={presetIcon(preset.icon)} size={14} />
    <strong class="ellipsis">{preset.name}</strong>
    {#if viaShortcut && preset.shortcut}<span class="fqc-via">via {shortcutLabel(preset.shortcut)}</span>{/if}
    <span class="fqc-grow"></span>
    <button type="button" class="btn small ghost" data-testid="flow-quick-edit" onclick={onedit}>Edit preset</button>
    <button type="button" class="icon-btn" aria-label="Clear flow preset" title="Clear flow preset" onclick={onclear}><Icon name="x" size={12} /></button>
  </header>
  <p class="fqc-sum" data-testid="flow-quick-summary">{summary}</p>
  <p class="fqc-models" title="(default) = your default agent on its most capable model — never a cheaper one. Change it in Edit preset › Advanced." data-testid="flow-quick-models">
    Plan · {who(c.roles.planner)} &nbsp;·&nbsp; Build · {who(c.roles.implementer)} &nbsp;·&nbsp; Review · {who(c.roles.lens_reviewer)}
  </p>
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
    {#if !c.read_only}
      <label>Agents <input class="input fqc-num" type="number" min="1" max="12" value={quick.max_parallel_agents} onchange={(e) => (quick.max_parallel_agents = clampInt(e.currentTarget.value, 1, 12, c.max_parallel_agents))} /></label>
      <label>Worktrees <input class="input fqc-num" type="number" min="1" max="12" value={quick.max_worktrees} onchange={(e) => (quick.max_worktrees = clampInt(e.currentTarget.value, 1, 12, c.max_worktrees))} /></label>
      <label>Review rounds <input class="input fqc-num" type="number" min="0" max="10" value={quick.review_fix_iterations} onchange={(e) => (quick.review_fix_iterations = clampInt(e.currentTarget.value, 0, 10, c.review_fix_iterations))} /></label>
    {/if}
    <label class="fqc-check"><input type="checkbox" bind:checked={quick.delegate_questions_to_ai} /> Let AI answer questions</label>
    <span class="fqc-grow"></span>
    <button type="button" class="btn small primary" disabled={busy} data-testid="flow-launch" onclick={onlaunch}>
      {#if busy}<span class="spinner" aria-hidden="true"></span>{:else}<Icon name="play" size={12} />{/if}
      Launch flow
    </button>
  </div>
</section>

<style>
  .fqc {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding: 10px 12px;
    border: 1px solid var(--accent-line);
    border-radius: var(--radius-l);
    background: var(--surface);
  }
  .fqc-head {
    display: flex;
    align-items: center;
    gap: 6px;
    min-inline-size: 0;
    font-size: var(--fs-s);
    color: var(--text);
  }
  .fqc-head :global(svg) {
    color: var(--accent-text);
    flex: none;
  }
  .fqc-via {
    font-size: var(--fs-xs);
    color: var(--accent-text);
  }
  .fqc-grow {
    flex: 1;
  }
  .fqc-sum,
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
</style>
