<script lang="ts">
  // OT-14.03: Cross-repository PR landing prerequisites & dependency order card
  // wired into PrSideColumn. Supports linking prerequisite PRs across repos,
  // showing the required topological landing order, updating prerequisite state
  // (merged / superseded / closed), and 1-click re-pointing after superseding.
  import type { PrDetail } from '../../lib/api/types';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { git } from '../../lib/stores/git.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import {
    evaluateLandingPlan,
    formatPrRef,
    linkPrerequisite,
    loadDependencyGraph,
    mapProviderPrState,
    parsePositivePrNumber,
    repointSupersededPrerequisite,
    saveDependencyGraph,
    subscribeDependencyGraph,
    syncProviderPrState,
    unlinkPrerequisite,
    updatePrNodeState,
    type PrDependencyGraph,
    type PrDependencyState,
    type PrRef,
  } from './prDependencyGraph';

  interface Props {
    repoId: string;
    repoLabel?: string;
    pr: PrDetail;
  }
  let { repoId, repoLabel, pr }: Props = $props();

  let graph = $state.raw<PrDependencyGraph>(loadDependencyGraph());
  $effect(() => subscribeDependencyGraph(() => { graph = loadDependencyGraph(); }));

  // Keep this PR's own node metadata fresh in the dependency graph when it's tracked,
  // preserving explicit supersession when the forge reports the old PR as closed/declined.
  $effect(() => {
    const ref: PrRef = { repoId, repoLabel, prNumber: pr.number };
    const { graph: next, changed } = syncProviderPrState(graph, ref, {
      providerState: pr.state,
      title: pr.title,
      url: pr.url,
      repoLabel,
    });
    if (changed) {
      graph = next;
      saveDependencyGraph(next);
    }
  });

  const targetRef = $derived<PrRef>({ repoId, repoLabel, prNumber: pr.number });
  const plan = $derived(evaluateLandingPlan(graph, targetRef));

  let adding = $state(false);
  let prereqRepoId = $state('');
  let prereqNumber = $state<string | number>('');
  let prereqTitle = $state('');
  let prereqReason = $state('');

  let supersedingKey = $state<string | null>(null);
  let replacementNumber = $state<string | number>('');

  const repoOptions = $derived(
    git.allRepos.length > 0 ? git.allRepos : git.repos,
  );

  function openAdd(): void {
    prereqRepoId = repoOptions[0]?.id ?? repoId;
    prereqNumber = '';
    prereqTitle = '';
    prereqReason = '';
    adding = true;
  }

  function commitLink(): void {
    const num = parsePositivePrNumber(prereqNumber);
    const rid = prereqRepoId.trim();
    if (!rid || num === null) {
      toasts.info('Enter a repository and PR number', 'Prerequisite PR number must be a positive integer.');
      return;
    }
    const repoMatch = repoOptions.find((r) => r.id === rid || r.name === rid);
    const prereq: PrRef = {
      repoId: repoMatch?.id ?? rid,
      repoLabel: repoMatch?.name ?? rid,
      prNumber: num,
    };
    const res = linkPrerequisite(graph, targetRef, prereq, {
      reason: prereqReason,
      dependentMeta: { title: pr.title, url: pr.url, state: mapProviderPrState(pr.state), repoLabel },
      prerequisiteMeta: { title: prereqTitle.trim() || undefined },
    });
    if (res.selfLoop) {
      toasts.info('Cannot link a PR to itself');
      return;
    }
    graph = res.graph;
    saveDependencyGraph(res.graph);
    adding = false;
    toasts.success('Prerequisite linked', formatPrRef(prereq));
  }

  function removeEdge(prereq: PrRef): void {
    const next = unlinkPrerequisite(graph, targetRef, prereq);
    graph = next;
    saveDependencyGraph(next);
  }

  function setPrereqState(prereq: PrRef, state: PrDependencyState): void {
    const next = updatePrNodeState(graph, prereq, { state });
    graph = next;
    saveDependencyGraph(next);
  }

  function commitSupersede(prereq: PrRef): void {
    const repNum = parsePositivePrNumber(replacementNumber);
    if (repNum === null) {
      toasts.info('Enter the superseding PR number');
      return;
    }
    const replacement: PrRef = {
      repoId: prereq.repoId,
      repoLabel: prereq.repoLabel,
      prNumber: repNum,
    };
    const next = updatePrNodeState(graph, prereq, {
      state: 'superseded',
      supersededBy: replacement,
    });
    graph = next;
    saveDependencyGraph(next);
    supersedingKey = null;
    replacementNumber = '';
    toasts.info('Prerequisite superseded', `${formatPrRef(prereq)} → #${repNum}`);
  }

  function handleRepoint(oldPrereq: PrRef): void {
    const res = repointSupersededPrerequisite(graph, targetRef, oldPrereq);
    if (!res.repointedTo) return;
    graph = res.graph;
    saveDependencyGraph(res.graph);
    toasts.success('Prerequisite re-pointed', formatPrRef(res.repointedTo));
  }

  function stateTone(s: PrDependencyState): 'ok' | 'info' | 'warn' | 'bad' {
    if (s === 'merged') return 'ok';
    if (s === 'superseded') return 'warn';
    if (s === 'closed') return 'bad';
    return 'info';
  }

  function stateLabel(s: PrDependencyState): string {
    if (s === 'merged') return 'Merged';
    if (s === 'superseded') return 'Superseded';
    if (s === 'closed') return 'Closed';
    return 'Open';
  }
