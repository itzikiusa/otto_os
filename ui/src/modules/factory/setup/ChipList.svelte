<script lang="ts">
  // A short list of words or links: chips with ✕, and a box that adds on
  // Enter or a comma (a pasted list splits). Suggestions are one-click adds.
  import { announceShown } from '../../../lib/announce.svelte';
  import Icon from '../../../lib/components/Icon.svelte';

  interface Props {
    values: readonly string[];
    label: string;
    placeholder: string;
    suggestions?: readonly string[];
    /** `typing`: a long list, offered only as the matches of what is typed. */
    suggest?: 'always' | 'typing';
    /** Why a new entry can't be taken, or null. */
    check?: (v: string) => string | null;
    /** Turn a typed entry into the stored one (lowercase a lens). */
    clean?: (v: string) => string;
    /** Links keep their commas. */
    splitOn?: RegExp;
    disabled?: boolean;
    testid?: string;
    onchange: (next: string[]) => void;
  }
  let { values, label, placeholder, suggestions = [], suggest = 'always', check, clean = (v) => v.trim(), splitOn = /[\s,]+/, disabled = false, testid, onchange }: Props = $props();
  const uid = $props.id();
  let text = $state('');
  let problem = $state<string | null>(null);
  const MATCHES = 8;
  const offer = $derived.by(() => {
    const free = suggestions.filter((s) => !values.includes(s));
    if (suggest === 'always') return free;
    const w = text.trim().toLowerCase();
    if (!w) return [];
    // Names that start with it first.
    const hits = free.filter((s) => s.toLowerCase().includes(w));
    return [...hits.filter((s) => s.toLowerCase().startsWith(w)), ...hits.filter((s) => !s.toLowerCase().startsWith(w))].slice(0, MATCHES);
  });
  let root = $state<HTMLElement>();
  let offers = $state<HTMLElement>();
  // Matches appear under the box: at the end of a page they would be out of sight.
  $effect(() => {
    if (suggest === 'typing' && offer.length) offers?.scrollIntoView({ block: 'nearest' });
  });
  /** Leaving the field takes what was typed; going to one of its own suggestions does not. */
  function leave(e: FocusEvent): void {
    if (text.trim() && !root?.contains(e.relatedTarget as Node | null)) add(text);
  }

  function add(raw: string): void {
    const next = [...values];
    for (const part of raw.split(splitOn).map(clean).filter(Boolean)) {
      const why = check?.(part) ?? null;
      if (why) {
        problem = why;
        return;
      }
      if (!next.includes(part)) next.push(part);
    }
    problem = null;
    text = '';
    if (next.length !== values.length) onchange(next);
  }
  function onkey(e: KeyboardEvent): void {
    if (e.isComposing) return;
    if (e.key === 'Enter' && text.trim()) {
      e.preventDefault();
      add(text);
    } else if (e.key === 'Backspace' && !text && values.length) {
      onchange(values.slice(0, -1));
    }
  }
</script>

<div class="cl" bind:this={root} data-testid={testid}>
  {#if values.length}
    <ul class="cl-list" aria-label={label}>
      {#each values as v (v)}
        <li class="cl-chip"><span class="ellipsis" dir="auto" title={v}>{v}</span>
          <button type="button" class="icon-btn" {disabled} aria-label="Remove {v}" title="Remove" onclick={() => onchange(values.filter((x) => x !== v))}><Icon name="x" size={12} /></button></li>
      {/each}
    </ul>
  {/if}
  <input class="input" dir="auto" aria-label={label} aria-describedby={problem ? `${uid}-p` : undefined} aria-invalid={!!problem} {placeholder} {disabled} bind:value={text} onkeydown={onkey} oninput={() => (problem = null)} onblur={leave} />
  {#if problem}<span class="field-error" id="{uid}-p" use:announceShown={{ text: problem, assertive: true }}>{problem}</span>{/if}
  {#if offer.length}
    <div class="cl-offer" bind:this={offers}>{#each offer as s (s)}<button type="button" class="btn small ghost" {disabled} onpointerdown={(e) => e.preventDefault()} onclick={() => add(s)}><Icon name="plus" size={12} />{s}</button>{/each}</div>
  {/if}
</div>

<style>
  .cl {
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
    min-inline-size: 0;
  }
  .cl-list,
  .cl-offer {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-wrap: wrap;
    gap: var(--sp-3);
  }
  .cl-chip {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-1);
    max-inline-size: 100%;
    min-inline-size: 0;
    padding-inline-start: var(--sp-4);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface-2);
    font-size: var(--fs-s);
  }
  .field-error {
    font-size: var(--fs-s);
    color: var(--danger);
  }
  .cl-offer {
    gap: var(--sp-1);
  }
</style>
