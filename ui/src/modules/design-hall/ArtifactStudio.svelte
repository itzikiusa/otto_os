<script lang="ts">
  import type { Snippet } from 'svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import type { DesignArtifact } from '../../lib/api/types';
  import { DEVICES, type DeviceKind } from '../../lib/design/DeviceFrame.svelte';
  import { formatLabel, renderKind, studioInfo } from './model';

  interface Props {
    artifact: DesignArtifact;
    textual: boolean;
    showSource: boolean;
    device: DeviceKind;
    detailsShown: boolean;
    setDetails: (open: boolean) => void;
    notices: Snippet;
    children: Snippet;
    inspector: Snippet;
  }
  let {
    artifact, textual, showSource = $bindable(), device = $bindable(),
    detailsShown, setDetails, notices, children, inspector,
  }: Props = $props();
</script>

<div class="studio">
  <section class="center" aria-label="Design">
    <div class="toolbar">
      {#if renderKind(artifact.format) === 'html'}
        <div class="segmented" role="group" aria-label="Device frame">
          {#each DEVICES as d (d.id)}
            <button aria-pressed={device === d.id} class:active={device === d.id} onclick={() => (device = d.id)}>{d.label}</button>
          {/each}
        </div>
      {/if}
      {#if textual}
        <button class="btn small ghost" class:on={showSource} aria-pressed={showSource} onclick={() => (showSource = !showSource)} data-testid="design-source-toggle">
          <Icon name="file" size={12} /> Source
        </button>
      {/if}
      <span class="fmt">{formatLabel(artifact.format)} · {studioInfo(artifact.studio).name}</span>
      <span class="grow"></span>
      <!-- The Detail pane's toggle (⌥⌘B): what it holds, not the panel glyph. -->
      <button class="btn small ghost" class:on={detailsShown} aria-pressed={detailsShown} aria-label={detailsShown ? 'Hide design details' : 'Show design details'} title="Design details: Otto, versions, links, comments (⌥⌘B)" onclick={() => setDetails(!detailsShown)} data-testid="design-details-toggle"><Icon name="info" size={12} /> Details</button>
      {@render notices()}
    </div>
    {@render children()}
  </section>
  {@render inspector()}
</div>

<style>
  /* The stage and the Detail pane at the end of the row. */
  .studio {
    flex: 1;
    min-height: 0;
    display: flex;
  }
  .center {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
    background: var(--term-bg);
    background-image: radial-gradient(color-mix(in srgb, var(--text) 9%, transparent) 1px, transparent 1px);
    background-size: 16px 16px;
  }
  .toolbar {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px;
    min-height: 40px;
    padding: 6px 12px;
    border-block-end: 1px solid var(--border);
    background: var(--bg);
  }
  .toolbar .on {
    background: var(--accent-soft);
  }
  .fmt {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .grow {
    flex: 1;
  }
</style>
