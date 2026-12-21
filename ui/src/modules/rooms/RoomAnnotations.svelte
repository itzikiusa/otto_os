<script lang="ts">
  import type { Snippet } from 'svelte';
  import type { RoomAction, RoomSnapshot, RoomPresentation, RoomAnnotationTool, RoomPoint } from '../../lib/api/room-types';
  import { normalizedPoint, nextExpiry } from './room-state';
  let { room, source, send, children }: {room: RoomSnapshot; source: RoomPresentation; send: (action: RoomAction) => boolean; children: Snippet} = $props();
  let tool = $state<RoomAnnotationTool>('pointer'), drawing = $state(false), points = $state<RoomPoint[]>([]);
  let strokeEpoch = 0, grantEpoch = 0, now = $state(Date.now());
  const grant = $derived(room.annotation_grants?.find(g => g.source_id === source.id && g.member_id === room.member_id));
  const allowed = $derived(room.annotations_enabled !== false && grant?.allowed && !grant.blocked);
  const owner = $derived(source.member_id === room.member_id);
  const host = $derived(room.host_member_id === room.member_id);
  // Expiry is parsed once per mark; `now` advances only when the earliest live
  // mark expires (one timer, re-armed when marks change), never on a fixed tick.
  const sourceMarks = $derived((room.annotations ?? []).filter(a => a.source_id === source.id && a.source_generation === source.generation && a.clear_epoch === source.clear_epoch).map(mark => ({mark, expires: Date.parse(mark.expires_at)})));
  const marks = $derived(sourceMarks.filter(m => m.expires > now).map(m => m.mark));
  $effect(() => {
    const at = nextExpiry(sourceMarks.map(m => m.expires), now);
    if (at === null) return;
    const timer = setTimeout(() => now = Date.now(), Math.max(0, at - Date.now()) + 16);
    return () => clearTimeout(timer);
  });
  // Keyboard placement (Point / Highlight): a focusable surface with a visible cursor.
  let kb = $state<{x: number, y: number} | null>(null), anchor = $state<RoomPoint | null>(null), kbNote = $state('');
  const keyboardTool = $derived(tool !== 'pen');
  $effect(() => { if (!allowed) { drawing = false; points = []; kb = null; anchor = null; kbNote = ''; } });
  $effect(() => { void tool; anchor = null; kbNote = ''; });
  const clamp = (v: number) => Math.min(1, Math.max(0, v));
  function kbFocus() { if (allowed && !kb) kb = {x: 0.5, y: 0.5}; }
  function kbBlur() { kb = null; anchor = null; kbNote = ''; }
  function kbSend(pts: RoomPoint[]) {
    if (!allowed) return;
    send({type: 'annotation', source_id: source.id, source_generation: source.generation, clear_epoch: source.clear_epoch, grant_epoch: grant?.epoch ?? 0, tool, points: pts});
  }
  function kbKey(event: KeyboardEvent) {
    if (!allowed || !kb || event.altKey || event.ctrlKey || event.metaKey) return;
    const step = event.shiftKey ? 0.1 : 0.02;
    const d = event.key === 'ArrowLeft' ? [-step, 0] : event.key === 'ArrowRight' ? [step, 0] : event.key === 'ArrowUp' ? [0, -step] : event.key === 'ArrowDown' ? [0, step] : null;
    if (d) { event.preventDefault(); kb = {x: clamp(kb.x + d[0]), y: clamp(kb.y + d[1])}; return; }
    if (event.key === 'Enter') {
      event.preventDefault();
      if (tool === 'pointer') { kbSend([{...kb}]); kbNote = 'Pointer placed.'; }
      else if (!anchor) { anchor = {...kb}; kbNote = 'First corner set. Move to the opposite corner and press Enter.'; }
      else { kbSend([anchor, {...kb}]); anchor = null; kbNote = 'Highlight placed.'; }
    } else if (event.key === 'Escape' && anchor) { event.preventDefault(); event.stopPropagation(); anchor = null; kbNote = 'Placement canceled.'; }
  }
  let svgEl = $state<SVGSVGElement | null>(null);
  let svgRect: { left: number; top: number; width: number; height: number } | null = null;
  let queuedMovePoints: RoomPoint[] = [];
  let moveRaf = 0;

  const memberNameById = $derived.by(() => {
    const map = new Map<string, string>();
    for (const m of room.members ?? []) map.set(m.id, m.name);
    return map;
  });

  function refreshSvgRect(): void {
    if (!svgEl) {
      svgRect = null;
      return;
    }
    const r = svgEl.getBoundingClientRect();
    svgRect = { left: r.left, top: r.top, width: r.width, height: r.height };
  }

  $effect(() => {
    const el = svgEl;
    if (!el) {
      svgRect = null;
      return;
    }
    let rectRaf = 0;
    const schedule = (): void => {
      if (rectRaf) return;
      rectRaf = requestAnimationFrame(() => {
        rectRaf = 0;
        refreshSvgRect();
      });
    };
    const ro = new ResizeObserver(schedule);
    ro.observe(el);
    refreshSvgRect();
    window.addEventListener('resize', schedule);
    window.addEventListener('scroll', schedule, { capture: true, passive: true });
    return () => {
      if (rectRaf) cancelAnimationFrame(rectRaf);
      if (moveRaf) {
        cancelAnimationFrame(moveRaf);
        moveRaf = 0;
      }
      queuedMovePoints = [];
      ro.disconnect();
      window.removeEventListener('resize', schedule);
      window.removeEventListener('scroll', schedule, true);
      svgRect = null;
    };
  });

  function flushQueuedPoints(): void {
    moveRaf = 0;
    if (!drawing || queuedMovePoints.length === 0) {
      queuedMovePoints = [];
      return;
    }
    const batch = queuedMovePoints;
    queuedMovePoints = [];
    if (tool === 'highlight') {
      points = [points[0], batch[batch.length - 1]];
    } else {
      const remaining = 64 - points.length;
      if (remaining > 0) points = [...points, ...batch.slice(0, remaining)];
    }
  }

  function position(event: PointerEvent) {
    if (!svgRect) refreshSvgRect();
    return normalizedPoint(
      event.clientX,
      event.clientY,
      svgRect ?? { left: 0, top: 0, width: 0, height: 0 },
      source.width,
      source.height,
    );
  }
  function begin(event: PointerEvent) {
    if (!allowed || event.button !== 0) return;
    refreshSvgRect();
    const p = position(event); if (!p) return;
    event.preventDefault(); (event.currentTarget as SVGElement).setPointerCapture(event.pointerId);
    queuedMovePoints = [];
    strokeEpoch = source.clear_epoch; grantEpoch = grant?.epoch ?? 0; points = [p]; drawing = true;
  }
  function move(event: PointerEvent) {
    if (!drawing || !allowed || tool === 'pointer') return;
    if (tool !== 'highlight' && points.length + queuedMovePoints.length >= 64) return;
    const p = position(event);
    if (!p) return;
    if (tool === 'highlight') queuedMovePoints = [p];
    else queuedMovePoints.push(p);
    if (!moveRaf) moveRaf = requestAnimationFrame(flushQueuedPoints);
  }
  function cancelStroke() {
    if (moveRaf) {
      cancelAnimationFrame(moveRaf);
      moveRaf = 0;
    }
    queuedMovePoints = [];
    drawing = false;
    points = [];
  }
  function finish() {
    if (moveRaf) {
      cancelAnimationFrame(moveRaf);
      flushQueuedPoints();
    }
    if (drawing && allowed && points.length && (tool !== 'highlight' || points.length === 2)) send({type: 'annotation', source_id: source.id, source_generation: source.generation, clear_epoch: strokeEpoch, grant_epoch: grantEpoch, tool, points});
    drawing = false; points = [];
  }
  function polyline(value: RoomPoint[]) { return value.map(p => `${p.x * source.width},${p.y * source.height}`).join(' '); }
  function bindPlaceSurface(node: HTMLElement): { destroy(): void } {
    node.tabIndex = 0;
    node.addEventListener('focus', kbFocus);
    node.addEventListener('blur', kbBlur);
    node.addEventListener('keydown', kbKey);
    return {
      destroy: () => {
        node.removeEventListener('focus', kbFocus);
        node.removeEventListener('blur', kbBlur);
        node.removeEventListener('keydown', kbKey);
      },
    };
  }
