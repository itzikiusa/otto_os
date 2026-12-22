<script lang="ts">
  // All flow presets & shortcuts (lazy, shared Modal): the 10 built-ins and
  // the person's own on the left, the picked one's editor on the right.
  // New / Duplicate / Save / Reset built-in / Delete custom; "Use" picks it
  // for the launch strip. Saves persist at once (PUT/POST /thread-flows/presets).
  import type { FlowPreset } from '../../../lib/api/types';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { toastError } from '../../../lib/toastError';
  import { safeJsonClone } from '../../../lib/safeJson';
  import FlowPresetEditor from './FlowPresetEditor.svelte';
  import { clonePreset, isChord, normalizeShortcut, presetIcon, shortcutLabel, shortcutProblem } from './flowModel';
  import { threadFlows } from './threadFlowsStore.svelte';

  interface Props {
    workspaceId: string;
    initialId?: string | null;
    onuse?: (p: FlowPreset) => void;
    onclose: () => void;
  }
  let { workspaceId, initialId = null, onuse, onclose }: Props = $props();

  const presets = $derived(threadFlows.presets);
  const builtins = $derived(presets.filter((p) => p.builtin));
  const custom = $derived(presets.filter((p) => !p.builtin));

  let draft = $state<FlowPreset | null>(null);
  let original = $state('');
  let saving = $state(false);
  let removing = $state(false);
  /** A built-in someone saved changes to (a pristine one is stamped at the epoch). */
  const edited = (p: FlowPreset): boolean => p.builtin && Date.parse(p.updated_at) !== 0;
  const useHint = (sc: string): string => (isChord(sc) ? `Press ${shortcutLabel(sc)} in a new thread to use it.` : `Type ${sc} in a new thread to use it.`);

  const dirty = $derived(!!draft && JSON.stringify($state.snapshot(draft)) !== original);
  const problem = $derived.by(() => {
    if (!draft) return null;
    if (!draft.name.trim()) return 'Give the preset a name.';
    if (!draft.config.steps.some((s) => s.enabled)) return 'Enable at least one step.';
    return shortcutProblem(draft.shortcut ?? '', presets, draft.id || null);
  });

  $effect(() => void threadFlows.loadPresets(workspaceId));
  // Open on an item: the asked-for preset, else the first.
  $effect(() => {
    if (draft || presets.length === 0) return;
    open(presets.find((p) => p.id === initialId) ?? presets[0]);
  });

  function open(p: FlowPreset): void {
    const copy = safeJsonClone(p);
    draft = copy;
    original = JSON.stringify(copy);
  }

  async function choose(p: FlowPreset): Promise<void> {
    if (draft && p.id === draft.id) return;
    if (dirty && !(await confirmer.ask('Changes to this preset have not been saved.', { title: 'Discard changes?', confirmLabel: 'Discard', danger: true }))) return;
    open(p);
  }

  async function startNew(from?: FlowPreset): Promise<void> {
    let base = from ?? presets.find((p) => p.id === 'feature-implementation') ?? presets[0];
    if (!base) return;
    if (dirty) {
      if (!(await confirmer.ask('Changes to this preset have not been saved.', { title: 'Discard changes?', confirmLabel: 'Discard', danger: true }))) return;
      // The edits were discarded: Duplicate copies the saved preset, not them.
      if (from) base = presets.find((p) => p.id === from.id) ?? from;
    }
    const copy = clonePreset(base, from ? `${base.name} (copy)` : 'My flow');
    if (!from) copy.category = 'custom';
    draft = copy;
    original = '';
  }

  async function save(): Promise<void> {
    if (!draft || problem) return;
    saving = true;
    try {
      const body = $state.snapshot(draft) as FlowPreset;
      body.shortcut = normalizeShortcut(body.shortcut) || null;
      const saved = await threadFlows.savePreset(body, workspaceId);
      open(saved);
      toasts.success('Preset saved', saved.shortcut ? useHint(saved.shortcut) : undefined);
    } catch (e) {
      toastError('Couldn’t save the preset', e);
    } finally {
      saving = false;
    }
  }

  async function remove(): Promise<void> {
    const d = draft;
    if (!d?.id || removing || saving) return;
    const ok = d.builtin
      ? await confirmer.ask(`Your changes to “${d.name}”${d.workspace_id ? ' in this workspace' : ''} are dropped: its steps, models, limits and shortcut go back to Otto’s defaults.`, { title: 'Reset built-in preset?', confirmLabel: 'Reset', danger: true })
      : await confirmer.ask(`“${d.name}” and its shortcut are removed. Flows already started keep running.`, { title: 'Delete preset?', confirmLabel: 'Delete', danger: true });
    if (!ok) return;
    removing = true;
    try {
      await threadFlows.deletePreset(d, workspaceId);
      const back = threadFlows.presets.find((p) => p.id === d.id) ?? threadFlows.presets[0] ?? null;
      draft = null;
      if (back) open(back);
      toasts.success(d.builtin ? 'Preset reset' : 'Preset deleted');
    } catch (e) {
      toastError(d.builtin ? 'Couldn’t reset the preset' : 'Couldn’t delete the preset', e);
    } finally {
      removing = false;
    }
  }
</script>

