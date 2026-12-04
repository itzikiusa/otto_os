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
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { toastError } from '../../../lib/toastError';
  import { runtimeThreads } from '../runtime/runtimeThreads.svelte';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { threads } from '../threadsStore.svelte';
  import FlowQuickConfig from './FlowQuickConfig.svelte';
  import { chordFromEvent, flowSlashCommands, matchChord, matchShortcut, presetIcon, quickOverride, shortcutLabel, splitList, stripShortcut, type FlowBarHandle } from './flowModel';
  import { threadFlows } from './threadFlowsStore.svelte';

  interface Props {
    draft: string;
    workspaceId: string;
    /** Workspace+folder qualified draft key from NewThreadStage, for launch navigation guards. */
    draftKey?: string;
    onready?: (h: FlowBarHandle | null) => void;
    /** The presets' slash shortcuts, for the composer's `/` popup. */
    onslash?: (cmds: ComposerSlashCommand[]) => void;
    /** Send the composer (the stage's launch path) — "Launch flow". */
    onsubmit?: () => void;
    /** Notifies the stage when a preset is selected so plain starter chips hide. */
    onselected?: (active: boolean) => void;
  }
  let { draft, workspaceId, draftKey, onready, onslash, onsubmit, onselected }: Props = $props();

  const PresetModal = lazyComponent(() => import('./FlowPresetModal.svelte'));

  let selectedId = $state<string | null>(null);
  let viaShortcut = $state(false);
  let busy = $state(false);
  let mounted = true;
  let modal = $state<{ id: string | null } | null>(null);
  let quick = $state({ skills: '', links: '', max_parallel_agents: 3, max_worktrees: 3, review_fix_iterations: 2, delegate_questions_to_ai: false });

  const presets = $derived(threadFlows.presets);
  const selected = $derived(presets.find((p) => p.id === selectedId) ?? null);

  $effect(() => void threadFlows.loadPresets(workspaceId));
  $effect(() => onslash?.(flowSlashCommands(presets)));
  $effect(() => onselected?.(selected !== null));

  function openPicker(e: MouseEvent): void {
    const items: MenuItem[] = presets.map((p): MenuItem => ({
      label: p.name,
      icon: presetIcon(p.icon),
      hint: p.shortcut ? shortcutLabel(p.shortcut) : undefined,
      title: p.description || undefined,
      checked: selectedId ? selectedId === p.id : undefined,
      action: () => pick(selectedId === p.id ? null : p),
    }));
    items.push(
      { separator: true },
      { label: 'Manage presets…', icon: 'settings', pinned: true, action: () => (modal = { id: null }) },
    );
    ctxMenu.show(e, items, { filter: presets.length > 8, filterPlaceholder: 'Find a flow…' });
  }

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

  function prepare(message: string, targetWorkspaceId: string): ((dir: string) => Promise<boolean>) | null {
    const p = selected;
    if (!p || !check(message)) return null;
    const prompt = stripShortcut(message, p.shortcut);
    const skills = splitList(quick.skills);
    const external_links = splitList(quick.links);
    const config_override = quickOverride(p.config, quick);
    const startDraftKey = draftKey;
    return async (dir: string): Promise<boolean> => {
      busy = true;
      try {
        const snap = await threadFlows.start(targetWorkspaceId, {
          preset_id: p.id,
          prompt,
          cwd: dir,
          skills,
          external_links,
          config_override,
        });
        if (selectedId === p.id) pick(null);
        const sid = snap.run.root_session_id;
        if (sid) await runtimeThreads.loadOne(sid).catch(() => undefined);
        const phone = viewport.isPhone || viewport.isShort;
        const startWs = targetWorkspaceId;
        const startCwd = dir.trim().replace(/\/+$/, '');
        setTimeout(() => {
          // Only take over navigation if this draft stage is still mounted,
          // active, and pointing at the same workspace and folder.
          if (!mounted || !threads.newDraftMode || workspaceId !== startWs) return;
          if (startDraftKey !== undefined) {
            if (draftKey !== startDraftKey) return;
          } else {
            const currentCwd = (threads.stageCwd ?? '').trim().replace(/\/+$/, '');
            if (currentCwd && currentCwd !== startCwd) return;
          }
          if (sid) threads.selectThread(sid);
          if (!phone) threads.setInspectorTab('flow');
        });
        toasts.success(
          `${p.name} started`,
          phone ? 'Tap Monitor in the flow bar to follow tasks and progress.' : 'Follow it live in the Flow Monitor.',
        );
        return true;
      } catch (e) {
        toastError('Couldn’t start the flow', e);
        return false;
      } finally {
        busy = false;
      }
    };
  }

  async function launch(message: string, dir: string): Promise<boolean> {
    const run = prepare(message, workspaceId);
    return run ? run(dir) : false;
  }

  onMount(() => {
    mounted = true;
    onready?.({ active: () => selected !== null, check, prepare, launch });
    return () => {
      mounted = false;
      onready?.(null);
    };
  });
</script>

<svelte:window onkeydown={onKey} />

{#if presets.length > 0}
  <div class="fpb" data-testid="flow-preset-bar">
    {#if selected}
      <FlowQuickConfig
        preset={selected}
        bind:quick
        {busy}
        {viaShortcut}
        onpick={openPicker}
        onedit={() => (modal = { id: selected.id })}
        onclear={() => pick(null)}
        onlaunch={() => onsubmit?.()}
      />
    {:else}
      <div class="fpb-row" role="group" aria-label="Flow presets">
        <button
          type="button"
          class="fpb-trigger"
          aria-haspopup="menu"
          data-testid="flow-picker"
          onclick={openPicker}
        >
          <Icon name="split" size={12} />
          <span>Run a flow</span>
          <Icon name="chevronDown" size={12} />
        </button>
        <button type="button" class="fpb-manage" data-testid="flow-presets-all" onclick={() => (modal = { id: null })}>
          Manage presets
        </button>
      </div>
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
    gap: 8px;
  }
  .fpb-trigger {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    block-size: 28px;
    padding-inline: 10px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    color: var(--text);
    font: inherit;
    font-size: var(--fs-s);
    cursor: pointer;
    transition: background var(--dur-fast) ease-out, border-color var(--dur-fast) ease-out;
  }
  .fpb-trigger:hover {
    background: var(--hover);
    border-color: var(--border-strong);
  }
  .fpb-trigger :global(svg:first-child) {
    color: var(--accent-text);
  }
  .fpb-manage {
    padding: 4px 6px;
    border: 0;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-xs);
    cursor: pointer;
  }
  .fpb-manage:hover {
    color: var(--text);
    background: var(--hover);
  }
</style>