</script>

<section class="dep" aria-label="Landing prerequisites" data-testid="pr-dependencies-card">
  <h3 class="dep-h">
    <span>
      Landing order
      {#if plan.directPrerequisites.length > 0}
        <span class="dep-meta">· {plan.status === 'ready' ? 'Ready' : plan.status === 'cycle' ? 'Cycle' : 'Blocked'}</span>
      {/if}
    </span>
    <button
      type="button"
      class="dep-add-btn"
      aria-label="Link prerequisite pull request"
      title="Link a prerequisite PR that must land first"
      onclick={openAdd}
    ><Icon name="plus" size={12} /></button>
  </h3>

  {#if adding}
    <div class="dep-form">
      {#if repoOptions.length > 0}
        <select class="input dep-in" aria-label="Prerequisite repository" bind:value={prereqRepoId}>
          {#each repoOptions as r (r.id)}
            <option value={r.id}>{r.name}</option>
          {/each}
        </select>
      {:else}
        <input
          dir="ltr"
          type="text"
          class="input dep-in"
          aria-label="Prerequisite repository ID"
          placeholder="Repository (e.g. api-service)"
          bind:value={prereqRepoId}
        />
      {/if}
      <input
        dir="ltr"
        type="text"
        inputmode="numeric"
        pattern="[0-9]*"
        class="input dep-in"
        aria-label="Prerequisite PR number"
        placeholder="PR # (e.g. 101)"
        bind:value={prereqNumber}
      />
      <input
        dir="auto"
        type="text"
        class="input dep-in"
        aria-label="Optional prerequisite note"
        placeholder="Why it must land first (optional)"
        bind:value={prereqReason}
      />
      <div class="dep-form-foot">
        <button type="button" class="btn small ghost" onclick={() => (adding = false)}>Cancel</button>
        <button type="button" class="btn small primary" onclick={commitLink}>Link prerequisite</button>
      </div>
    </div>
  {/if}

  {#if plan.hasCycle}
    <div class="dep-warn" data-testid="pr-dep-cycle">
      <Icon name="warning" size={12} />
      <span>Circular dependency detected ({plan.cycleKeys.join(' ↔ ')}). Unlink one edge to restore a valid landing order.</span>
    </div>
  {/if}

  {#if plan.landingOrder.length > 1}
    <ol class="dep-order" aria-label="Required landing order" data-testid="pr-landing-order">
      {#each plan.landingOrder as step (step.key)}
        <li class="dep-step" class:current={step.isTarget}>
          <span class="dep-num">{step.order}.</span>
          <span class="dep-name mono" dir="ltr" title={step.node.title ?? formatPrRef(step.node)}>
            {formatPrRef(step.node)}{#if step.isTarget} (this PR){/if}
          </span>
          <Badge tone={stateTone(step.node.state)} label={stateLabel(step.node.state)} />
        </li>
      {/each}
    </ol>
  {/if}

  {#if plan.directPrerequisites.length > 0}
    <div class="dep-list">
      {#each plan.directPrerequisites as ev (ev.edge.prerequisite.repoId + '#' + ev.edge.prerequisite.prNumber)}
        {@const key = `${ev.edge.prerequisite.repoId}#${ev.edge.prerequisite.prNumber}`}
        <div class="dep-item" data-dep-status={ev.status}>
          <div class="dep-item-head">
            <span class="mono dep-ref" dir="ltr">{formatPrRef(ev.node)}</span>
            <Badge tone={stateTone(ev.node.state)} label={stateLabel(ev.node.state)} />
            <span class="grow"></span>
            <button
              type="button"
              class="dep-icon-btn"
              aria-label="Remove prerequisite {formatPrRef(ev.node)}"
              title="Unlink prerequisite"
              onclick={() => removeEdge(ev.edge.prerequisite)}
            ><Icon name="x" size={12} /></button>
          </div>
          <p class="dep-msg">{ev.message}</p>
          {#if ev.edge.reason}
            <p class="dep-reason dim">{ev.edge.reason}</p>
          {/if}
          <div class="dep-actions">
            {#if ev.needsRepoint && ev.replacement}
              <button
                type="button"
                class="btn small primary"
                data-testid="pr-dep-repoint"
                onclick={() => handleRepoint(ev.edge.prerequisite)}
              >Re-point to #{ev.replacement.prNumber}</button>
            {:else if ev.node.state === 'open'}
              <button type="button" class="btn small ghost" onclick={() => setPrereqState(ev.edge.prerequisite, 'merged')}>
                Mark merged
              </button>
              <button
                type="button"
                class="btn small ghost"
                onclick={() => { supersedingKey = supersedingKey === key ? null : key; replacementNumber = ''; }}
              >Superseded…</button>
            {:else}
              <button type="button" class="btn small ghost" onclick={() => setPrereqState(ev.edge.prerequisite, 'open')}>
                Reopen
              </button>
            {/if}
          </div>

          {#if supersedingKey === key}
            <div class="dep-sup-form">
              <input
                dir="ltr"
                type="text"
                inputmode="numeric"
                pattern="[0-9]*"
                class="input dep-in"
                aria-label="Replacement PR number"
                placeholder="Superseding PR #"
                bind:value={replacementNumber}
              />
              <button type="button" class="btn small primary" onclick={() => commitSupersede(ev.edge.prerequisite)}>
                Save
              </button>
            </div>
          {/if}
        </div>
      {/each}
    </div>
  {:else if !adding}
    <p class="dim dep-empty">No prerequisite PRs linked.</p>
  {/if}
</section>

<style>
  .dep {
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-width: 0;
  }
  .dep-h {
    margin: 0;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  .dep-meta {
    text-transform: none;
    letter-spacing: 0;
    font-weight: 400;
  }
  .dep-add-btn,
  .dep-icon-btn {
    background: none;
    border: none;
    padding: 4px;
    margin: -4px 0;
    color: var(--text-dim);
    cursor: pointer;
    display: inline-flex;
    border-radius: var(--radius-s);
  }
  .dep-add-btn:hover,
  .dep-add-btn:focus-visible,
  .dep-icon-btn:hover,
  .dep-icon-btn:focus-visible {
    color: var(--text);
  }
  .dep-form {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
  }
  .dep-in {
    width: 100%;
    font-size: var(--fs-xs);
  }
  .dep-form-foot {
    display: flex;
    justify-content: flex-end;
    gap: 6px;
  }
  .dep-warn {
    display: flex;
    align-items: flex-start;
    gap: 6px;
    padding: 6px 8px;
    border-radius: var(--radius-s);
    background: var(--danger-soft);
    color: var(--danger);
    font-size: var(--fs-xs);
  }
  .dep-order {
    list-style: none;
    margin: 0;
    padding: 6px 8px;
    border-radius: var(--radius-s);
    background: var(--surface-2);
    border: 1px solid var(--border);
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .dep-step {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-xs);
    min-width: 0;
  }
  .dep-step.current {
    font-weight: 600;
  }
  .dep-num {
    color: var(--text-dim);
    flex: none;
  }
  .dep-name {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    flex: 1;
  }
  .dep-list {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .dep-item {
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 6px 8px;
    border-radius: var(--radius-s);
    border: 1px solid var(--border);
    background: var(--surface-2);
  }
  .dep-item-head {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }
  .dep-ref {
    font-size: var(--fs-xs);
    font-weight: 500;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .dep-msg,
  .dep-reason,
  .dep-empty {
    margin: 0;
    font-size: var(--fs-xs);
    line-height: 1.4;
  }
  .dep-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }
  .dep-sup-form {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-block-start: 4px;
  }
  .grow {
    flex: 1;
  }
  .dim {
    color: var(--text-dim);
  }
  .mono {
    font-family: var(--font-mono);
  }
</style>