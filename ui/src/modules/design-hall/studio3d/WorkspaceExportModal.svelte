<script lang="ts">
  // Workspace-confined asset export sheet shared by 3D Studio (GLB/glTF/OBJ)
  // and Voice Studio (TTS WAV/MP3/M4A/AIFF). Backend enforces workspace root
  // confinement, symlink/traversal rejection and explicit overwrite opt-in.
  import { untrack } from 'svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { ApiError } from '../../../lib/api/client';
  import { loadErrorText } from '../../../lib/loadError';
  import { toasts } from '../../../lib/toast.svelte';
  import type { ExportWorkspaceResp } from '../../../lib/api/types';
  import {
    MODEL_EXPORT_PRESETS,
    previewModelExportTransforms,
    type ExportTargetPreset,
    type ModelTransformSpec,
  } from './mediaQa';

  const DEFAULT_SOURCE_TRANSFORM: ModelTransformSpec = {
    unit: 'meters',
    upAxis: 'Y',
    forwardAxis: '-Z',
    handedness: 'right',
    scale: [1, 1, 1],
    boundsExtents: [1, 1, 1],
  };

  interface Props {
    title: string;
    defaultPath: string;
    hint?: string;
    /** Optional 3D model transform metadata for pre-export scale & orientation preview (OT-34.19). */
    modelTransform?: ModelTransformSpec | null;
    versionSeq?: number;
    onexport: (relativePath: string, overwrite: boolean) => Promise<ExportWorkspaceResp>;
    onclose: () => void;
    onexported?: (resp: ExportWorkspaceResp) => void;
  }
  let { title, defaultPath, hint, modelTransform = null, versionSeq = 1, onexport, onclose, onexported }: Props = $props();

  let relativePath = $state(untrack(() => defaultPath));
  let overwrite = $state(false);
  let busy = $state(false);
  let error = $state<string | null>(null);
  let conflictExists = $state(false);
  let presetId = $state<ExportTargetPreset['id']>('gltf');
  const isModelExport = $derived(
    modelTransform !== null || /\.(glb|gltf|obj)$/i.test(relativePath.trim()),
  );
  const selectedPreset = $derived(
    MODEL_EXPORT_PRESETS.find((p) => p.id === presetId) ?? MODEL_EXPORT_PRESETS[0],
  );
  const transformPreview = $derived(
    isModelExport
      ? previewModelExportTransforms(
          versionSeq,
          modelTransform ?? DEFAULT_SOURCE_TRANSFORM,
          selectedPreset.label,
          selectedPreset.spec,
          'byte_copy',
        )
      : null,
  );

  function editPath(path: string): void {
    if (busy) return;
    relativePath = path;
    overwrite = conflictExists = false;
    error = null;
  }

  function cancel(): void {
    if (!busy) onclose();
  }

  async function submit(): Promise<void> {
    const clean = relativePath.trim();
    if (!clean || busy) return;
    busy = true;
    error = null;
    try {
      const resp = await onexport(clean, overwrite);
      toasts.success('Exported to workspace', resp.path);
      onexported?.(resp);
      onclose();
    } catch (e) {
      if (e instanceof ApiError && e.status === 409) {
        conflictExists = true;
        error = 'A file already exists at that path. Enable Overwrite to replace it.';
      } else {
        error = loadErrorText(e);
      }
    } finally {
      busy = false;
    }
  }
</script>