</script>
<div class="media-stage" style:aspect-ratio={`${source.width} / ${source.height}`}>
  {@render children()}
<svg class="annotation-overlay" class:can-draw={allowed} bind:this={svgEl} preserveAspectRatio="xMidYMid meet" viewBox={`0 0 ${source.width} ${source.height}`} aria-label={`Annotations on ${source.title}`} role="img" onpointerdown={begin} onpointermove={move} onpointerup={finish} onpointercancel={cancelStroke}>
  {#each marks as mark (mark.id)}
    {#if mark.tool === 'pointer' && mark.points[0]}<circle cx={mark.points[0].x * source.width} cy={mark.points[0].y * source.height} r={Math.max(6, source.width / 100)}><title>{memberNameById.get(mark.member_id) ?? 'Participant'}’s pointer</title></circle>
    {:else if mark.tool === 'highlight' && mark.points.length === 2}<rect class="highlight" x={Math.min(mark.points[0].x, mark.points[1].x) * source.width} y={Math.min(mark.points[0].y, mark.points[1].y) * source.height} width={Math.abs(mark.points[1].x - mark.points[0].x) * source.width} height={Math.abs(mark.points[1].y - mark.points[0].y) * source.height} />{:else}<polyline points={polyline(mark.points)} />{/if}
  {/each}
  {#if drawing}<polyline points={polyline(points)} />{/if}
  {#if kb && keyboardTool}
    {#if anchor}<rect class="highlight kb-rect" x={Math.min(anchor.x, kb.x) * source.width} y={Math.min(anchor.y, kb.y) * source.height} width={Math.abs(kb.x - anchor.x) * source.width} height={Math.abs(kb.y - anchor.y) * source.height} />{/if}
    <circle class="kb-cursor" cx={kb.x * source.width} cy={kb.y * source.height} r={Math.max(8, source.width / 80)} />
  {/if}
</svg>
{#if allowed && keyboardTool}
  <div class="place-surface" role="application" aria-label={tool === 'pointer' ? `Place a pointer on ${source.title}` : `Place a highlight on ${source.title}`} aria-describedby={`place-help-${source.id}`} use:bindPlaceSurface></div>
  <span class="sr-only" id={`place-help-${source.id}`}>Arrow keys move the cursor, Shift for larger steps. {tool === 'pointer' ? 'Enter places the pointer.' : 'Enter sets the first corner, then Enter again completes the highlight.'} Escape cancels. Tab leaves.</span>
  <span class="sr-only" role="status" aria-live="polite">{kbNote}</span>
{/if}
</div>
<div class="annotation-tools">
  {#if marks.length}<span>{[...new Set(marks.map(mark => memberNameById.get(mark.member_id) ?? 'Participant'))].join(', ')} marked {memberNameById.get(source.member_id) ?? 'a participant'}’s {source.title}</span>{/if}
  {#if allowed}<div class="tools" role="group" aria-label="Annotation tool">
    {#each ['pointer', 'highlight', 'pen'] as value}<button class="btn small" aria-pressed={tool === value} onclick={() => tool = value as RoomAnnotationTool}>{value === 'pointer' ? 'Point' : value === 'highlight' ? 'Highlight' : 'Draw'}</button>{/each}
    <button class="btn small" onclick={() => send({type: 'undo_annotation', source_id: source.id})}>Undo my mark</button>
  </div>
  {:else if !grant?.blocked && room.annotations_enabled !== false}<button class="btn small" disabled={grant?.requested} onclick={() => send({type: 'request_annotation', source_id: source.id})}>{grant?.requested ? 'Annotation requested' : 'Request annotation'}</button>
  {:else}<span>Annotations {grant?.blocked ? 'revoked by host' : 'disabled'}</span>{/if}
  {#if owner || host}<button class="btn small" onclick={() => send({type: 'clear_annotations', source_id: source.id})}>Clear marks</button>{/if}
</div>

{#if owner || host}<div class="requests">{#each room.annotation_grants?.filter(g => g.source_id === source.id && g.member_id !== room.member_id) ?? [] as permission (permission.member_id)}
  {@const memberName = memberNameById.get(permission.member_id) ?? 'participant'}
  {#if owner && permission.requested && !permission.blocked}<button class="btn small" onclick={() => send({type: 'grant_annotation', source_id: source.id, member_id: permission.member_id, allowed: true})}>Allow {memberName} to draw</button>{/if}
  {#if permission.allowed}<button class="btn small" onclick={() => host ? send({type: 'revoke_annotation', source_id: source.id, member_id: permission.member_id, blocked: true}) : send({type: 'grant_annotation', source_id: source.id, member_id: permission.member_id, allowed: false})}>Revoke {memberName}’s drawing</button>{/if}
{/each}</div>{/if}
<style>
  .place-surface { position: absolute; inset: 0; pointer-events: none; border-radius: var(--radius-s); }
  .place-surface:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .kb-cursor { stroke: var(--accent-solid); stroke-width: 2px; fill: var(--accent-soft); vector-effect: non-scaling-stroke; }
  .kb-rect { stroke-dasharray: 6 4; }
  .sr-only { position: absolute; width: 1px; height: 1px; overflow: hidden; clip: rect(0 0 0 0); white-space: nowrap; }
  .annotation-overlay { position: absolute; inset: 0; width: 100%; height: 100%; pointer-events: none; fill: none; stroke: var(--accent-solid); stroke-width: 3px; }
  .annotation-overlay.can-draw { pointer-events: auto; touch-action: none; cursor: crosshair; }
  polyline { vector-effect: non-scaling-stroke; stroke-linecap: round; stroke-linejoin: round; } .highlight { stroke: var(--warning); fill: var(--warning-soft); stroke-width: 2px; } circle { fill: var(--accent-soft); }
  .annotation-tools, .tools, .requests { display: flex; gap: 8px; flex-wrap: wrap; align-items: center; }
  .media-stage { position: relative; max-height: 42vh; margin-inline: auto; }
  .annotation-tools, .requests { background: var(--surface); padding: 8px; font-size: var(--fs-s); overflow-wrap: anywhere; }
  .requests:empty { display: none; }
  .requests :global(button) { height: auto; min-height: 22px; white-space: normal; text-align: start; max-width: 100%; }
</style>