<Modal title="Flow presets & shortcuts" width={940} height={680} {dirty} dismissable={!saving && !removing} {onclose}>
  <div class="fpm" data-testid="flow-preset-modal">
    <nav class="fpm-list" aria-label="Flow presets">
      <button type="button" class="btn small fpm-new" data-testid="flow-preset-new" onclick={() => void startNew()}>
        <Icon name="plus" size={12} />New preset
      </button>
      <LoadState what="flow presets" loading={threadFlows.presetsLoading} error={threadFlows.presetsError} empty={presets.length === 0} variant="compact" onretry={() => void threadFlows.loadPresets(workspaceId, true)}>
        {#each [{ label: 'Built-in', rows: builtins }, { label: 'Yours', rows: custom }] as group (group.label)}
          {#if group.rows.length > 0}
            <h3 class="fpm-group">{group.label}</h3>
            <ul>
              {#each group.rows as p (p.id)}
                <li>
                  <button
                    type="button"
                    class="fpm-row"
                    class:on={draft?.id === p.id}
                    aria-current={draft?.id === p.id ? 'true' : undefined}
                    data-testid="flow-preset-row-{p.id}"
                    onclick={() => void choose(p)}
                  >
                    <Icon name={presetIcon(p.icon)} size={13} />
                    <span class="ellipsis">{p.name}</span>
                    {#if p.shortcut}<kbd>{shortcutLabel(p.shortcut)}</kbd>{/if}
                  </button>
                </li>
              {/each}
            </ul>
          {/if}
        {/each}
      </LoadState>
    </nav>
    <div class="fpm-edit">
      {#if draft}
        <FlowPresetEditor bind:draft {presets} />
      {/if}
    </div>
  </div>
  {#snippet footer()}
    {#if draft}
      {#if draft.id}
        {#if !draft.builtin || edited(draft)}
          <button
            type="button"
            class="btn small ghost"
            class:danger={!draft.builtin}
            disabled={removing || saving}
            title={draft.builtin ? `You changed this built-in${draft.workspace_id ? ' in this workspace' : ''}: drop your changes and use Otto’s default` : undefined}
            data-testid="flow-preset-remove"
            onclick={() => void remove()}
          >
            {draft.builtin ? 'Reset to default' : 'Delete'}
          </button>
        {/if}
        <button type="button" class="btn small ghost" data-testid="flow-preset-duplicate" onclick={() => draft && void startNew(draft)}>Duplicate</button>
      {/if}
      <span class="fpm-grow" role="status">{problem ?? ''}</span>
      {#if onuse && draft.id && !dirty}
        <button type="button" class="btn small" data-testid="flow-preset-use" onclick={() => draft && onuse?.(draft)}>Use for this thread</button>
      {/if}
      <button type="button" class="btn small primary" disabled={!!problem || saving || removing || (!dirty && !!draft.id)} data-testid="flow-preset-save" onclick={() => void save()}>
        {saving ? 'Saving…' : draft.id ? 'Save' : 'Create preset'}
      </button>
    {/if}
  {/snippet}
</Modal>

<style>
  /* The list and the editor scroll on their own: the sheet body stops
     scrolling and hands its height down to the two columns. */
  :global(.sheet-body:has(> .sheet-body-inner > .fpm)) {
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }
  :global(.sheet-body-inner:has(> .fpm)) {
    display: flex;
    flex: 1;
    min-block-size: 0;
  }
  .fpm {
    flex: 1;
    display: grid;
    grid-template-columns: minmax(180px, 230px) 1fr;
    grid-template-rows: minmax(0, 1fr);
    gap: 14px;
    min-inline-size: 0;
    min-block-size: 0;
  }
  .fpm-list {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-block-size: 0;
    overflow-y: auto;
    padding-inline-end: 8px;
    border-inline-end: 1px solid var(--border);
  }
  .fpm-list ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .fpm-new {
    align-self: flex-start;
    margin-block-end: 6px;
  }
  .fpm-group {
    margin: 8px 0 2px;
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
    text-transform: uppercase;
    letter-spacing: 0.06em;
  }
  .fpm-row {
    inline-size: 100%;
    display: flex;
    align-items: center;
    gap: 8px;
    block-size: 30px;
    padding-inline: 8px;
    border: 0;
    border-radius: var(--radius-m);
    background: transparent;
    color: var(--text);
    font: inherit;
    font-size: var(--fs-s);
    text-align: start;
    cursor: pointer;
  }
  .fpm-row:hover {
    background: var(--hover);
  }
  .fpm-row.on {
    background: var(--sel-fill);
  }
  .fpm-row :global(svg) {
    flex: none;
    color: var(--text-dim);
  }
  .fpm-row kbd {
    margin-inline-start: auto;
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .fpm-edit {
    min-inline-size: 0;
    min-block-size: 0;
    overflow-y: auto;
  }
  .fpm-grow {
    flex: 1;
    font-size: var(--fs-xs);
    color: var(--warning);
  }
  @media (max-width: 640px) {
    .fpm {
      grid-template-columns: 1fr;
      grid-template-rows: auto minmax(0, 1fr);
    }
    .fpm-list {
      max-block-size: 180px;
      border-inline-end: 0;
      border-block-end: 1px solid var(--border);
    }
  }
</style>
