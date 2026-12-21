<script lang="ts">
  // One step card on the editor canvas (ux.md §9.2): icon tile, name, what the
  // step does, and a third row — the step's tags (approval, loop, retry, a
  // non-default model) while editing, or, with a run shown on the canvas, its
  // state in that run as a glyph AND a word, elapsed time and the live
  // activity line (never colour alone). The outward / problem marks and the
  // connect port hang off the card.
  import Icon from '../../../lib/components/Icon.svelte';
  import type { WorkflowNode } from '../../../lib/api/types';
  import type { NodeSideEffect } from '../sideEffects';
  import type { NodeTag } from './nodeSummary';
  import { nodeIcon } from './nodeSummary';
  import type { NodeOverlay } from './runOverlay';

  interface Props {
    node: WorkflowNode;
    pos: { x: number; y: number };
    summary: string;
    tags: readonly NodeTag[];
    sideEffect: NodeSideEffect | null;
    bad?: string;
    mark?: string;
    selected: boolean;
    drop: 'valid' | 'invalid' | null;
    readOnly: boolean;
    describedBy: string;
    overlay?: NodeOverlay | null;
    onfocus: () => void;
    onblur: () => void;
    onactivate: () => void;
    oncontext: (e: MouseEvent) => void;
    onkey: (e: KeyboardEvent) => void;
    onportdown: (e: PointerEvent) => void;
    onportclick: (e: MouseEvent) => void;
  }
  let { node: n, pos: p, summary, tags, sideEffect: se, bad, mark, selected, drop, readOnly, describedBy, overlay = null,
    onfocus, onblur, onactivate, oncontext, onkey, onportdown, onportclick }: Props = $props();

  const name = $derived(n.name || n.kind);
  const line = $derived(overlay?.line || summary);
  const ariaLabel = $derived([
    `${name}: ${summary}`,
    tags.length && !overlay ? tags.map((t) => t.word).join(', ') : '',
    overlay ? `In this run: ${overlay.word}${overlay.time ? `, ${overlay.time}` : ''}${overlay.line ? `, ${overlay.line}` : ''}. Opens the step in the run` : '',
    bad ? `Problem: ${bad}` : '',
    se ? `Posts outside Otto: ${se.summary}` : '',
  ].filter(Boolean).join('. '));
</script>

