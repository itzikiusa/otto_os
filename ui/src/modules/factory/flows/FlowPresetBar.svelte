<script lang="ts">
  // The new-thread stage's Flow strip (lazy): a calm row of quick presets and
  // their shortcuts, "All presets & shortcuts…", and — once a preset is picked
  // (a click, typing its slash shortcut `/feat …`, or pressing its key combo
  // ⌥⇧F) — the inline quick config. While a preset is active the stage's ONE
  // send path starts the flow (`onready` hands it this strip's check/launch);
  // "Launch flow" submits through that same path (`onsubmit`), so worktree
  // creation and the folder check always run first.
  import { onMount, untrack } from 'svelte';
  import type { FlowPreset, FlowPresetConfig, PromptImage } from '../../../lib/api/types';
  import type { ComposerSlashCommand } from '../../../lib/slashActions';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { toastError } from '../../../lib/toastError';
  import { loadErrorText } from '../../../lib/loadError';
  import { runtimeThreads } from '../../threads/runtime/runtimeThreads.svelte';
  import { threads } from '../../threads/threadsStore.svelte';
  import FlowQuickConfig from './FlowQuickConfig.svelte';
  import {
    chordFromEvent, flowSlashCommands, matchChord, matchShortcut, presetIcon, quickFrom, quickOverride, resyncQuick,
    shortcutLabel, splitList, stripShortcut, type FlowBarHandle, type QuickConfig,
  } from './flowModel';
  import { threadFlows } from './threadFlowsStore.svelte';
  import { SECURITY_PRESET_ID, keptSetup, launchSetup } from './securityReview';

  interface Props {
    draft: string;
    workspaceId: string;
    /** Workspace+folder qualified draft key from NewThreadStage, for launch navigation guards. */
    draftKey?: string;
    /** The stage is starting the send (worktree, folder check): Launch shows it at once. */
    launching?: boolean;
    onready?: (h: FlowBarHandle | null) => void;
    /** The presets' slash shortcuts, for the composer's `/` popup. */
    onslash?: (cmds: ComposerSlashCommand[]) => void;
    /** Send the composer (the stage's launch path) — "Launch flow". */
    onsubmit?: () => void;
    /** Notifies the stage when a preset is selected so plain starter chips hide. */
    onselected?: (active: boolean) => void;
  }
  let { draft, workspaceId, draftKey, launching = false, onready, onslash, onsubmit, onselected }: Props = $props();

  const PresetModal = lazyComponent(() => import('./FlowPresetModal.svelte'));

  let selectedId = $state<string | null>(null);
  let viaShortcut = $state(false);
  /** A shortcut-picked preset the person cleared (✕): the token still in the
   *  draft doesn't pick it again until it is removed or changed. */
  let dismissedShortcutId: string | null = null;
  let busy = $state(false);
  let launchError = $state('');
  let mounted = true;
  let navTimer: ReturnType<typeof setTimeout> | null = null;
  $effect(() => () => { if (navTimer !== null) { clearTimeout(navTimer); navTimer = null; } });
  let modal = $state<{ id: string | null } | null>(null);
  /** Security Review: its set-up dialog is open on this step (null = closed). */
  let setupAt = $state<number | null>(null);
  let quick = $state<QuickConfig>({ skills: '', links: '', max_parallel_agents: 3, max_worktrees: 3, review_fix_iterations: 2, verify_fix_rounds: 3, delegate_questions_to_ai: false, pause_after_planning: false });
  /** The preset config `quick` was filled from (a save of the preset resyncs it). */
  let quickBase: FlowPresetConfig | null = null;

  const presets = $derived(threadFlows.presets);
  const selected = $derived(presets.find((p) => p.id === selectedId) ?? null);

  $effect(() => void threadFlows.loadPresets(workspaceId));
  $effect(() => onslash?.(flowSlashCommands(presets)));
  $effect(() => onselected?.(selected !== null));

  // Another workspace: its own presets — nothing picked here carries over.
  let seenWs = untrack(() => workspaceId);
  $effect(() => {
    const w = workspaceId;
    if (w !== seenWs) {
      seenWs = w;
      untrack(() => pick(null));
    }
  });

  // The picked preset was saved (Edit preset): what the person left alone
  // follows the saved values, what they changed here stays.
  $effect(() => {
    const p = selected;
    if (!p || !quickBase || p.config === quickBase) return;
    untrack(() => {
      launchError = '';
      quick = resyncQuick(quick, quickBase!, p.config);
      quickBase = p.config;
    });
  });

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
    // Anchored to the button, so a keyboard press never opens it at (0, 0).
    ctxMenu.showAt(e.currentTarget as HTMLElement, items, { filter: presets.length > 8, filterPlaceholder: 'Find a flow…' });
  }

  // Typing a shortcut picks its preset; deleting it lets go. A preset picked
  // by hand stays: a slash word in the task never replaces it.
  $effect(() => {
    const hit = matchShortcut(draft, presets);
    untrack(() => {
      if (hit?.id !== dismissedShortcutId) dismissedShortcutId = null;
      if (hit && hit.id !== dismissedShortcutId && hit.id !== selectedId && (selectedId === null || viaShortcut)) pick(hit, true);
      else if (!hit && viaShortcut && !launching) {
        selectedId = null;
        viaShortcut = false;
      }
    });
  });

  /** ✕: no flow — a shortcut token left in the draft doesn't pick its preset again. */
  function clear(): void {
    dismissedShortcutId = matchShortcut(draft, presets)?.id ?? null;
    pick(null);
  }

  function pick(p: FlowPreset | null, fromShortcut = false): void {
    launchError = '';
    selectedId = p?.id ?? null;
    viaShortcut = fromShortcut;
    quickBase = p?.config ?? null;
    if (p) quick = quickFrom(p.config);
  }

  function check(message: string): boolean {
    const p = selected;
    if (!p || busy) return false;
    if (!stripShortcut(message, p.shortcut)) {
      toasts.info('Describe the work first', `Type what ${p.name} should do, then launch.`);
      return false;
    }
    // A set-up with live targets starts only from its Confirm step (what is sent where).
    if (p.id === SECURITY_PRESET_ID && !quick.security && keptSetup(workspaceId)?.cfg.targets.length) {
      setupAt = 3;
      return false;
    }
    return true;
  }

  /** A preset's key combo (anywhere on the stage) picks it, or lets it go. */
  function onKey(e: KeyboardEvent): void {
    if (modal || e.defaultPrevented || e.isComposing) return;
    const hit = matchChord(chordFromEvent(e), presets);
    if (!hit) return;
    e.preventDefault();
    pick(selectedId === hit.id ? null : hit);
  }

  function prepare(message: string, targetWorkspaceId: string, attachments: readonly PromptImage[] = [], current: () => boolean = () => true): ((dir: string) => Promise<boolean>) | null {
    const p = selected;
    if (!p || !check(message)) return null;
    const prompt = stripShortcut(message, p.shortcut);
    const external_links = splitList(quick.links);
    // Skills ride in the override: it REPLACES the preset's list, so one
    // removed here stays removed (the request's `skills` only add).
    const security = p.id === SECURITY_PRESET_ID ? (quick.security ?? launchSetup(keptSetup(targetWorkspaceId))) : null;
    const config_override = quickOverride(p.config, { ...quick, security });
    return async (dir: string): Promise<boolean> => {
      // The stage as it is NOW — after the launch's own worktree, which moved
      // it onto the new folder — is the one navigation must still find; only a
      // change the person makes while the flow starts cancels the jump.
      const startKey = draftKey ?? threads.stageCwd;
      launchError = '';
      busy = true;
      try {
        const snap = await threadFlows.start(targetWorkspaceId, {
          preset_id: p.id,
          prompt,
          cwd: dir,
          external_links,
          config_override,
          ...(attachments.length ? { attachments: attachments.map(({ mime, data_base64, name }) => ({ mime, data_base64, name })) } : {}),
        });
        if (current() && selectedId === p.id) pick(null);
        const sid = snap.run.root_session_id;
        if (sid) await runtimeThreads.loadOne(sid).catch(() => undefined);
        if (typeof navTimer !== 'undefined' && navTimer !== null) clearTimeout(navTimer);
        const timerId = setTimeout(() => {
          if (typeof navTimer !== 'undefined' && navTimer === timerId) navTimer = null;
          // Only take over navigation if this draft stage is still mounted,
          // active, and on the workspace + folder the flow started from.
          if (!mounted || !current() || !threads.newDraftMode || workspaceId !== targetWorkspaceId || (draftKey ?? threads.stageCwd) !== startKey) return;
          if (sid) threads.selectThread(sid);
        });
        if (typeof navTimer !== 'undefined') navTimer = timerId;
        toasts.success(`${p.name} started`);
        return true;
      } catch (e) {
        if (mounted && current() && workspaceId === targetWorkspaceId && selectedId === p.id && (draftKey ?? threads.stageCwd) === startKey) {
          launchError = loadErrorText(e);
        } else {
          toastError('Couldn’t start the flow', e);
        }
        return false;
      } finally {
        busy = false;
      }
    };
  }

  async function launch(message: string, dir: string, attachments: readonly PromptImage[] = []): Promise<boolean> {
    const run = prepare(message, workspaceId, attachments);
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

<div class="fpb" data-testid="flow-preset-bar">
  {#if selected}
    <FlowQuickConfig
      preset={selected}
      {launchError}
      {workspaceId}
      bind:setupAt
      bind:quick
      busy={busy || launching}
      {viaShortcut}
      onpick={openPicker}
      onedit={() => (modal = { id: selected.id })}
      onclear={clear}
      onlaunch={() => { if (check(draft)) onsubmit?.(); }}
    />
  {:else}
    <div class="fpb-row" role="group" aria-label="Flow presets">
      {#if presets.length > 0}
        <button type="button" class="fpb-trigger" aria-haspopup="menu" data-testid="flow-picker" onclick={openPicker}>
          <Icon name="split" size={12} />
          <span>Run a flow</span>
          <Icon name="chevronDown" size={12} />
        </button>
      {:else if threadFlows.presetsError}
        <div class="fpb-err" data-testid="flow-presets-error">
          <LoadState what="flow presets" variant="compact" error={threadFlows.presetsError} empty onretry={() => void threadFlows.loadPresets(workspaceId, true)} />
        </div>
      {:else if threadFlows.presetsLoading}
        <button type="button" class="fpb-trigger" disabled aria-busy="true" data-testid="flow-picker"><span class="spinner" aria-hidden="true"></span>Loading flows…</button>
      {/if}
      <button type="button" class="fpb-manage" data-testid="flow-presets-all" onclick={() => (modal = { id: null })}>
        Manage presets
      </button>
    </div>
  {/if}
</div>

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
  .fpb-err {
    min-inline-size: 0;
  }
  @media (pointer: coarse) {
    .fpb-trigger,
    .fpb-manage {
      min-block-size: 44px;
    }
  }
</style>
