<script lang="ts">
  // "How it will run": always on screen. Which model does what and where that
  // was decided, how many agents at once (and why fewer), rounds, budgets,
  // when it starts. What was changed for this item is listed with a Reset each.
  import type { Snippet } from 'svelte';
  import type { FactoryConfigPatch, FlowPresetConfig, FlowRoleAssignment } from '../../../lib/api/types';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Notice from '../../../lib/components/Notice.svelte';
  import { effortLabel, roleLabel } from '../flows/flowProviders';
  import { fieldLabel, fieldWords, getPath, patchPaths } from '../flowFields';
  import { SOURCE_WORD, type RunPlan } from './runPlan';

  interface Props {
    plan: RunPlan | null;
    title?: string;
    /** "Starts as soon as you create it" / "Waits: 3 of 3 running". */
    when?: { waits: boolean; text: string } | null;
    loading?: boolean;
    error?: string | null;
    onretry?: () => void;
    /** Why there is no plan to show, when that is said elsewhere in full. */
    blocked?: string | null;
    /** What the item changed, over `base` (the same item unchanged). */
    patch?: FactoryConfigPatch;
    config?: FlowPresetConfig | null;
    base?: FlowPresetConfig | null;
    onreset?: (path: string) => void;
    oncustomize?: () => void;
    /** Offered where too few worktrees keep builders waiting. */
    onraise?: (worktrees: number) => void;
    footer?: Snippet;
  }
  let { plan, title = 'How it will run', when = null, loading = false, error = null, onretry, blocked = null, patch = {}, config = null, base = null, onreset, oncustomize, onraise, footer }: Props = $props();
  const uid = $props.id();
  const changes = $derived(patchPaths(patch));
  const changedKeys = $derived(new Set(changes.map((p) => p.split('.')[0])));
  const words = (path: string, c: FlowPresetConfig | null): string => {
    if (!c) return '';
    if (!path.startsWith('roles.')) return fieldWords(path, c);
    const role = getPath(c, path) as FlowRoleAssignment | null | undefined;
    return [roleLabel(role), role?.effort ? effortLabel(role.effort) : null].filter(Boolean).join(', ');
  };
</script>