<Modal {title} width={480} onclose={cancel} dismissable={!busy}>
  <form
    class="we"
    onsubmit={(e) => {
      e.preventDefault();
      void submit();
    }}
    data-testid="workspace-export-modal"
  >
    <div class="we-field">
      <label for="we-path">Workspace-relative path</label>
      <input
        id="we-path"
        dir="ltr"
        type="text"
        class="input"
        value={relativePath}
        oninput={(event) => editPath(event.currentTarget.value)}
        disabled={busy}
        placeholder="assets/models/hero.glb"
        required
        data-testid="workspace-export-path"
      />
      {#if hint}<span class="we-hint">{hint}</span>{/if}
    </div>

    <label class="we-check">
      <input type="checkbox" bind:checked={overwrite} disabled={busy} />
      <span>Overwrite existing file if present</span>
    </label>

    {#if transformPreview}
      <div class="we-xform" data-testid="workspace-export-transform-preview">
        <div class="we-field">
          <label for="we-preset">Target engine scale &amp; orientation check (v{transformPreview.versionSeq})</label>
          <select id="we-preset" class="input" bind:value={presetId} disabled={busy}>
            {#each MODEL_EXPORT_PRESETS as p (p.id)}
              <option value={p.id}>{p.label}</option>
            {/each}
          </select>
        </div>
        <div class="we-xsub">Exported file (direct byte copy — source geometry unchanged)</div>
        <div class="we-xgrid mono" data-testid="workspace-export-actual-transform">
          <span>Scale: {transformPreview.unitScaleMultiplier}x ({transformPreview.effectiveScale.join(', ')})</span>
          <span>Rotation: [{transformPreview.rotationDeltaDeg.join('°, ')}°]</span>
          <span>Extents ({transformPreview.targetUnit}): {transformPreview.resultingExtents.join(' × ')}</span>
          <span>Handedness: {transformPreview.handednessFlipped ? 'flipped' : 'unchanged'}</span>
        </div>
        <div class="we-xsub">Hypothetical {transformPreview.targetPreset} import conversion (not baked into file)</div>
        <div class="we-xgrid mono" data-testid="workspace-export-engine-expectation">
          <span>Engine scale: {transformPreview.hypotheticalEngineConversion.unitScaleMultiplier}x</span>
          <span>Engine rot: [{transformPreview.hypotheticalEngineConversion.rotationDeltaDeg.join('°, ')}°]</span>
          <span>Engine extents ({transformPreview.hypotheticalEngineConversion.targetUnit}): {transformPreview.hypotheticalEngineConversion.resultingExtents.join(' × ')}</span>
          <span>Handedness: {transformPreview.hypotheticalEngineConversion.handednessFlipped ? 'flip needed' : 'matches'}</span>
        </div>
        {#if transformPreview.warnings.length > 0}
          <ul class="we-xwarn">
            {#each transformPreview.warnings as w (w)}
              <li><Icon name="warning" size={12} /> {w}</li>
            {/each}
          </ul>
        {/if}
      </div>
    {/if}

    {#if error}
      <p class="we-err" use:announceShown={{ text: error, assertive: true }}>
        <Icon name="warning" size={12} /> {error}
      </p>
    {/if}
    {#if conflictExists && !overwrite}
      <p class="we-hint">Check “Overwrite existing file” above to replace the file safely.</p>
    {/if}
  </form>

  {#snippet footer()}
    <button type="button" class="btn" onclick={cancel} disabled={busy}>Cancel</button>
    <button
      type="button"
      class="btn primary"
      disabled={!relativePath.trim() || busy}
      onclick={() => void submit()}
      data-testid="workspace-export-submit"
    >{busy ? 'Exporting…' : 'Export to workspace'}</button>
  {/snippet}
</Modal>

<style>
  .we {
    display: flex;
    flex-direction: column;
    gap: 12px;
    max-block-size: 72dvh;
    overflow-y: auto;
    min-block-size: 0;
  }
  .we-field {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .we-field label {
    font-size: var(--fs-xs);
    font-weight: 600;
    letter-spacing: 0.06em;
    text-transform: uppercase;
    color: var(--text-dim);
  }
  .we-hint {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    margin: 0;
  }
  .we-check {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-s);
    color: var(--text);
    cursor: pointer;
  }
  .we-err {
    margin: 0;
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 8px 10px;
    border-radius: var(--radius-s);
    background: var(--danger-soft);
    color: var(--danger);
    font-size: var(--fs-s);
  }
  .we-xform {
    display: flex;
    flex-direction: column;
    gap: 8px;
    padding-block: 10px;
    padding-inline: 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface-2);
  }
  .we-xsub {
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text);
  }
  .we-xgrid {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(180px, 1fr));
    gap: 4px 10px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .we-xwarn {
    margin: 0;
    padding: 0;
    list-style: none;
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: var(--fs-xs);
    color: var(--warning);
  }
  .we-xwarn li {
    display: flex;
    align-items: flex-start;
    gap: 6px;
  }
  @media (pointer: coarse) {
    .we :global(.input) {
      min-block-size: 40px;
      font-size: 16px; /* ui-guards: allow */
    }
  }
</style>
