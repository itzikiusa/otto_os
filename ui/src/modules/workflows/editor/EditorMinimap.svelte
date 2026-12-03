<script lang="ts">
  // Toggleable SVG minimap for workflows with >= 6 nodes: shows all laid-out
  // steps, edges, selection highlight, and the current viewport frame; click or
  // drag to pan the canvas.
  import type { WorkflowGraph } from '../../../lib/api/types';
  import { CARD_H, CARD_W, type Layout } from './autoLayout';

  interface Props {
    graph: WorkflowGraph;
    layout: Layout;
    selectedId: string | null;
    tx: number;
    ty: number;
    zoom: number;
    viewW: number;
    viewH: number;
    onpan: (tx: number, ty: number) => void;
  }
  let { graph, layout, selectedId, tx, ty, zoom, viewW, viewH, onpan }: Props = $props();

  const MAP_W = 160;
  const MAP_H = 112;
  const PAD = 16;

  const boundsW = $derived(Math.max(layout.width + PAD * 2, CARD_W + PAD * 2));
  const boundsH = $derived(Math.max(layout.height + PAD * 2, CARD_H + PAD * 2));
  const scale = $derived(Math.min((MAP_W - 12) / boundsW, (MAP_H - 12) / boundsH));
  const offX = $derived((MAP_W - boundsW * scale) / 2 + PAD * scale);
  const offY = $derived((MAP_H - boundsH * scale) / 2 + PAD * scale);

  const vp = $derived({
    x: (-tx / zoom) * scale + offX,
    y: (-ty / zoom) * scale + offY,
    w: (viewW / zoom) * scale,
    h: (viewH / zoom) * scale,
  });

  let svgEl = $state<SVGSVGElement | null>(null);
  let dragging = false;
  let dragRect: DOMRect | null = null;

  function centerAt(clientX: number, clientY: number): void {
    const r = dragRect ?? svgEl?.getBoundingClientRect();
    if (!r) return;
    const wx = (clientX - r.left - offX) / scale;
    const wy = (clientY - r.top - offY) / scale;
    onpan(viewW / 2 - wx * zoom, viewH / 2 - wy * zoom);
  }

  function onDown(e: PointerEvent): void {
    if (e.button !== 0) return;
    e.stopPropagation();
    dragging = true;
    dragRect = svgEl?.getBoundingClientRect() ?? null;
    (e.currentTarget as Element).setPointerCapture(e.pointerId);
    centerAt(e.clientX, e.clientY);
  }
  function onMove(e: PointerEvent): void {
    if (!dragging) return;
    e.stopPropagation();
    centerAt(e.clientX, e.clientY);
  }
  function onUp(e: PointerEvent): void {
    if (!dragging) return;
    e.stopPropagation();
    dragging = false;
    dragRect = null;
  }
</script>

<div class="mm" role="region" aria-label="Workflow minimap">
  <svg
    bind:this={svgEl}
    role="application"
    aria-label="Pan workflow canvas"
    width={MAP_W}
    height={MAP_H}
    viewBox="0 0 {MAP_W} {MAP_H}"
    onpointerdown={onDown}
    onpointermove={onMove}
    onpointerup={onUp}
  >
    {#each graph.edges as e (e.id)}
      {@const a = layout.pos[e.source]}
      {@const b = layout.pos[e.target]}
      {#if a && b}
        <line
          class="mm-edge"
          x1={offX + (a.x + CARD_W / 2) * scale}
          y1={offY + (a.y + CARD_H) * scale}
          x2={offX + (b.x + CARD_W / 2) * scale}
          y2={offY + b.y * scale}
        />
      {/if}
    {/each}
    {#each graph.nodes as n (n.id)}
      {@const p = layout.pos[n.id]}
      {#if p}
        <rect
          class="mm-node"
          class:sel={selectedId === n.id}
          x={offX + p.x * scale}
          y={offY + p.y * scale}
          width={Math.max(4, CARD_W * scale)}
          height={Math.max(3, CARD_H * scale)}
          rx="1.5"
        />
      {/if}
    {/each}
    <rect class="mm-vp" x={vp.x} y={vp.y} width={Math.max(8, vp.w)} height={Math.max(8, vp.h)} rx="2" />
  </svg>
</div>

<style>
  .mm {
    position: absolute;
    inset-block-end: 12px;
    inset-inline-end: 12px;
    z-index: 3;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    box-shadow: var(--shadow-xs);
    overflow: hidden;
    touch-action: none;
  }
  svg {
    display: block;
    cursor: grab;
  }
  svg:active {
    cursor: grabbing;
  }
  .mm-edge {
    stroke: var(--border-strong);
    stroke-width: 1;
  }
  .mm-node {
    fill: var(--surface-2);
    stroke: var(--border-strong);
    stroke-width: 1;
  }
  .mm-node.sel {
    fill: var(--accent-soft);
    stroke: var(--accent);
  }
  .mm-vp {
    fill: var(--accent-soft);
    stroke: var(--accent-text);
    stroke-width: 1;
    pointer-events: none;
  }
</style>