<section class="hw" aria-labelledby="{uid}-t" aria-busy={loading} data-testid="how-it-will-run">
  <header>
    <h2 id="{uid}-t">{title}</h2>
    {#if oncustomize}<button type="button" class="btn small" disabled={!plan} data-testid="factory-customize" onclick={oncustomize}><Icon name="sliders" size={13} />Customize…</button>{/if}
  </header>
  <div class="hw-scroll">
    {#if blocked}<p class="hw-blocked">{blocked}</p>{:else}
    <LoadState what="the plan for this item" variant="panel" rows={8} loading={loading && !plan} error={error && !plan ? error : null} empty={!plan} {onretry}>
      {#if plan}
        {#if error}<Notice tone="warn" title="Couldn’t refresh this." action={onretry ? { label: 'Retry', onclick: onretry } : undefined}>{error}</Notice>{/if}
        {#if when}
          <p class="hw-when" class:waits={when.waits} data-testid="factory-when"><Icon name={when.waits ? 'clock' : 'play'} size={14} /><span dir="auto">{when.text}</span></p>
        {/if}
        {#if plan.warnings.length}<div class="hw-warn">{#each plan.warnings as w (w)}<Notice tone="warn">{w}</Notice>{/each}</div>{/if}

        {#if changes.length}
          <h3>Changed for this item</h3>
          <ul class="hw-changes" data-testid="factory-changes">
            {#each changes as p (p)}
              <li>
                <span class="hw-ch"><span>{fieldLabel(p)}</span>
                  <span class="hw-val"><strong dir="auto">{words(p, config)}</strong>{#if base}<span class="hw-dim">was {words(p, base)}</span>{/if}</span></span>
                {#if onreset}<button type="button" class="btn small ghost" aria-label="Reset {fieldLabel(p)}" data-testid="change-reset-{p}" onclick={() => onreset(p)}>Reset</button>{/if}
              </li>
            {/each}
          </ul>
        {/if}

        <h3>Limits</h3>
        <dl class="hw-limits" data-testid="factory-limits">
          {#each plan.limits as l (l.key)}
            <div data-limit={l.key}><dt>{l.label}</dt><dd><span class:mine={changedKeys.has(l.key)}>{l.value}</span>{#if l.note}<small dir="auto">{l.note}</small>{/if}{#if onraise && l.raiseWorktrees}<button type="button" class="btn small hw-raise" data-testid="factory-raise-worktrees" onclick={() => onraise(l.raiseWorktrees!)}>Raise worktrees to {l.raiseWorktrees}</button>{/if}</dd></div>
          {/each}
        </dl>

        <h3>Models</h3>
        <table class="hw-team" data-testid="factory-team">
          <thead class="sr-only"><tr><th>Role</th><th>Agent and model</th></tr></thead>
          <tbody>
            {#each plan.team as t (t.role)}
              <tr data-role={t.role}>
                <th scope="row">{t.label}</th>
                <td><span class="hw-pick"><span dir="auto">{t.model}{#if t.effort}, {effortLabel(t.effort)}{/if}</span>
                  {#if t.source}<small class:mine={t.source === 'item'}>{SOURCE_WORD[t.source] ?? t.source}</small>{/if}</span></td>
              </tr>
            {/each}
          </tbody>
        </table>

        <h3>Steps</h3>
        <ol class="hw-steps" data-testid="factory-steps">{#each plan.steps as s, i (i)}<li>{s}</li>{/each}</ol>
      {/if}
    </LoadState>{/if}
  </div>
  {#if footer}<footer>{@render footer()}</footer>{/if}
</section>

<style>
  .hw {
    display: flex;
    flex-direction: column;
    min-block-size: 0;
    min-inline-size: 0;
  }
  header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-4);
    padding: var(--sp-5) var(--sp-6) var(--sp-4);
  }
  h2 {
    margin: 0;
    font-size: var(--fs-l);
    font-weight: 600;
  }
  .hw-scroll {
    flex: 1;
    min-block-size: 0;
    overflow-y: auto;
    padding: 0 var(--sp-6) var(--sp-6);
  }
  h3 {
    margin: var(--sp-6) 0 var(--sp-3);
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text-dim);
  }
  .hw-blocked {
    margin: 0;
    font-size: var(--fs-m);
    color: var(--text-dim);
  }
  .hw-when {
    display: flex;
    align-items: baseline;
    gap: var(--sp-3);
    margin: 0;
    font-size: var(--fs-m);
  }
  .hw-when :global(svg) {
    flex: none;
    align-self: center;
    color: var(--success);
  }
  .hw-when.waits :global(svg) {
    color: var(--warning);
  }
  .hw-warn {
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
    margin-block-start: var(--sp-4);
  }
  .hw-changes {
    list-style: none;
    margin: 0;
    padding: var(--sp-2) var(--sp-4);
    border-radius: var(--radius-m);
    background: var(--accent-soft);
    font-size: var(--fs-s);
  }
  .hw-changes li {
    display: flex;
    align-items: center;
    gap: var(--sp-3);
    padding-block: var(--sp-2);
  }
  .hw-ch {
    flex: 1;
    min-inline-size: 0;
    display: flex;
    flex-direction: column;
    overflow-wrap: anywhere;
  }
  .hw-val {
    display: flex;
    flex-wrap: wrap;
    gap: 0 var(--sp-3);
  }
  .hw-val strong {
    font-weight: 600;
  }
  .hw-dim {
    color: var(--text-dim);
  }
  .hw-team {
    inline-size: 100%;
    border-collapse: collapse;
    font-size: var(--fs-s);
  }
  .hw-team th[scope],
  .hw-team td {
    padding: var(--sp-2) 0;
    border-block-end: 1px solid var(--separator);
    text-align: start;
    vertical-align: baseline;
    font-weight: 400;
    line-height: 1.35;
  }
  .hw-team th[scope] {
    color: var(--text-dim);
    padding-inline-end: var(--sp-5);
    white-space: nowrap;
  }
  .hw-team td:nth-child(2) {
    inline-size: 100%;
    overflow-wrap: anywhere;
  }
  /* The source sits at the row's end, under the model when both don't fit. */
  .hw-pick {
    display: flex;
    flex-wrap: wrap;
    justify-content: space-between;
    gap: 0 var(--sp-4);
  }
  .hw-team small {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .mine,
  .hw-team small.mine {
    color: var(--accent-text);
    font-weight: 600;
  }
  .hw-limits {
    margin: 0;
    font-size: var(--fs-s);
  }
  .hw-limits div {
    display: flex;
    justify-content: space-between;
    gap: var(--sp-6);
    padding-block: var(--sp-2);
    border-block-end: 1px solid var(--separator);
  }
  dt {
    color: var(--text-dim);
    flex: none;
  }
  dd {
    margin: 0;
    text-align: end;
    font-variant-numeric: tabular-nums;
  }
  .hw-raise {
    margin-block-start: var(--sp-2);
  }
  dd small {
    display: block;
    font-size: var(--fs-s);
    color: var(--text-dim);
    font-weight: 400;
  }
  .hw-steps {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-wrap: wrap;
    gap: var(--sp-1) var(--sp-3);
    font-size: var(--fs-s);
    line-height: 1.6;
  }
  .hw-steps li:not(:last-child)::after {
    content: '›';
    margin-inline-start: var(--sp-3);
    color: var(--text-dim);
  }
  footer {
    padding: var(--sp-5) var(--sp-6);
    border-block-start: 1px solid var(--separator);
  }
</style>
