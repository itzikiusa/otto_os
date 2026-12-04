<script lang="ts">
  // The new-thread stage's Flow strip (lazy): a calm row of quick presets and
  // their shortcuts, "All presets & shortcuts…", and — once a preset is picked
  // (a click, typing its slash shortcut `/feat …`, or pressing its key combo
  // ⌥⇧F) — the inline quick config. While a preset is active the stage's ONE
  // send path starts the flow (`onready` hands it this strip's check/launch);
  // "Launch flow" submits through that same path (`onsubmit`), so worktree
  // creation and the folder check always run first.
  import { onMount } from 'svelte';
  import type { FlowPreset } from '../../../lib/api/types';
  import type { ComposerSlashCommand } from '../../../lib/slashActions';
  import Icon from '../../../lib/components/Icon.svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { toastError } from '../../../lib/toastError';
  import { runtimeThreads } from '../runtime/runtimeThreads.svelte';
  import { threads } from '../threadsStore.svelte';
  import FlowQuickConfig from './FlowQuickConfig.svelte';
  import { chordFromEvent, flowSlashCommands, matchChord, matchShortcut, presetIcon, quickOverride, shortcutLabel, splitList, stripShortcut, type FlowBarHandle } from './flowModel';
  import { threadFlows } from './threadFlowsStore.svelte';

  interface Props {
    draft: string;
    workspaceId: string;
    onready?: (h: FlowBarHandle | null) => void;
    /** The presets' slash shortcuts, for the composer's `/` popup. */
    onslash?: (cmds: ComposerSlashCommand[]) => void;
    /** Send the composer (the stage's launch path) — "Launch flow". */
    onsubmit?: () => void;
  }
  let { draft, workspaceId, onready, onslash, onsubmit }: Props = $props();

  const PresetModal = lazyComponent(() => import('./FlowPresetModal.svelte'));
  const QUICK = ['feature-implementation', 'performance-optimization', 'pr-review-readonly', 'review-fix-loop'];

  let selectedId = $state<string | null>(null);
  let viaShortcut = $state(false);
  let busy = $state(false);
  let modal = $state<{ id: string | null } | null>(null);
  let quick = $state({ skills: '', links: '', max_parallel_agents: 3, max_worktrees: 3, review_fix_iterations: 2, delegate_questions_to_ai: false });

  const presets = $derived(threadFlows.presets);
  const selected = $derived(presets.find((p) => p.id === selectedId) ?? null);
  const quickPresets = $derived([
    ...QUICK.map((id) => presets.find((p) => p.id === id)).filter((p): p is FlowPreset => !!p),
    ...presets.filter((p) => !p.builtin).slice(0, 2),
  ]);

  $effect(() => void threadFlows.loadPresets(workspaceId));
  $effect(() => onslash?.(flowSlashCommands(presets)));

  // Typing a shortcut picks its preset; deleting it lets go (a clicked pick stays).
  $effect(() => {
    const hit = matchShortcut(draft, presets);
    if (hit && hit.id !== selectedId) pick(hit, true);
    else if (!hit && viaShortcut) {
      selectedId = null;
      viaShortcut = false;
    }
  });

  function pick(p: FlowPreset | null, fromShortcut = false): void {
    selectedId = p?.id ?? null;
    viaShortcut = fromShortcut;
    if (!p) return;
    const c = p.config;
    quick = {
      skills: c.skills.join(', '),
      links: '',
      max_parallel_agents: c.max_parallel_agents,
      max_worktrees: c.max_worktrees,
      review_fix_iterations: c.review_fix_iterations,
      delegate_questions_to_ai: c.delegate_questions_to_ai,
    };
  }

  function check(message: string): boolean {
    const p = selected;
    if (!p || busy) return false;
    if (stripShortcut(message, p.shortcut)) return true;
    toasts.info('Describe the work first', `Type what ${p.name} should do, then launch.`);
    return false;
  }

  /** A preset's key combo (anywhere on the stage) picks it, or lets it go. */
  function onKey(e: KeyboardEvent): void {
    if (modal || e.defaultPrevented || e.isComposing) return;
    const hit = matchChord(chordFromEvent(e), presets);
    if (!hit) return;
    e.preventDefault();
    pick(selectedId === hit.id ? null : hit);
  }

  async function launch(message: string, dir: string): Promise<boolean> {
    const p = selected;
    if (!p || !check(message)) return false;
    const prompt = stripShortcut(message, p.shortcut);
    busy = true;
    try {
      const snap = await threadFlows.start(workspaceId, {
        preset_id: p.id,
        prompt,
        cwd: dir,
        skills: splitList(quick.skills),
        external_links: splitList(quick.links),
        config_override: quickOverride(p.config, quick),
      });
      // Let go of the pick before the stage gives way (the composer clears its draft).
      pick(null);
      const sid = snap.run.root_session_id;
      if (sid) await runtimeThreads.loadOne(sid).catch(() => undefined);
      // Opening the thread unmounts the stage: do it after the composer has
      // finished this send (it still reads its props when `launch` resolves).
      setTimeout(() => {
        if (sid) threads.selectThread(sid);
        threads.setInspectorTab('flow');
      });
      toasts.success(`${p.name} started`, 'Follow it live in the Flow Monitor.');
      return true;
    } catch (e) {
      toastError('Couldn’t start the flow', e);
      return false;
    } finally {
      busy = false;
    }
  }

  onMount(() => {
    onready?.({ active: () => selected !== null, check, launch });
    return () => onready?.(null);
  });
