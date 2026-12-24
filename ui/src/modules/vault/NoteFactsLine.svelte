<script lang="ts">
  // One dim line under the note's title. Tags search; the kind and the missing
  // sections open the full card. When the pane is too narrow for everything the
  // least important facts leave the line (noteFacts.ts, RANK): they are in the
  // full card. On a phone the rest goes on a second line, below the kind and the
  // tags. A plain note has no card, so its line may wrap instead.
  import { untrack } from 'svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { vault } from './vault.svelte';
  import { factParts, factRanks, fitFacts, type NoteFacts } from './noteFacts';

  let { facts, cardOpen, oncard }: { facts: NoteFacts; cardOpen: boolean; oncard: () => void } = $props();
  const cardHint = $derived(cardOpen ? 'Hide the full card' : 'Show the full card');
  const parts = $derived(factParts(facts));
  const ranks = $derived(factRanks(facts, parts));
  const oneLine = $derived(facts.kind !== null);
  const firstPart = $derived((oneLine ? 1 : 0) + facts.tags.length);
  const twoLines = $derived(oneLine && viewport.isPhone && facts.tags.length > 0 && parts.length > 0);
  let kept = $state.raw<boolean[]>([]);
  const out = (i: number): boolean => oneLine && kept[i] === false;

  /** Facts that left are taken out of the flow, not removed: their width is
   *  still there to read when the pane grows. */
  function fit(line: HTMLElement): (() => void) | undefined {
    const rank = ranks, cut = twoLines ? firstPart : 0;
    if (!oneLine) return;
    const items = [...line.querySelectorAll<HTMLElement>('.fact')];
    const measure = (): void => {
      const width = (el: HTMLElement): number => el.getBoundingClientRect().width;
      const widths = items.map(width), room = width(line);
      const next = [...fitFacts(widths.slice(0, cut), rank.slice(0, cut), room), ...fitFacts(widths.slice(cut), rank.slice(cut), room)];
      if (next.length !== kept.length || next.some((k, i) => k !== kept[i])) kept = next;
    };
    untrack(measure);
    if (typeof ResizeObserver === 'undefined') return;
    const ro = new ResizeObserver(measure);
    for (const el of [line, ...items]) ro.observe(el);
    return () => ro.disconnect();
  }
</script>

<div class="facts" class:wraps={!oneLine} class:two={twoLines} data-note-chrome data-testid="vault-note-facts" {@attach fit}>
  {#if facts.kind}<span class="fact"><button type="button" class="kind-btn" aria-expanded={cardOpen} title={cardHint} onclick={oncard}>{facts.kind}</button></span>{/if}
  {#if facts.tags.length}
    <span class="tags" role="group" aria-label="Note tags">{#each facts.tags as t, i (t)}<span class="fact" class:near={i > 0} class:out={out((oneLine ? 1 : 0) + i)}><button type="button" class="lnk" title={`Search #${t}`} onclick={() => vault.searchTag(t)}>#{t}</button></span>{/each}</span>
  {/if}
  {#if twoLines}<span class="brk" aria-hidden="true"></span>{/if}
  {#each parts as p, i (p.key)}
    <span class="fact" class:out={out(firstPart + i)} title={p.title}>{#if p.key === 'missing'}<button type="button" class="lnk" aria-expanded={cardOpen} title={cardHint} onclick={oncard}>{p.text}</button>{:else}<span dir="auto">{p.text}</span>{/if}</span>
  {/each}
</div>

<style>
  .facts { position: relative; display: flex; align-items: baseline; min-inline-size: 0; margin-block: var(--sp-4) var(--sp-8); font-size: var(--fs-s); line-height: 1.5; color: var(--text-dim); }
  .wraps, .two { flex-wrap: wrap; }
  .brk { flex-basis: 100%; block-size: 0; }
  .tags { display: contents; }
  .fact { flex: none; display: inline-flex; align-items: baseline; white-space: nowrap; }
  .wraps .fact { flex: 0 1 auto; min-inline-size: 0; white-space: normal; overflow-wrap: anywhere; }
  .out { position: absolute; visibility: hidden; }
  .fact::before { content: '·'; margin-inline: 4px; }
  .near::before { content: ''; margin-inline: 0 4px; }
  .facts > .fact:first-child::before, .brk + .fact::before, .tags:first-child > .fact:first-child::before { content: none; }
  button { padding: 0; border: 0; background: none; font: inherit; cursor: pointer; text-align: start; }
  button:hover { text-decoration: underline; }
  .kind-btn { color: inherit; }
  .lnk { color: var(--accent-text); }
  @media (pointer: coarse), (max-width: 640px) {
    .facts, .fact { align-items: center; }
    button { min-inline-size: var(--hit-min); }
    /* A finger gets 44px and the text keeps its line: the rest of the target
       lies over the space around it. Of two lines the first reaches up and the
       second down, so they never cover each other. */
    .facts:not(.wraps) button { --lap: calc(44px - 1.5em); position: relative; min-block-size: 44px; padding-block: calc(var(--lap) / 2); margin-block: calc(var(--lap) / -2); }
    .facts.two:not(.wraps) button { padding-block: var(--lap) 0; margin-block: calc(var(--lap) * -1) 0; }
    .facts.two:not(.wraps) .brk ~ .fact button { padding-block: 0 var(--lap); margin-block: 0 calc(var(--lap) * -1); }
    .wraps { margin-block: 0 var(--sp-5); }
    .wraps button { min-block-size: var(--hit-min); }
  }
</style>
