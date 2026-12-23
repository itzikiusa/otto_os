<script lang="ts">
  // The full flow editor, for one work item. Works on a copy: Done hands back
  // only what differs from the flow. "Save as a new flow…" keeps the same
  // changes as a flow of the person's own, and the item uses that.
  import type { FactoryConfigPatch, FlowPreset, FlowPresetConfig } from '../../../lib/api/types';
  import Modal from '../../../lib/components/Modal.svelte';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { plural } from '../../../lib/plural';
  import { toasts } from '../../../lib/toast.svelte';
  import { toastError } from '../../../lib/toastError';
  import { applyPatch, configProblem, diffConfig, patchPaths, sameValue, withPath, type FieldGroup } from '../flowFields';
  import { clonePreset } from '../flows/flowModel';
  import { threadFlows } from '../flows/threadFlowsStore.svelte';
  import { checkFormPending, checkFormProblem, withCheck, type CheckForm } from './checkDraft';
  import FlowConfigEditor from './FlowConfigEditor.svelte';

  interface Props {
    workspaceId: string;
    flowName: string;
    /** The flow behind it, to save a copy of; null = it was deleted. */
    preset: FlowPreset | null;
    /** The item's settings with nothing changed for it. */
    base: FlowPresetConfig;
    patch: FactoryConfigPatch;
    onclose: () => void;
    ondone: (patch: FactoryConfigPatch) => void;
    /** The item now uses this new flow, with nothing changed over it. */
    onsaved: (flow: FlowPreset) => void;
  }
  let { workspaceId, flowName, preset, base, patch, onclose, ondone, onsaved }: Props = $props();

  // svelte-ignore state_referenced_locally (a copy to edit; the modal is opened anew each time)
  let config = $state.raw<FlowPresetConfig>(applyPatch(base, patch));
  let tab = $state<FieldGroup>('models');
  let saving = $state(false);
  /** A check still being typed goes in with Done. */
  let checkForm = $state<CheckForm | null>(null);
  const pending = $derived(checkFormPending(checkForm, config.checks));
  const checkProblem = $derived(pending ? checkFormProblem(checkForm) : null);
  const now = $derived(diffConfig(base, checkForm && pending && !checkProblem ? withPath(config, 'checks', withCheck(config.checks, checkForm)) : config));
  const count = $derived(patchPaths(now).length);
  const problem = $derived(configProblem(config) ?? (checkProblem && `Unfinished check: ${checkProblem}`));

  async function saveAs(): Promise<void> {
    if (!preset || problem) return;
    const name = await confirmer.promptText('It is added to your flows, and this work item uses it.', {
      title: 'Save as a new flow',
      confirmLabel: 'Save flow',
      initial: `${flowName} (mine)`,
      validate: (v) => (!v.trim() ? 'A name is required.' : v.trim().length > 80 ? 'Use at most 80 characters.' : null),
    });
    if (name == null) return;
    saving = true;
    try {
      const copy = clonePreset(preset, name.trim());
      const saved = await threadFlows.savePreset({ ...copy, category: 'custom', config: applyPatch(copy.config, now) }, workspaceId);
      toasts.success(`Saved “${saved.name}”`, 'Find it under Flows.');
      onsaved(saved);
    } catch (e) {
      toastError('Couldn’t save the flow', e);
    } finally {
      saving = false;
    }
  }
</script>

<Modal title="Customize {flowName} for this item" width={860} height={720} dirty={!sameValue(now, patch) || pending} dismissable={!saving} {onclose}>
  <div class="cm" data-testid="factory-customize-modal">
    <FlowConfigEditor {config} {base} {workspaceId} forItem bind:tab bind:checkForm disabled={saving} onchange={(path, v) => (config = withPath(config, path, v))} />
  </div>
  {#snippet footer()}
    <span class="cm-count" role="status">{problem ?? (count ? `${plural(count, 'change')} for this item` : 'Nothing changed: it runs like the flow')}</span>
    {#if count}<button type="button" class="btn" disabled={saving} data-testid="customize-reset-all" onclick={() => { config = base; checkForm = null; }}>Reset all</button>{/if}
    {#if preset}<button type="button" class="btn" disabled={saving || !count || !!problem} data-testid="customize-save-as" onclick={() => void saveAs()}>Save as a new flow…</button>{/if}
    <button type="button" class="btn primary" disabled={saving || !!problem} data-testid="customize-done" onclick={() => ondone(now)}>Done</button>
  {/snippet}
</Modal>

<style>
  .cm {
    --cfg-bg: var(--surface);
  }
  .cm-count {
    flex: 1;
    min-inline-size: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
</style>
