<script lang="ts">
  // Calm inline disambiguation picker when a turn's changes card path matches
  // multiple changed files only by suffix (OT-03.28).
  import { tick } from 'svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { plural } from '../../lib/plural';
  import { kindLabel, kindTone } from './changesHelpers';

  interface FocusCandidate {
    path: string;
    kind: string;
    added: number | null;
    deleted: number | null;
  }

  interface Props {
    want: string;
    candidates: readonly FocusCandidate[];
    visible: boolean;
    onpick: (path: string) => void;
    ondismiss: () => void;
  }
  let { want, candidates, visible, onpick, ondismiss }: Props = $props();

  let listEl = $state<HTMLDivElement | null>(null);
  const verb = $derived(candidates.length === 1 ? 'matches' : 'match');
  const notice = $derived(
    `${plural(candidates.length, 'changed file')} ${verb} ${want}. Choose one to inspect its diff.`,
  );

  $effect(() => {
    void want;
    if (!visible) return;
    const tag = typeof document !== 'undefined' ? document.activeElement?.tagName : undefined;
    if (tag === 'INPUT' || tag === 'TEXTAREA') return;
    void tick().then(() => {
      listEl?.querySelector<HTMLButtonElement>('[data-testid="changes-focus-candidate"]')?.focus();
    });
  });

  function onKey(e: KeyboardEvent): void {
    if (e.key === 'Escape') {
      e.preventDefault();
      ondismiss();
      return;
    }
    if (!listEl) return;
    if (e.key !== 'ArrowDown' && e.key !== 'ArrowUp' && e.key !== 'Home' && e.key !== 'End') return;
    const btns = Array.from(listEl.querySelectorAll<HTMLButtonElement>('[data-testid="changes-focus-candidate"]'));
    if (btns.length === 0) return;
    e.preventDefault();
    const cur = btns.indexOf(document.activeElement as HTMLButtonElement);
    const next =
      e.key === 'Home' ? 0
      : e.key === 'End' ? btns.length - 1
      : e.key === 'ArrowDown' ? (cur < 0 ? 0 : (cur + 1) % btns.length)
      : cur <= 0 ? btns.length - 1 : cur - 1;
    btns[next]?.focus();
  }
</script>

<section
  class="cfp-wrap"
  aria-label="Choose matching changed file"
  data-testid="changes-focus-ambiguous"
  use:announceShown={notice}
>
  <div class="cfp-head">
    <span class="cfp-icon" aria-hidden="true"><Icon name="info" size={12} /></span>
    <span class="cfp-title">
      {plural(candidates.length, 'changed file')} {verb}
      <code class="mono" dir="ltr">{want}</code>
    </span>
    <button
      type="button"
      class="icon-btn"
      aria-label="Dismiss file match picker"
      title="Dismiss"
      data-testid="changes-focus-dismiss"
      onkeydown={onKey}
      onclick={ondismiss}
    >
      <Icon name="x" size={12} />
    </button>
  </div>
  <div class="cfp-list" role="list" bind:this={listEl}>
    {#each candidates as ch (ch.path)}
      <div role="listitem">
        <button
          type="button"
          class="cfp-btn"
          dir="ltr"
          title="Open diff for {ch.path}"
          data-testid="changes-focus-candidate"
          onkeydown={onKey}
          onclick={() => onpick(ch.path)}
        >
          <span title={kindLabel(ch.kind)}>
            <Badge tone={kindTone(ch.kind)} variant="outline" label={ch.kind.slice(0, 1).toUpperCase()} />
          </span>
          <span class="mono ellipsis">{ch.path}</span>
          {#if ch.added || ch.deleted}
            <span class="cfp-counts mono">
              {#if ch.added}<span class="cfp-add">+{ch.added}</span>{/if}
              {#if ch.deleted}<span class="cfp-del">-{ch.deleted}</span>{/if}
            </span>
          {/if}
        </button>
      </div>
    {/each}
  </div>
</section>

<style>
  .cfp-wrap {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    padding-block: var(--sp-3);
    padding-inline: var(--sp-4);
    border-block-end: 1px solid var(--border);
    background: var(--info-soft);
    flex-shrink: 0;
  }
  .cfp-head {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    min-inline-size: 0;
    font-size: var(--fs-xs);
    color: var(--text);
  }
  .cfp-icon {
    display: inline-flex;
    color: var(--info);
    flex-shrink: 0;
  }
  .cfp-title {
    flex: 1;
    min-inline-size: 0;
    font-weight: 500;
    overflow-wrap: anywhere;
  }
  .cfp-list {
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
    max-block-size: 160px;
    overflow-y: auto;
  }
  .cfp-btn {
    inline-size: 100%;
    min-inline-size: 0;
    display: flex;
    align-items: center;
    gap: var(--sp-3);
    padding-block: var(--sp-2);
    padding-inline: var(--sp-3);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface);
    color: var(--text);
    font: inherit;
    font-size: var(--fs-xs);
    text-align: start;
    cursor: pointer;
  }
  .cfp-btn:hover {
    background: var(--hover);
    border-color: var(--border-strong);
  }
  .cfp-btn:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .cfp-counts {
    margin-inline-start: auto;
    display: inline-flex;
    gap: var(--sp-2);
    font-size: var(--fs-xs);
    flex-shrink: 0;
  }
  .cfp-add {
    color: var(--success);
  }
  .cfp-del {
    color: var(--danger);
  }
  @media (pointer: coarse) {
    .cfp-btn {
      min-block-size: var(--hit-min);
    }
  }
</style>
