<script lang="ts">
  import { untrack } from 'svelte';
  import type { Session } from '../../lib/api/types';
  import Icon from '../../lib/components/Icon.svelte';
  import ProviderIcon from '../../lib/components/ProviderIcon.svelte';
  import { harnessLabel } from '../../lib/providers';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { wordTone } from '../../lib/statusWords';
  import { openFlowThread } from './flows/flowNav';
  import { delegatedTree, externalSessionKind, nativeTaskKind } from './threadDelegation';
  import { delegatedSessions, openThreadNativeTask, threadNativeTasks } from './threadDelegation.svelte';
  import { subagentWord } from './threadInbox';
  import { threadClass, threadRowState } from './threadNav.svelte';
  import ThreadParentChip from './runtime/ThreadParentChip.svelte';
  import { childLifecycle } from './runtime/childLifecycleStore.svelte';
  import { runtimeThreads } from './runtime/runtimeThreads.svelte';
  import { runtimeViews } from './runtime/runtimeView.svelte';
  import { activityOf } from './runtime/childThreads';
  import { workerDisclosure } from './runtime/workerDisclosure.svelte';

  let { session }: { session: Session } = $props();
  // A keyboard resize must never fold or expand the roster mid-composition.
  const initiallyShort = untrack(() => viewport.isShort);
  const disclosure = workerDisclosure(() => `roster:${session.workspace_id}:${session.id}`, () => !initiallyShort || count === 1);
  let toggle = $state<HTMLButtonElement>();
  let list = $state<HTMLUListElement>();
  const listId = $props.id();
  const native = threadNativeTasks(() => session.id, () => true);
  // A flow's workers are told in its story (flows/FlowStory), not listed again here.
  const kids = $derived(delegatedTree(delegatedSessions.byParent, session.id)
    .filter(({ child }) => !runtimeThreads.get(child.id)?.meta?.council)
    .map((entry) => ({ ...entry, word: status(entry.child) })));
  const count = $derived(native.tasks.length + kids.length);
  // Observe live child status transitions for this parent to build the stop/restart lineage timeline (OT-03.20).
  $effect(() => {
    const rtKids = runtimeThreads.allChildrenOf(session.id);
    untrack(() => {
      for (const k of rtKids) childLifecycle.observeSession(k);
    });
  });
  const lifecycle = $derived(childLifecycle.timelineFor(session.id));
  const rollup = $derived.by(() => {
    const words = [...kids.map(({ word }) => word), ...native.tasks.map(({ word }) => word)];
    const totals = new Map<string, number>();
    for (const word of words) totals.set(word, (totals.get(word) ?? 0) + 1);
    return ['Needs you', 'Failed', 'Limited', 'Working', 'Starting', 'Queued', 'Stopped', 'Done']
      .filter((word) => totals.has(word))
      .map((word) => `${totals.get(word)} ${word.toLowerCase()}`).join(' · ');
  });

  function status(child: Session): string {
    const state = threadRowState(child);
    const cls = threadClass(child, false, state);
    if (cls !== 'needs' && runtimeThreads.get(child.id)?.status === 'starting') return 'Starting';
    return subagentWord(cls === 'needs' ? 'needs-you' : state.key, { limited: state.label === 'Limited' });
  }

  function move(e: KeyboardEvent): void {
    if (e.altKey || e.ctrlKey || e.metaKey || e.shiftKey || e.isComposing || !disclosure.open || !list || !toggle) return;
    if (!['ArrowUp', 'ArrowDown', 'Home', 'End', 'Escape'].includes(e.key)) return;
    e.preventDefault();
    e.stopPropagation();
    if (e.key === 'Escape') {
      disclosure.open = false;
      toggle.focus({ preventScroll: true });
      return;
    }
    const buttons = Array.from(list.querySelectorAll<HTMLButtonElement>('.tsd-open'));
    const index = buttons.indexOf(e.currentTarget as HTMLButtonElement);
    if (e.key === 'ArrowUp' && index === 0) toggle.focus();
    else if (e.key === 'Home') buttons[0]?.focus();
    else if (e.key === 'End' || e.key === 'ArrowUp' && index < 0) buttons.at(-1)?.focus();
    else buttons[index + (e.key === 'ArrowUp' ? -1 : 1)]?.focus();
  }
