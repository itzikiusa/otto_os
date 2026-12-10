<script lang="ts">
  // A pprof flame graph (icicle: callers on top) for IdeGoProfileView. Click a frame to
  // zoom into it; the breadcrumb zooms back out; the focused frame opens its source.
  // The zoom is kept with the panel's view.
  import { ide } from '../ideStore.svelte';
  import type { GoFlameNode } from '../../../lib/api/types';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { flameFocus, flameRects, formatValue } from './ideGoOptModel';
  import { ideGoOpt } from './ideGoOptState.svelte';

  interface Props { root: GoFlameNode; unit: string }
  let { root, unit }: Props = $props();

  const focus = $derived(flameFocus(root, ideGoOpt.view.flameZoom));
  const rects = $derived(flameRects(focus.node, focus.path));
  const depth = $derived(rects.reduce((m, r) => Math.max(m, r.depth), 0) + 1);
  const rowH = $derived(viewport.isMobile ? 28 : 18);
  const share = (n: GoFlameNode): string => `${((n.value / (root.value || 1)) * 100).toFixed(1)}%`;
  // A warm mix per name (warning ↔ danger), so one function keeps its colour while zooming.
  const mix = (name: string): number => {
    let h = 0;
    for (let i = 0; i < name.length; i++) h = (h * 31 + name.charCodeAt(i)) % 101;
    return h;
  };
</script>

<div class="fg">
  <nav class="fg-crumbs" aria-label="Flame graph zoom">
    <button type="button" class="fg-crumb" onclick={() => ideGoOpt.patch({ flameZoom: [] })}>all</button>
    {#each focus.path as name, i (i)}
      <span aria-hidden="true">›</span>
      <button type="button" class="fg-crumb" title={name} onclick={() => ideGoOpt.patch({ flameZoom: focus.path.slice(0, i + 1) })}>{name.split('/').pop()}</button>
    {/each}
    {#if focus.node.file?.startsWith('/')}
      <button type="button" class="btn small ghost fg-open" onclick={() => void ide.openFile(focus.node.file!, { line: focus.node.line })}>Open source</button>
    {/if}
    <span class="fg-val">{formatValue(focus.node.value, unit)} · {share(focus.node)}</span>
  </nav>
  <div class="fg-body">
    <div class="fg-canvas" style:block-size="{depth * rowH}px">
      {#each rects as r (r.path.join('\u0000'))}
        <button
          type="button"
          class="fg-frame"
          style:inset-inline-start="{r.x * 100}%"
          style:inline-size="{r.w * 100}%"
          style:inset-block-start="{r.depth * rowH}px"
          style:block-size="{rowH - 1}px"
          style:--fg-m="{mix(r.node.name)}%"
          title="{r.node.name}\n{formatValue(r.node.value, unit)} ({share(r.node)})"
          onclick={() => ideGoOpt.patch({ flameZoom: r.path })}
        >{r.w > 0.03 ? r.node.name.split('/').pop() : ''}</button>
      {/each}
    </div>
  </div>
</div>

<style>
  .fg { flex: 1; min-block-size: 0; display: flex; flex-direction: column; }
  .fg-crumbs { display: flex; align-items: center; gap: 4px; flex-wrap: wrap; padding: 4px 10px; font-size: var(--fs-xs); color: var(--text-dim); border-block-end: 1px solid var(--separator); }
  .fg-crumb { border: 0; background: transparent; color: var(--accent-text); font-size: var(--fs-xs); cursor: pointer; max-inline-size: 220px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; padding: 2px; }
  .fg-open { margin-inline-start: auto; }
  .fg-val { font-variant-numeric: tabular-nums; }
  .fg-body { flex: 1; min-block-size: 0; overflow-y: auto; padding: 6px 10px; }
  .fg-canvas { position: relative; inline-size: 100%; }
  .fg-frame {
    position: absolute; overflow: hidden; padding-inline: 4px; border: 0; border-radius: 2px;
    background: color-mix(in oklab, color-mix(in oklab, var(--warning) var(--fg-m), var(--danger)) 55%, var(--surface)); color: var(--text);
    font-family: var(--font-mono); font-size: var(--fs-xs); line-height: 1; text-align: start; white-space: nowrap; text-overflow: ellipsis; cursor: pointer;
  }
  .fg-frame:hover, .fg-frame:focus-visible { filter: brightness(1.08); outline: 1px solid var(--text); outline-offset: -1px; }
  @media (pointer: coarse) { .fg-crumb, .fg-open { min-block-size: var(--hit-min); } }
</style>
