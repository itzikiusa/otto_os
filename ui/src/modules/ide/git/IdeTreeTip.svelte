<script lang="ts">
  // The tree's own tooltip, for rows whose native one would cover the names around them: it
  // opens beside the pane, level with the row. Text comes from the row's `data-tree-tip`.
  import { tick } from 'svelte';
  import { tipPlacement } from './ideTreeTip';

  const { host }: { host: HTMLElement | undefined } = $props();
  const DELAY_MS = 450;
  let text = $state('');
  let left = $state(0), top = $state(0), maxW = $state(0);
  let el = $state<HTMLElement>();
  let over: HTMLElement | null = null;
  let timer: ReturnType<typeof setTimeout> | null = null;

  function hide(): void {
    if (timer) clearTimeout(timer);
    timer = null;
    over = null;
    text = '';
  }

  async function show(at: HTMLElement): Promise<void> {
    if (!host || !at.isConnected || over !== at) return;
    const pane = host.getBoundingClientRect();
    const view = { w: window.innerWidth, h: window.innerHeight };
    const row = (at.closest('.tree-row') ?? at).getBoundingClientRect();
    const rtl = getComputedStyle(host).direction === 'rtl';
    let p = tipPlacement(row, pane, view, { w: 0, h: 0 }, rtl);
    ({ left, top, maxW } = p);
    text = at.dataset.treeTip ?? '';
    await tick();
    if (!el || over !== at) return;
    p = tipPlacement(row, pane, view, { w: el.offsetWidth, h: el.offsetHeight }, rtl);
    ({ left, top, maxW } = p);
  }

  $effect(() => {
    const node = host;
    if (!node) return;
    const onOver = (e: PointerEvent): void => {
      if (e.pointerType === 'touch') return;
      const at = (e.target as Element | null)?.closest<HTMLElement>('[data-tree-tip]') ?? null;
      if (at === over) return;
      hide();
      if (!at?.dataset.treeTip) return;
      over = at;
      timer = setTimeout(() => { timer = null; void show(at); }, DELAY_MS);
    };
    const onKey = (e: KeyboardEvent): void => { if (text && e.key === 'Escape') hide(); };
    node.addEventListener('pointerover', onOver);
    node.addEventListener('pointerleave', hide);
    node.addEventListener('pointerdown', hide);
    node.addEventListener('scroll', hide, { passive: true });
    window.addEventListener('keydown', onKey);
    return () => {
      hide();
      node.removeEventListener('pointerover', onOver);
      node.removeEventListener('pointerleave', hide);
      node.removeEventListener('pointerdown', hide);
      node.removeEventListener('scroll', hide);
      window.removeEventListener('keydown', onKey);
    };
  });
</script>

{#if text}
  <!-- The row says the same in its accessible description. -->
  <div class="tip mono" bind:this={el} dir="ltr" aria-hidden="true" style:left="{left}px" style:top="{top}px" style:max-inline-size="{maxW}px" data-testid="ide-tree-tip">{text}</div>
{/if}

<style>
  .tip {
    position: fixed; z-index: var(--z-popover); pointer-events: none;
    max-block-size: calc(100dvh - 16px); overflow: hidden; padding: 4px 8px;
    border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface); box-shadow: var(--shadow-card);
    color: var(--text); font-size: var(--fs-xs); line-height: 1.5; white-space: pre-wrap; overflow-wrap: anywhere;
  }
</style>
