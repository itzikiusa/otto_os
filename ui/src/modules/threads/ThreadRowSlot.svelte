<script lang="ts" module>
  import { threadScrollRoot } from './threadInbox';

  // One observer per scroller (the inbox and History have different roots).
  const viewers = new WeakMap<Element, IntersectionObserver>();
  const callbacks = new WeakMap<Element, (entry: IntersectionObserverEntry) => void>();

  function watch(node: HTMLElement, update: (entry: IntersectionObserverEntry) => void) {
    const root = threadScrollRoot(node);
    if (!root || typeof IntersectionObserver === 'undefined') return;
    let observer = viewers.get(root);
    if (!observer) {
      observer = new IntersectionObserver((entries) => {
        for (const entry of entries) callbacks.get(entry.target)?.(entry);
      }, { root, rootMargin: '380px 0px' });
      viewers.set(root, observer);
    }
    callbacks.set(node, update);
    observer.observe(node);
    return { destroy: () => { observer.unobserve(node); callbacks.delete(node); } };
  }
</script>

<script lang="ts">
  import { tick, type Snippet } from 'svelte';
  import { inboxDensity } from '../../lib/stores/inboxDensity.svelte';
  import type { Session } from '../../lib/api/types';

  let { session, eager, children }: { session: Session; eager: boolean; children: Snippet } = $props();
  let visible = $state(false);
  let focused = $state(false);
  // A compact InboxRow has an 18px title, 2px gap and 14px metadata.
  // Keep the measured contents separate from density-dependent padding.
  let contentHeight = $state(34);
  let slot: HTMLDivElement;

  function observe(node: HTMLDivElement) {
    const watcher = watch(node, (entry) => {
      // The phone separator belongs to this slot, not the button. Measuring
      // the border box would add another pixel on every unmount.
      if (!entry.isIntersecting && node.clientHeight > 0) {
        const main = node.querySelector<HTMLElement>('.tr-row .tr-main');
        if (main) {
          const style = getComputedStyle(main);
          contentHeight = node.clientHeight - parseFloat(style.paddingBlockStart) - parseFloat(style.paddingBlockEnd);
        }
      }
      visible = entry.isIntersecting;
    });
    if (!watcher) visible = true;
    const focusIn = () => { focused = true; };
    const focusOut = () => { void tick().then(() => { focused = node.contains(document.activeElement); }); };
    node.addEventListener('focusin', focusIn);
    node.addEventListener('focusout', focusOut);
    return { destroy: () => {
      watcher?.destroy();
      node.removeEventListener('focusin', focusIn);
      node.removeEventListener('focusout', focusOut);
    } };
  }

  // Keep Home/End, arrow navigation, select-all and range selection working
  // even for a row that has never scrolled into view.
  async function activate(click: boolean) {
    focused = true;
    await tick();
    const real = slot?.querySelector<HTMLButtonElement>('.tr-main');
    real?.focus({ preventScroll: true });
    if (click) real?.click();
  }
</script>

<div class="row-slot" use:observe bind:this={slot}>
  {#if eager || visible || focused}
    {@render children()}
  {:else}
    <button type="button" class="placeholder tr-main ellipsis" style:--row-content="{contentHeight}px" data-spacing={inboxDensity.value}
      data-thread-row-id={session.id} data-thread-nav-id={session.archived ? undefined : session.id}
      onfocus={() => void activate(false)} onclick={() => void activate(true)}>{session.title}</button>
  {/if}
</div>

<style>
  .row-slot { min-inline-size: 0; flex-shrink: 0; }
  .placeholder { block-size: calc(var(--row-content) + 2 * var(--row-pad, 6px)); display: block; inline-size: 100%; color: var(--text-dim); text-align: start; font-size: var(--fs-m); padding-inline: 32px var(--sp-4); }
  /* Match the mounted row before the scroll anchor is measured. */
  @media (min-width: 641px) and (hover: hover) and (pointer: fine) {
    .placeholder[data-spacing="compact"] { --row-pad: var(--sp-2); }
    .placeholder[data-spacing="comfortable"] { --row-pad: var(--sp-5); }
  }
  @media (max-width: 640px) {
    .row-slot:not(:last-child) { border-block-end: 1px solid var(--separator); }
  }
</style>
