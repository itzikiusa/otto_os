<script lang="ts">
  // One flow of the library: its name and what it is for, then every setting.
  // Edits a copy; the bar at the foot saves or discards. A built-in changed
  // here is changed for this workspace only and can go back to Otto's own.
  import { untrack } from 'svelte';
  import type { FlowCategory, FlowPreset } from '../../lib/api/types';
  import { announceShown } from '../../lib/announce.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { guardUnsaved } from '../../lib/leaveGuard';
  import { safeJsonClone } from '../../lib/safeJson';
  import { toasts } from '../../lib/toast.svelte';
  import { toastError } from '../../lib/toastError';
  import { changedPaths, configProblem, withPath, type FieldGroup } from './flowFields';
  import { presetIcon, presetSummary } from './flows/flowModel';
  import { threadFlows } from './flows/threadFlowsStore.svelte';
  import { isCombo, normalizeShortcut, shortcutProblem } from '../../lib/flowShortcuts';
  import { checkFormPending, checkFormProblem, withCheck, type CheckForm } from './setup/checkDraft';
  import FlowConfigEditor from './setup/FlowConfigEditor.svelte';

  interface Props {
    workspaceId: string;
    /** The saved flow, or a copy with an empty id (a new one). */
    flow: FlowPreset;
    canEdit: boolean;
    ondone: (id: string | null) => void;
    onduplicate: (p: FlowPreset) => void;
    onuse: (p: FlowPreset) => void;
  }
  let { workspaceId, flow, canEdit, ondone, onduplicate, onuse }: Props = $props();
  const uid = $props.id();

  const CATEGORIES: readonly { id: FlowCategory; label: string }[] = [
    { id: 'feature', label: 'Feature' }, { id: 'performance', label: 'Performance' }, { id: 'review', label: 'Review' }, { id: 'testing', label: 'Testing' }, { id: 'debugging', label: 'Debugging' },
    { id: 'refactor', label: 'Refactoring' }, { id: 'security', label: 'Security' }, { id: 'docs', label: 'Docs' }, { id: 'release', label: 'Release' }, { id: 'custom', label: 'Other' },
  ];
  const ICONS = ['sparkle', 'zap', 'bug', 'split', 'swap', 'shield', 'repeat', 'book', 'rocket', 'target', 'check', 'pr'];
  const ICON_WORD: Record<string, string> = { sparkle: 'Sparkle', zap: 'Lightning', bug: 'Bug', split: 'Branches', swap: 'Swap', shield: 'Shield', repeat: 'Repeat', book: 'Book', rocket: 'Send', target: 'Target', check: 'Check', pr: 'Pull request' };

  let draft = $state.raw<FlowPreset>(untrack(() => safeJsonClone(flow)));
  let tab = $state<FieldGroup>('steps');
  let busy = $state(false);
  const isNew = $derived(!flow.id);
  /** A built-in with changes saved over it (a pristine one is stamped at the epoch). */
  const edited = $derived(flow.builtin && Date.parse(flow.updated_at) !== 0);
  /** The check being typed on the Checks tab: unsaved like the rest, and saved with it. */
  let checkForm = $state<CheckForm | null>(null);
  const pending = $derived(checkFormPending(checkForm, draft.config.checks));
  const checkProblem = $derived(pending ? checkFormProblem(checkForm) : null);
  const shortcutWhy = $derived(shortcutProblem(draft.shortcut, threadFlows.presets, flow));
  const metaChanged = $derived(normalizeShortcut(draft.shortcut) !== normalizeShortcut(flow.shortcut) || draft.name !== flow.name || draft.description !== flow.description || draft.category !== flow.category || draft.icon !== flow.icon);
  const changes = $derived(changedPaths(flow.config, draft.config).length + (metaChanged ? 1 : 0) + (pending ? 1 : 0));
  const dirty = $derived(isNew || changes > 0);
  // A new flow is named first.
  let nameBox = $state<HTMLInputElement>();
  $effect(() => { if (untrack(() => isNew)) nameBox?.select(); });
  let leaving = false;
  $effect(() => guardUnsaved(() => !leaving && (isNew ? changes > 0 : dirty), { what: draft.name ? `“${draft.name}”` : 'this flow' }));

  const problem = $derived(!draft.name.trim() ? 'Give the flow a name.' : shortcutWhy ? `Shortcut: ${shortcutWhy}` : (configProblem(draft.config) ?? (checkProblem && `Unfinished check: ${checkProblem}`)));
  const set = (patch: Partial<FlowPreset>): void => { draft = { ...draft, ...patch }; };

  /** What Save sends: the edits with the open check in its place. */
  const complete = (): FlowPreset => ({
    ...draft,
    shortcut: normalizeShortcut(draft.shortcut) || null,
    config: checkForm && pending ? withPath(draft.config, 'checks', withCheck(draft.config.checks, checkForm)) : draft.config,
  });
  async function save(): Promise<void> {
    if (problem || busy) return;
    busy = true;
    try {
      const saved = await threadFlows.savePreset(complete(), workspaceId);
      leaving = true;
      toasts.success(isNew ? `Added “${saved.name}”` : `Saved “${saved.name}”`, isNew ? 'Choose it when you create a work item.' : 'Work items that have not started use it from now on.');
      ondone(saved.id);
    } catch (e) {
      toastError('Couldn’t save the flow', e);
    } finally {
      busy = false;
    }
  }
  async function remove(): Promise<void> {
    const ok = flow.builtin
      ? await confirmer.ask(`Your changes to “${flow.name}” are dropped: its shortcut, steps, models and limits go back to Otto’s own.`, { title: 'Reset to default?', confirmLabel: 'Reset flow', danger: true })
      : await confirmer.ask(`“${flow.name}” leaves your flows. Work items already started keep running with it; queued ones need another flow.`, { title: 'Delete flow?', confirmLabel: 'Delete flow', danger: true });
    if (!ok) return;
    busy = true;
    try {
      await threadFlows.deletePreset(flow, workspaceId);
      leaving = true;
      toasts.success(flow.builtin ? `Reset “${flow.name}”` : `Deleted “${flow.name}”`);
      ondone(flow.builtin ? flow.id : null);
    } catch (e) {
      toastError(flow.builtin ? 'Couldn’t reset the flow' : 'Couldn’t delete the flow', e);
    } finally {
      busy = false;
    }
  }
  function menu(e: MouseEvent): void {
    ctxMenu.show(e, [
      { label: 'Duplicate', icon: 'copy', disabled: !canEdit, action: () => onduplicate(checkProblem ? draft : complete()) },
      ...(flow.builtin ? [{ label: 'Reset to default…', icon: 'refresh', disabled: !edited || !canEdit, action: () => void remove() }] : [{ label: 'Delete…', icon: 'trash', danger: true, disabled: !canEdit, action: () => void remove() }]),
    ]);
  }