<div class="ec-node" class:selected class:invalid={!!bad} class:outward={!!se} class:marked={!!mark} class:drop-target={drop === 'valid'} class:drop-invalid={drop === 'invalid'}
  class:run={!!overlay} class:needs={overlay?.needsYou} data-run-tone={overlay?.tone || undefined}
  style="inset-inline-start: {p.x}px; inset-block-start: {p.y}px;" data-testid="wf-node" data-node-id={n.id} data-kind={n.kind} data-run-status={overlay?.status}>
  <button type="button" class="ec-main" aria-pressed={overlay ? undefined : selected} aria-describedby={describedBy} aria-label={ariaLabel}
    title={overlay ? `${overlay.word}${overlay.time ? ` · ${overlay.time}` : ''} — open this step in the run` : undefined}
    {onfocus} {onblur} onclick={onactivate} oncontextmenu={oncontext} onkeydown={onkey}>
    <span class="ec-tile"><Icon name={nodeIcon(n.kind)} size={14} /></span>
    <span class="ec-text" dir="auto">
      <span class="ec-name">{name}</span>
      {#if line}<span class="ec-sum">{line}</span>{/if}
      {#if overlay}
        <span class="ec-meta ec-state" data-testid="wf-node-run-state"><Icon name={overlay.icon} size={12} /><span>{overlay.word}</span>{#if overlay.time}<span class="ec-dim">· {overlay.time}</span>{/if}</span>
      {:else if tags.length}
        <span class="ec-meta" data-testid="wf-node-tags">
          {#each tags as t (t.id)}<span class="ec-meta-item" title={t.title}><Icon name={t.icon} size={12} /><span class="ec-meta-word">{t.word}</span></span>{/each}
        </span>
      {/if}
    </span>
  </button>
  {#if bad}<span class="ec-bad" title={bad} aria-hidden="true">!</span>
  {:else if se}<span class="ec-out" title="Posts outside Otto: {se.summary}" aria-hidden="true"><Icon name="external" size={12} /></span>{/if}
  {#if mark}<span class="ec-mark">{mark}</span>{/if}
  {#if !readOnly && !overlay}
    <button type="button" class="ec-port" aria-label="Connect {name} to…" title="Drag to a step, or click to pick one"
      {onfocus} onpointerdown={onportdown} onclick={onportclick}></button>
  {/if}
</div>

<style>
  .ec-node { position: absolute; inline-size: 208px; block-size: 64px; contain: layout style; }
  .ec-main {
    display: flex;
    align-items: center;
    gap: 10px;
    inline-size: 100%;
    block-size: 100%;
    padding: 0 12px;
    border: 1px solid var(--separator);
    border-radius: var(--radius-m);
    background: var(--surface);
    box-shadow: none;
    color: var(--text);
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  .ec-node.outward .ec-main,
  .ec-node.invalid .ec-main { padding-inline-end: 24px; }
  .ec-main:hover { border-color: var(--border-strong); }
  .ec-node.selected .ec-main { border-color: var(--accent-line); background: var(--accent-soft); color: var(--accent-text); }
  .ec-node.drop-target .ec-main { border-color: var(--accent); background: var(--accent-soft); box-shadow: 0 0 0 3px var(--accent-line); }
  .ec-node.drop-invalid .ec-main { border-color: var(--danger); background: var(--danger-soft); box-shadow: 0 0 0 3px color-mix(in srgb, var(--danger) 35%, transparent); }
  .ec-node.invalid .ec-main { border-color: var(--danger); }
  .ec-node.marked .ec-main { border-color: var(--warning); background: var(--warning-soft); }
  /* A run's state: the word and glyph say it; the edge only repeats it. */
  .ec-node.run .ec-main { border-inline-start-width: 3px; }
  .ec-node[data-run-tone='success'] .ec-main { border-inline-start-color: var(--success); }
  .ec-node[data-run-tone='danger'] .ec-main { border-color: var(--danger); }
  .ec-node.needs .ec-main { border-color: var(--warning); background: var(--warning-soft); }
  .ec-node.run[data-run-status='running']:not(.needs) .ec-main { border-inline-start-color: var(--info); }
  .ec-mark {
    position: absolute;
    inset-block-start: -9px;
    inset-inline-end: 8px;
    padding-inline: 6px;
    border-radius: 999px;
    border: 1px solid var(--warning);
    background: var(--surface);
    color: var(--warning);
    font-size: var(--fs-xs);
    font-weight: 600;
  }
  .ec-main:focus-visible { outline: 2px solid var(--accent-text); outline-offset: 2px; }
  .ec-tile {
    display: grid;
    place-items: center;
    flex: none;
    inline-size: 28px;
    block-size: 28px;
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text-dim);
  }
  .ec-text { display: flex; flex-direction: column; gap: 1px; min-inline-size: 0; }
  .ec-name { font-size: var(--fs-m); font-weight: 600; white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .ec-sum { font-size: var(--fs-xs); color: var(--text-dim); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
  .ec-meta { display: flex; align-items: center; gap: var(--sp-3); min-inline-size: 0; overflow: hidden; font-size: var(--fs-xs); color: var(--text-dim); white-space: nowrap; }
  .ec-meta-item { display: inline-flex; align-items: center; gap: 4px; min-inline-size: 0; }
  .ec-meta-word { overflow: hidden; text-overflow: ellipsis; }
  .ec-state { gap: 4px; color: var(--text); font-weight: 500; }
  .ec-node[data-run-tone='danger'] .ec-state { color: var(--danger); }
  .ec-node[data-run-tone='success'] .ec-state { color: var(--success); }
  .ec-node.needs .ec-state { color: var(--warning); }
  .ec-dim { color: var(--text-dim); font-weight: 400; }
  .ec-out,
  .ec-bad { position: absolute; inset-block-start: 6px; inset-inline-end: 8px; color: var(--text-dim); pointer-events: auto; }
  .ec-bad { font-weight: 600; font-size: var(--fs-s); color: var(--danger); }
  .ec-port {
    position: absolute;
    overflow: visible;
    inset-block-end: -6px;
    inset-inline-start: calc(50% - 6px);
    inline-size: 12px;
    block-size: 12px;
    padding: 0;
    border: 1.5px solid var(--border-strong);
    border-radius: 50%;
    background: var(--surface);
    cursor: crosshair;
    opacity: 0.45;
  }
  /* A 24 px hit area around the 12 px dot. */
  .ec-port::before { content: ''; position: absolute; inset: -8px; border-radius: 50%; }
  :global(.ec.connecting) .ec-port,
  .ec-node:hover .ec-port,
  .ec-node.selected .ec-port,
  .ec-port:focus-visible {
    opacity: 1;
    border-color: var(--accent-text);
  }
  @media (pointer: coarse) {
    .ec-port { opacity: 1; inline-size: 20px; block-size: 20px; inset-block-end: -10px; inset-inline-start: calc(50% - 10px); }
  }
</style>