</script>

{#snippet statusDot(word: string)}
  <span class="tsd-dot {wordTone(word)}" class:working={word === 'Working'} aria-hidden="true"></span>
{/snippet}

<ThreadParentChip {session} />

{#if count}
  <section class="tsd-strip" aria-label="Delegated work" data-testid="thread-subagents-strip">
    <button type="button" class="tsd-control" aria-expanded={disclosure.open} aria-controls={listId}
      bind:this={toggle} onkeydown={move} onclick={() => { disclosure.open = !disclosure.open; }}>
      <Icon name={disclosure.open ? 'chevronDown' : 'chevronRight'} size={12} />
      Delegated work <span class="tsd-count">{count}</span>
      <span role="status" class="tsd-rollup ellipsis" title={rollup}>{rollup}</span>
    </button>
    <ul id={listId} bind:this={list} class="tsd-list" hidden={!disclosure.open}>
      {#each native.tasks as task (task.id)}
        {@const detail = [harnessLabel(session.provider), task.sublabel, task.stepSummary].filter(Boolean).join(' · ')}
        <li class="tsd-row">
          <button type="button" class="tsd-open" class:nested={'parent' in task && !!task.parent} title={`${task.label} · ${detail}`} data-testid={`thread-strip-native-${task.id}`}
            onkeydown={move} onclick={() => openThreadNativeTask(session.id, task.itemId ?? task.id, task.label)}>
            {@render statusDot(task.word)}
            <span class="tsd-label">
              <span class="tsd-description">
                <span class="tsd-title ellipsis" dir="auto">{task.label}</span>
                <span class="tsd-detail ellipsis" dir="auto">{detail}</span>
              </span>
              <span class="tsd-kind ellipsis">{nativeTaskKind.label}</span>
            </span>
            <span class="tsd-status {wordTone(task.word)}">{task.word}</span>
          </button>
        </li>
      {/each}
      {#each kids as { child, via, word } (child.id)}
        {@const kind = externalSessionKind(child.provider, session.provider)}
        {@const model = runtimeThreads.get(child.id)?.model}
        {@const activity = activityOf(runtimeViews.projections[child.id])}
        {@const detail = [via && `via ${via}`, model, activity].filter(Boolean).join(' · ')}
        <li class="tsd-row">
          <button type="button" class="tsd-open" class:nested={!!via} title={`${child.title} · ${kind.title}${detail ? ' · ' + detail : ''}`} data-testid={`thread-strip-external-${child.id}`}
            onkeydown={move} onclick={() => void openFlowThread(child.id)}>
            {@render statusDot(word)}
            <ProviderIcon provider={child.provider} size={12} />
            <span class="tsd-label">
              <span class="tsd-description">
                <span class="tsd-title ellipsis" dir="auto">{child.title}</span>
                {#if detail}<span class="tsd-detail ellipsis" dir="auto">{detail}</span>{/if}
              </span>
              <span class="tsd-kind ellipsis">{kind.label}</span>
            </span>
            <span class="tsd-status {wordTone(word)}">{word}</span>
          </button>
          {#if !viewport.isPhone}
            <button type="button" class="icon-btn tsd-split" title="Open beside" aria-label={`Open ${child.title} beside`}
              onclick={() => void openFlowThread(child.id, { split: true })}>
              <Icon name="split" size={13} />
            </button>
          {/if}
        </li>
      {/each}
    </ul>
    {#if lifecycle.entries.length > 0}
      <details class="tsd-lifecycle" data-testid="child-lifecycle-timeline">
        <summary class="tsd-lifecycle-sum">
          <Icon name="clock" size={12} />
          <span>Child lifecycle · {lifecycle.summaryText}</span>
        </summary>
        <ol class="tsd-lifecycle-list">
          {#each lifecycle.entries as ev (ev.id)}
            <li class="tsd-lifecycle-row" data-action={ev.action}>
              <span class="tsd-lc-title ellipsis" dir="auto">{ev.childTitle}</span>
              <span class="tsd-lc-badge">{ev.badgeText}</span>
              {#if ev.durationSincePrevMs != null && ev.durationSincePrevMs >= 1000}
                <span class="tsd-lc-dur">+{Math.round(ev.durationSincePrevMs / 1000)}s</span>
              {/if}
            </li>
          {/each}
        </ol>
      </details>
    {/if}
  </section>
{/if}

<style>
  .tsd-strip {
    flex: none;
    min-inline-size: 0;
    padding-inline: var(--sp-4);
    border-block-end: 1px solid var(--separator);
    background: color-mix(in srgb, var(--surface) 45%, transparent);
  }
  .tsd-control, .tsd-open {
    display: flex;
    align-items: center;
    gap: var(--sp-3);
    min-inline-size: 0;
    max-inline-size: 100%;
    border: 0;
    border-radius: var(--radius-s);
    background: transparent;
    padding: 0 var(--sp-2);
    font: inherit;
    font-size: var(--fs-s);
    text-align: start;
    cursor: pointer;
  }
  .tsd-control { min-block-size: 32px; color: var(--text); font-weight: 600; white-space: nowrap; }
  .tsd-control :global(svg) { flex: none; }
  .tsd-control:focus-visible, .tsd-open:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .tsd-rollup { font-weight: 400; color: var(--text-dim); font-variant-numeric: tabular-nums; }
  .tsd-control:hover, .tsd-open:hover { background: var(--hover); color: var(--text); }
  .tsd-count { color: var(--text-dim); font-variant-numeric: tabular-nums; }
  .tsd-lifecycle { padding-block: 4px 6px; border-block-start: 1px solid var(--separator); font-size: var(--fs-xs); color: var(--text-dim); }
  .tsd-lifecycle-sum { display: flex; align-items: center; gap: 6px; cursor: pointer; padding-inline: var(--sp-2); }
  .tsd-lifecycle-list { list-style: none; margin: 4px 0 0; padding: 0 var(--sp-2); display: flex; flex-direction: column; gap: 4px; }
  .tsd-lifecycle-row { display: flex; align-items: center; gap: 6px; min-inline-size: 0; }
  .tsd-lc-title { font-weight: 500; color: var(--text); min-inline-size: 0; flex: 1; }
  .tsd-lc-badge { padding: 2px 6px; border-radius: 999px; background: var(--surface-2); color: var(--text-dim); flex-shrink: 0; }
  .tsd-lc-dur { font-variant-numeric: tabular-nums; flex-shrink: 0; }
  .tsd-list {
    max-block-size: min(calc(128px + var(--sp-2)), 22dvh);
    margin: 0;
    padding: 0 0 var(--sp-2);
    list-style: none;
    overflow: auto;
    overscroll-behavior: contain;
  }
  .tsd-row { display: flex; align-items: center; gap: var(--sp-1); }
  .tsd-row + .tsd-row { box-shadow: inset 0 1px var(--separator); }
  .tsd-open { flex: 1; block-size: 44px; color: var(--text); }
  .tsd-open.nested { padding-inline-start: var(--sp-6); }
  .tsd-open :global(svg) { flex: none; }
  .tsd-label { flex: 1; display: flex; align-items: center; gap: var(--sp-3); min-inline-size: 0; }
  .tsd-description { flex: 1; display: flex; flex-direction: column; min-inline-size: 0; }
  .tsd-detail { font-size: var(--fs-xs); color: var(--text-dim); }
  .tsd-title { font-size: var(--fs-m); font-weight: 600; }
  .tsd-kind { max-inline-size: 45%; flex-shrink: 0; font-size: var(--fs-xs); }
  .tsd-kind, .tsd-status { color: var(--text-dim); }
  .tsd-status { flex: none; white-space: nowrap; font-variant-numeric: tabular-nums; }
  .tsd-dot { flex: none; inline-size: var(--sp-3); block-size: var(--sp-3); border-radius: 50%; background: currentColor; color: var(--text-dim); }
  .tsd-dot.working { background: var(--status-working); }
  .tsd-strip .warning { color: var(--warning); }
  .tsd-strip .danger { color: var(--danger); }
  .tsd-strip .success { color: var(--success); }
  .tsd-split { flex: none; }
  .tsd-list:has(.tsd-split) .tsd-row:not(:has(.tsd-split)) { padding-inline-end: calc(var(--chrome-control-h) + var(--sp-1)); }
  @media (pointer: coarse) {
    .tsd-control, .tsd-open { min-block-size: var(--hit-min); }
  }
</style>
