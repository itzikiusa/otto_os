<script lang="ts">
  // The one body banner (design guidelines: components.md "Notices"): a
  // full-width row under a page's header or a pane's toolbar that says
  // something about the whole view — a merge in progress, a degraded reader,
  // a paused agent — with at most ONE action and an optional dismiss.
  //
  //   <Notice tone="warn" title="Merge in progress" action={{ label: 'Abort merge…', onclick: abort }}>3 files have conflicts.</Notice>
  //
  // A full soft tint in the tone (never a bar down one side), a hairline
  // under it, the icon in the tone and the words in --text. It is inserted
  // with its state, so it carries no role: `use:announceShown` speaks it once
  // when it appears (assertive for `danger`); pass `announce` when the words a
  // listener needs differ from `title`. Dismiss moves focus to the page
  // content, never to <body>.
  import type { Snippet } from 'svelte';
  import Icon, { type IconName } from './Icon.svelte';
  import { announceShown, focusAppContent } from '../announce.svelte';

  interface Props {
    tone?: 'info' | 'warn' | 'danger';
    /** Defaults to `info` / `warning` by tone. */
    icon?: IconName;
    /** The short bold lead ("Merge in progress"). */
    title?: string;
    /** What screen readers hear when it appears (defaults to `title`). */
    announce?: string;
    action?: { label: string; onclick: () => void; disabled?: boolean; testid?: string };
    ondismiss?: () => void;
    /** Name the dismiss button ("Dismiss the reader notice"). */
    dismissLabel?: string;
    testid?: string;
    children?: Snippet;
  }
  let { tone = 'info', icon, title, announce, action, ondismiss, dismissLabel = 'Dismiss', testid, children }: Props = $props();

  const glyph = $derived<IconName>(icon ?? (tone === 'info' ? 'info' : 'warning'));
  const spoken = $derived({ text: announce ?? title ?? '', assertive: tone === 'danger' });

  function dismiss(): void {
    ondismiss?.();
    void focusAppContent();
  }
</script>

<div class="notice {tone}" data-testid={testid} use:announceShown={spoken}>
  <span class="notice-icon"><Icon name={glyph} size={14} /></span>
  <p class="notice-text" dir="auto">
    {#if title}<strong class="notice-title">{title}</strong>{/if}
    {@render children?.()}
  </p>
  {#if action}
    <button type="button" class="btn small" disabled={action.disabled} data-testid={action.testid} onclick={action.onclick}>{action.label}</button>
  {/if}
  {#if ondismiss}
    <button type="button" class="icon-btn" aria-label={dismissLabel} title={dismissLabel} onclick={dismiss}>
      <Icon name="x" size={14} />
    </button>
  {/if}
</div>

<style>
  .notice {
    --notice-tone: var(--info);
    --notice-fill: var(--info-soft);
    flex: none;
    display: flex;
    align-items: center;
    gap: var(--sp-4);
    min-block-size: 36px;
    padding-block: var(--sp-2);
    padding-inline: var(--sp-6) var(--sp-4);
    background: var(--notice-fill);
    border-block-end: 1px solid var(--separator);
    color: var(--text);
    font-size: var(--fs-s);
  }
  .notice.warn {
    --notice-tone: var(--warning);
    --notice-fill: var(--warning-soft);
  }
  .notice.danger {
    --notice-tone: var(--danger);
    --notice-fill: var(--danger-soft);
  }
  .notice-icon {
    flex: none;
    display: inline-flex;
    color: var(--notice-tone);
  }
  .notice-text {
    flex: 1;
    min-width: 0;
    margin: 0;
    line-height: 1.45;
    overflow-wrap: anywhere;
  }
  .notice-title {
    font-weight: 600;
    margin-inline-end: var(--sp-3);
  }
  .notice > button {
    flex: none;
  }
  @media (max-width: 640px) {
    .notice {
      padding-inline: var(--sp-5) var(--sp-2);
    }
  }
</style>