</script>

<svelte:window onkeydown={onKey} />

{#if presets.length > 0}
  <div class="fpb" data-testid="flow-preset-bar">
    <div class="fpb-row" role="group" aria-label="Flow presets">
      <span class="fpb-lead"><Icon name="split" size={12} />Flows</span>
      {#each quickPresets as p (p.id)}
        <button
          type="button"
          class="fpb-pill"
          class:on={selectedId === p.id}
          aria-pressed={selectedId === p.id}
          title="{p.description}{p.shortcut ? ` — ${shortcutLabel(p.shortcut)}` : ''}"
          data-testid="flow-preset-{p.id}"
          onclick={() => pick(selectedId === p.id ? null : p)}
        >
          <Icon name={presetIcon(p.icon)} size={12} /><span class="ellipsis">{p.name}</span>
          {#if p.shortcut}<kbd class="fpb-key">{shortcutLabel(p.shortcut)}</kbd>{/if}
        </button>
      {/each}
      <button type="button" class="fpb-pill fpb-all" data-testid="flow-presets-all" onclick={() => (modal = { id: null })}>
        All {presets.length} presets &amp; shortcuts…
      </button>
    </div>
    {#if selected}
      <FlowQuickConfig
        preset={selected}
        bind:quick
        {busy}
        {viaShortcut}
        onedit={() => (modal = { id: selected.id })}
        onclear={() => pick(null)}
        onlaunch={() => onsubmit?.()}
      />
    {/if}
  </div>
{/if}

{#if modal}
  <LazyMount
    lazy={PresetModal}
    what="flow presets"
    quiet
    onerror={() => (modal = null)}
    props={{ workspaceId, initialId: modal.id, onuse: (p: FlowPreset) => { pick(p); modal = null; }, onclose: () => (modal = null) }}
  />
{/if}

<style>
  .fpb {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .fpb-row {
    display: flex;
    flex-wrap: wrap;
    justify-content: center;
    align-items: center;
    gap: 6px;
  }
  .fpb-lead {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fpb-pill {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    max-inline-size: 240px;
    block-size: 26px;
    padding-inline: 10px;
    border: 1px solid var(--border);
    border-radius: 999px;
    background: var(--surface);
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-xs);
    cursor: pointer;
  }
  .fpb-pill:hover {
    background: var(--hover);
    color: var(--text);
    border-color: var(--border-strong);
  }
  .fpb-pill.on {
    background: var(--accent-soft);
    color: var(--accent-text);
    border-color: var(--accent-solid);
  }
  .fpb-all {
    border-style: dashed;
  }
  .fpb-key {
    padding-inline: 4px;
    border-radius: var(--radius-s);
    background: var(--surface-2);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
  }
</style>