</script>

<div class="fd" data-testid="flow-detail">
  <div class="fd-scroll">
    <header class="fd-head">
      <Icon name={presetIcon(draft.icon)} size={24} />
      <div class="fd-title">
        <h2 dir="auto">{draft.name || 'New flow'}</h2>
        <p>{presetSummary(draft.config)}</p>
      </div>
      <Badge tone="neutral" label={isNew ? 'Not saved' : flow.builtin ? (edited ? 'Built in, changed here' : 'Built in') : 'Yours'} />
      {#if !isNew}
        <button type="button" class="btn small" data-testid="flow-use" onclick={() => onuse(flow)}>Use in a work item</button>
        <button type="button" class="icon-btn" aria-label="Flow actions" title="More" aria-haspopup="menu" data-testid="flow-menu" onclick={menu}><Icon name="more" size={16} /></button>
      {/if}
    </header>

    <div class="fd-meta">
      <div class="field"><label for="{uid}-n">Name</label><input id="{uid}-n" bind:this={nameBox} class="input" dir="auto" maxlength="80" value={draft.name} disabled={!canEdit || busy} data-testid="flow-edit-name" oninput={(e) => set({ name: e.currentTarget.value })} /></div>
      <div class="field"><label for="{uid}-c">Category</label><select id="{uid}-c" class="input" value={draft.category} disabled={!canEdit || busy} onchange={(e) => set({ category: e.currentTarget.value as FlowCategory })}>{#each CATEGORIES as c (c.id)}<option value={c.id}>{c.label}</option>{/each}</select></div>
      <div class="field"><label for="{uid}-i">Icon</label><select id="{uid}-i" class="input" value={draft.icon} disabled={!canEdit || busy} onchange={(e) => set({ icon: e.currentTarget.value })}>{#if !ICONS.includes(draft.icon)}<option value={draft.icon}>{draft.icon}</option>{/if}{#each ICONS as i (i)}<option value={i}>{ICON_WORD[i]}</option>{/each}</select></div>
      <div class="field wide"><label for="{uid}-s">Shortcut</label><input id="{uid}-s" class="input fd-key" dir="ltr" maxlength="80" autocomplete="off" autocapitalize="off" spellcheck="false" placeholder="/myflow" value={draft.shortcut ?? ''} disabled={!canEdit || busy} aria-invalid={!!shortcutWhy} aria-describedby="{uid}-sh" data-testid="flow-edit-shortcut" oninput={(e) => set({ shortcut: e.currentTarget.value })} onblur={() => set({ shortcut: normalizeShortcut(draft.shortcut) || null })} />
        {#if shortcutWhy}<span class="field-error" id="{uid}-sh" use:announceShown={{ text: shortcutWhy, assertive: true }}>{shortcutWhy}</span>
        {:else}<span class="hint" id="{uid}-sh">{isCombo(draft.shortcut) ? 'Key combos no longer start a flow. Use a word like /myflow.' : 'Type it first in a new thread’s message to send the message to Factory with this flow.'}</span>{/if}</div>
      <div class="field wide"><label for="{uid}-d">What it is for</label><textarea id="{uid}-d" class="input grow" style:--min-rows={2} dir="auto" value={draft.description} disabled={!canEdit || busy} data-testid="flow-edit-description" oninput={(e) => set({ description: e.currentTarget.value })}></textarea></div>
    </div>

    <FlowConfigEditor config={draft.config} base={flow.config} {workspaceId} disabled={!canEdit || busy} bind:tab bind:checkForm onchange={(path, v) => (draft = { ...draft, config: withPath(draft.config, path, v) })} />
  </div>

  {#if dirty && canEdit}
    <footer class="fd-bar">
      <span use:announceShown={problem ?? 'Unsaved changes'}>{problem ?? (isNew ? 'A new flow for this workspace' : changes === 1 ? '1 unsaved change' : `${changes} unsaved changes`)}</span>
      <button type="button" class="btn" disabled={busy} data-testid="flow-discard" onclick={() => { if (isNew) { leaving = true; ondone(null); } else { draft = safeJsonClone(flow); checkForm = null; } }}>{isNew ? 'Cancel' : 'Discard'}</button>
      <button type="button" class="btn primary" disabled={!!problem || busy} data-testid="flow-save" onclick={() => void save()}>{busy ? 'Saving…' : isNew ? 'Add flow' : 'Save flow'}</button>
    </footer>
  {/if}
</div>

<style>
  .fd {
    flex: 1;
    min-block-size: 0;
    min-inline-size: 0;
    display: flex;
    flex-direction: column;
  }
  .fd-scroll {
    flex: 1;
    min-block-size: 0;
    overflow-y: auto;
    padding: var(--sp-6) var(--sp-8) var(--sp-8);
  }
  .fd-scroll > :global(*) {
    max-inline-size: 860px;
    margin-inline: auto;
  }
  .fd-head {
    display: flex;
    align-items: center;
    gap: var(--sp-5);
    padding-block-end: var(--sp-6);
  }
  .fd-head > :global(svg) {
    flex: none;
    color: var(--text-dim);
  }
  .fd-title {
    flex: 1;
    min-inline-size: 0;
  }
  h2 {
    margin: 0;
    font-size: var(--fs-xl);
    font-weight: 600;
    overflow-wrap: anywhere;
  }
  .fd-title p {
    margin: var(--sp-1) 0 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .fd-meta {
    display: grid;
    grid-template-columns: minmax(0, 2fr) minmax(0, 1fr) minmax(0, 1fr);
    gap: 0 var(--sp-6);
    padding-block-end: var(--sp-4);
  }
  .fd-meta .wide {
    grid-column: 1 / -1;
  }
  .fd-bar {
    display: flex;
    align-items: center;
    gap: var(--sp-4);
    padding: var(--sp-5) var(--sp-8);
    border-block-start: 1px solid var(--separator);
    background: var(--surface);
  }
  .fd-bar span {
    flex: 1;
    min-inline-size: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  @media (max-width: 1024px) {
    .fd-meta :global(.input) {
      font-size: 16px; /* ui-guards: allow — 16px stops iOS zoom-on-focus */
    }
  }
  @media (max-width: 640px) {
    .fd-scroll,
    .fd-bar {
      padding-inline: var(--sp-6);
    }
    .fd-head {
      flex-wrap: wrap;
    }
    .fd-title {
      flex-basis: 70%;
    }
    .fd-meta {
      grid-template-columns: minmax(0, 1fr) minmax(0, 1fr);
    }
    .fd-meta .field:first-child {
      grid-column: 1 / -1;
    }
  }
  .field-error {
    font-size: var(--fs-s);
    color: var(--danger);
  }
  .fd-key {
    max-inline-size: 260px;
    font-family: var(--font-mono);
  }
</style>
