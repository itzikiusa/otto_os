<script lang="ts">
  // Global context menu overlay — mount once in App.svelte.
  //
  // Clamp anchored, cursor and nested menus inside the visual viewport.
  // Keyboard: focus moves to the first item on open (the search box in a
  // filterable menu); ↑/↓ Home/End move, Enter/Space activate, a letter jumps
  // to the next item starting with it, Esc/Tab close. Focus returns to the
  // trigger on close (see ctxMenu.close()).
  import { tick, untrack } from 'svelte';
  import Icon, { asIcon } from './Icon.svelte';
  import { announceShown } from '../announce.svelte';
  import { createRafCoalescer } from '../rafCoalesce';
  import { ctxMenu, type MenuItem } from '../contextmenu.svelte';
  import { backCloses } from '../backCloses';
  import { focusMenuTarget, menuPointer, titleIfClipped, whenMenuPositioned } from '../menuLayoutReady';
  import { placeSubmenu } from '../submenuPlacement';

  // A phone's Back closes the open menu (lib/backCloses.ts).
  $effect(() => {
    if (ctxMenu.open) return untrack(() => backCloses(() => ctxMenu.close()));
  });

  $effect(() => {
    if (openSubIndex >= 0) return untrack(() => backCloses(() => closeSubmenu(true)));
  });
  const pointer = menuPointer();
  const PAD = 8; // viewport margin
  const GAP = 4; // trigger ↔ menu

  let menuEl: HTMLDivElement | null = $state(null);
  let subEl: HTMLDivElement | null = $state(null);

  // Keep the menu invisible until its fixed-position box has been measured.
  let cx = $state(0);
  let cy = $state(0);
  let maxH = $state(0);
  let maxW = $state(260);
  let ready = $state(false);

  // Cascading 1-level flyout submenu (`item.children`).
  let openSubIndex = $state(-1);
  let subAnchorRect: DOMRect | null = null;
  let subX = $state(0);
  let subY = $state(0);
  let subMaxH = $state<number | null>(null);
  let subReady = $state(false);
  let subRaf = 0;
  let subCloseTimer: ReturnType<typeof setTimeout> | null = null;

  const SUB_CLOSE_GRACE_MS = 180;
  const TYPEAHEAD_RESET_MS = 650;
  let typeBuf = '';
  let typeTimer: ReturnType<typeof setTimeout> | null = null;

  function cancelSubTimers(): void {
    if (subRaf) {
      cancelAnimationFrame(subRaf);
      subRaf = 0;
    }
    if (subCloseTimer) {
      clearTimeout(subCloseTimer);
      subCloseTimer = null;
    }
  }

  function resetTypeAhead(): void {
    typeBuf = '';
    if (typeTimer) {
      clearTimeout(typeTimer);
      typeTimer = null;
    }
  }

  function scheduleCloseSubmenu(): void {
    if (openSubIndex < 0) return;
    if (subCloseTimer) clearTimeout(subCloseTimer);
    subCloseTimer = setTimeout(() => {
      subCloseTimer = null;
      closeSubmenu(false);
    }, SUB_CLOSE_GRACE_MS);
  }

  const isRtl = (): boolean => document.documentElement.dir === 'rtl';

  function hasChildren(item: MenuItem | undefined): boolean {
    return Boolean(item && !item.disabled && item.children && item.children.length > 0);
  }

  function viewportBounds() {
    const viewport = window.visualViewport;
    const x = viewport?.offsetLeft ?? 0;
    const y = viewport?.offsetTop ?? 0;
    const width = viewport?.width ?? window.innerWidth;
    const height = viewport?.height ?? window.innerHeight;
    return { left: x + PAD, top: y + PAD, right: x + width - PAD, bottom: y + height - PAD, width, height };
  }

  function sizeToViewport(): void {
    const { width, height } = viewportBounds();
    maxH = Math.max(0, height - PAD * 2);
    maxW = Math.max(0, width - PAD * 2);
  }

  // While the keyboard is open, #app follows the visual viewport using a
  // transform. Fixed menus inside it are positioned from that translated origin.
  function fixedOrigin(el: HTMLElement): { x: number; y: number } {
    const { left, top } = el.getBoundingClientRect();
    const sx = Number.parseFloat(el.style.left);
    const sy = Number.parseFloat(el.style.top);
    return {
      x: Number.isFinite(sx) ? left - sx : 0,
      y: Number.isFinite(sy) ? top - sy : 0,
    };
  }

  function placeSub(): void {
    if (!subEl || !subAnchorRect) return;
    // Measure the whole list even when a previous placement made it scroll.
    const height = subEl.scrollHeight + subEl.offsetHeight - subEl.clientHeight;
    const box = placeSubmenu(viewportBounds(), subAnchorRect, subEl.offsetWidth, height, isRtl());
    const origin = fixedOrigin(subEl);
    subMaxH = box.maxHeight;
    subX = box.x - origin.x;
    subY = box.y - origin.y;
  }

  function openSubmenuAt(index: number, rowEl: HTMLElement | null, focusFirst = false): void {
    cancelSubTimers();
    const item = view.items[index];
    if (!hasChildren(item) || !rowEl) {
      openSubIndex = -1;
      subAnchorRect = null;
      subReady = false;
      return;
    }
    subAnchorRect = rowEl.getBoundingClientRect();
    if (openSubIndex !== index) {
      subReady = false;
      subMaxH = null;
      openSubIndex = index;
    }
    subRaf = requestAnimationFrame(async () => {
      subRaf = 0;
      if (!ctxMenu.open || openSubIndex !== index) return;
      placeSub();
      subReady = true;
      if (focusFirst) {
        await tick();
        if (ctxMenu.open && openSubIndex === index) focusSubAt(0);
      }
    });
  }

  function closeSubmenu(refocusParent = false): void {
    cancelSubTimers();
    const prevIdx = openSubIndex;
    openSubIndex = -1;
    subAnchorRect = null;
    subReady = false;
    if (refocusParent && prevIdx >= 0 && menuEl) {
      const parentBtn = menuEl.querySelector<HTMLButtonElement>(`.ctx-item[data-ctx-idx="${prevIdx}"]`);
      parentBtn?.focus({ preventScroll: true });
    }
  }

  function onMenuScroll(): void {
    if (openSubIndex < 0 || !menuEl) return;
    const row = menuEl.querySelector<HTMLButtonElement>(`.ctx-item[data-ctx-idx="${openSubIndex}"]`);
    if (!row) {
      const hadSubFocus = !!subEl && subEl.contains(document.activeElement);
      closeSubmenu(hadSubFocus);
      return;
    }
    const mr = (row.closest('.ctx-options') ?? menuEl).getBoundingClientRect();
    const rr = row.getBoundingClientRect();
    if (rr.bottom > mr.top + 4 && rr.top < mr.bottom - 4) {
      subAnchorRect = rr;
      placeSub();
    } else {
      const hadSubFocus = !!subEl && subEl.contains(document.activeElement);
      closeSubmenu(hadSubFocus);
    }
  }

  function place(): void {
    const { left, top, right, bottom } = viewportBounds();
    if (!menuEl) return;
    const w = menuEl.offsetWidth;
    const h = Math.min(menuEl.offsetHeight, maxH);
    const a = ctxMenu.anchorRect();
    let x: number;
    let y: number;
    if (a) {
      // Logical alignment: 'start' = the trigger's leading edge.
      const alignLeft = (ctxMenu.align === 'start') !== isRtl();
      x = alignLeft ? a.left : a.right - w;
      const below = a.bottom + GAP;
      const above = a.top - GAP - h;
      // Prefer below; flip above only when it fits there entirely.
      y = below + h > bottom && above >= top ? above : below;
    } else {
      x = isRtl() ? ctxMenu.x - w : ctxMenu.x;
      y = ctxMenu.y;
    }
    // Clamp INSIDE the viewport rather than flipping without a floor: a menu
    // taller than the window would flip to a negative top and be unreachable.
    const origin = fixedOrigin(menuEl);
    cx = Math.max(left, Math.min(x, right - w)) - origin.x;
    cy = Math.max(top, Math.min(y, bottom - h)) - origin.y;
  }

  $effect(() => {
    if (!ctxMenu.open) {
      cancelSubTimers();
      resetTypeAhead();
      openSubIndex = -1;
      subAnchorRect = null;
      subReady = false;
      return;
    }
    void ctxMenu.seq; // re-run for a menu re-opened in the same tick
    cancelSubTimers();
    resetTypeAhead();
    pointer.reset();
    ready = false;
    showAll = false; // every open starts capped
    openSubIndex = -1;
    subAnchorRect = null;
    subReady = false;
    sizeToViewport();
    // Attach window listeners ONLY while open (zero cost when closed).
    const onResize = async (): Promise<void> => {
      sizeToViewport();
      await tick();
      if (!ctxMenu.open || !ready) return;
      place();
      if (openSubIndex >= 0) {
        await tick();
        onMenuScroll();
      }
    };
    window.addEventListener('keydown', onWindowKey, true);
    window.addEventListener('resize', onResize);
    const viewport = window.visualViewport;
    viewport?.addEventListener('resize', onResize);
    viewport?.addEventListener('scroll', onResize);
    // Menu rows and icons can finish loading after the initial placement.
    const schedulePlace = createRafCoalescer(() => {
      if (ready && ctxMenu.open) {
        place();
        if (openSubIndex >= 0) onMenuScroll();
      }
    });
    const bounds = new ResizeObserver(schedulePlace);
    const cancelPlacement = whenMenuPositioned(() => menuEl, async (el) => {
      place();
      bounds.observe(el);
      ready = true;
      await tick();
      if (ctxMenu.filter) focusMenuTarget(searchEl);
      else focusAt(0, menuEl, true);
    });
    return () => {
      schedulePlace.cancel();
      bounds.disconnect();
      cancelPlacement();
      cancelSubTimers();
      resetTypeAhead();
      window.removeEventListener('keydown', onWindowKey, true);
      window.removeEventListener('resize', onResize);
      viewport?.removeEventListener('resize', onResize);
      viewport?.removeEventListener('scroll', onResize);
    };
  });

  // ── Roving focus ───────────────────────────────────────────────────────────
  // Keep disabled items focusable so keyboard/SR users can reach them and read
  // why an action is unavailable (`aria-describedby` / `title`); activation stays blocked.
  function itemEls(root: HTMLElement | null = menuEl): HTMLButtonElement[] {
    return root ? Array.from(root.querySelectorAll<HTMLButtonElement>('.ctx-item')) : [];
  }
  function focusAt(i: number, root: HTMLElement | null = menuEl, preferEnabled = false): void {
    const els = itemEls(root);
    if (!els.length) {
      root?.focus({ preventScroll: true });
      return;
    }
    const el =
      preferEnabled && i === 0
        ? (els.find((b) => b.getAttribute('aria-disabled') !== 'true') ?? els[0])
        : els[(i + els.length) % els.length];
    focusMenuTarget(el);
    // A long (expanded) list scrolls inside the menu: keep the focused row in view.
    el.scrollIntoView({ block: 'nearest' });
  }
  function focusSubAt(i: number): void {
    focusAt(i, subEl);
  }
  function move(delta: number, root: HTMLElement | null = menuEl): void {
    const els = itemEls(root);
    const cur = els.indexOf(document.activeElement as HTMLButtonElement);
    if (cur === -1) focusAt(delta > 0 ? 0 : -1, root);
    else if (root === menuEl && ctxMenu.filter && cur === 0 && delta < 0) searchEl?.focus({ preventScroll: true });
    else focusAt(cur + delta, root);
  }
  function typeAhead(ch: string, root: HTMLElement | null = menuEl): void {
    const els = itemEls(root);
    if (!els.length) return;
    if (typeTimer) clearTimeout(typeTimer);
    typeTimer = setTimeout(() => {
      typeBuf = '';
      typeTimer = null;
    }, TYPEAHEAD_RESET_MS);
    const repeatSameChar = typeBuf.length === 1 && typeBuf === ch;
    const prefix = repeatSameChar ? ch : typeBuf + ch;
    typeBuf = repeatSameChar ? ch : prefix;
    const cur = els.indexOf(document.activeElement as HTMLButtonElement);
    const startOffset = repeatSameChar || cur < 0 ? 1 : 0;
    const base = cur < 0 ? -1 : cur;
    for (let k = startOffset; k < els.length + startOffset; k++) {
      const el = els[(base + k + els.length) % els.length];
      if ((el.textContent ?? '').trim().toLowerCase().startsWith(prefix)) {
        el.focus({ preventScroll: true });
        el.scrollIntoView({ block: 'nearest' });
        return;
      }
    }
    // Fallback to single char if multi-char prefix missed.
    if (prefix.length > 1) {
      typeBuf = ch;
      for (let k = 1; k <= els.length; k++) {
        const el = els[(base + k + els.length) % els.length];
        if ((el.textContent ?? '').trim().toLowerCase().startsWith(ch)) {
          el.focus({ preventScroll: true });
          el.scrollIntoView({ block: 'nearest' });
          return;
        }
      }
    }
  }

  // Keys are handled on the window in the CAPTURE phase while the menu is
  // open: whatever holds focus (a terminal after a right-click, the menu, the
  // search box) the menu owns the navigation keys, and the underlying pane
  // does not also react to them.
  function onWindowKey(e: KeyboardEvent): void {
    if (!ctxMenu.open || e.isComposing || e.keyCode === 229) return;
    const inSearch = !!searchEl && document.activeElement === searchEl;
    const inClear = !!clearBtnEl && document.activeElement === clearBtnEl;
    const inSub = !!subEl && subEl.contains(document.activeElement);
    const activeRoot = inSub ? subEl : menuEl;
    const openKey = isRtl() ? 'ArrowLeft' : 'ArrowRight';
    const closeKey = isRtl() ? 'ArrowRight' : 'ArrowLeft';
    const swallow = (): void => {
      e.preventDefault();
      e.stopPropagation();
    };
    switch (e.key) {
      case 'Escape':
        swallow();
        if (openSubIndex >= 0) closeSubmenu(true);
        else ctxMenu.close();
        return;
      case 'Tab':
        swallow();
        if (inSearch && !e.shiftKey && clearBtnEl) {
          clearBtnEl.focus({ preventScroll: true });
        } else if (inClear && e.shiftKey && searchEl) {
          searchEl.focus({ preventScroll: true });
        } else {
          ctxMenu.close();
        }
        return;
      case 'ArrowDown':
        swallow();
        if (inSearch || inClear) focusAt(0);
        else move(1, activeRoot);
        return;
      case 'ArrowUp':
        swallow();
        if (!inSearch && !inClear) move(-1, activeRoot);
        return;
      case openKey: {
        if (inSearch || inSub) return;
        const activeBtn = document.activeElement;
        if (activeBtn instanceof HTMLButtonElement && menuEl?.contains(activeBtn)) {
          const idx = Number(activeBtn.dataset.ctxIdx ?? '-1');
          if (idx >= 0 && hasChildren(view.items[idx])) {
            swallow();
            openSubmenuAt(idx, activeBtn, true);
          }
        }
        return;
      }
      case closeKey: {
        if (inSub) {
          swallow();
          closeSubmenu(true);
        }
        return;
      }
      case 'Home':
      case 'End':
        if (inSearch) return; // caret movement in the field
        swallow();
        focusAt(e.key === 'Home' ? 0 : -1, activeRoot);
        return;
      case 'Enter':
      case ' ': {
        if (inSearch) return; // Enter → onSearchKey; Space types a space
        swallow();
        const el = document.activeElement;
        if (el instanceof HTMLButtonElement && el.closest('.ctx-menu')) el.click();
        return;
      }
    }
    if (inSearch || e.metaKey || e.ctrlKey || e.altKey || e.key.length !== 1) return;
    swallow();
    if (!inSub && ctxMenu.filter && searchEl) {
      // Typing on a row of a filterable menu goes to its search box.
      searchEl.focus({ preventScroll: true });
      ctxMenu.query += e.key;
    } else {
      typeAhead(e.key.toLowerCase(), activeRoot);
    }
  }

  /** Conditional rows (`...(cond ? [...] : [])`) leave separators at the
   *  edges or doubled up; drop those so every menu reads clean. */
  function tidy(items: MenuItem[]): MenuItem[] {
    const out: MenuItem[] = [];
    for (const it of items) {
      const sep = it.separator || !it.label;
      if (sep && (out.length === 0 || out[out.length - 1].separator || !out[out.length - 1].label)) continue;
      out.push(it);
    }
    while (out.length && (out[out.length - 1].separator || !out[out.length - 1].label)) out.pop();
    return out;
  }

  function clickItem(item: MenuItem, index?: number, rowEl?: HTMLElement | null): void {
    if (item.disabled) return;
    if (index !== undefined && index === view.moreAt) {
      void expand(index);
      return;
    }
    if (hasChildren(item) && index !== undefined && rowEl) {
      openSubmenuAt(index, rowEl, true);
      return;
    }
    // Close FIRST: an action may open another menu (a ⋯ row that clicks a
    // collapsed "New ▾" button) and must not be closed right after.
    ctxMenu.close();
    item.action?.();
  }

  // ── Filterable mode ────────────────────────────────────────────────────────
  // Order-preserving view: pinned items + separators always show; other items
  // must match the query, and at most `maxVisible` of them render at once (the
  // rest collapse into a "Show all N" row, in place of the first hidden one,
  // until the query narrows the list or the row expands it for this opening).
  let showAll = $state(false);
  const view = $derived.by(() => {
    const items = ctxMenu.items;
    if (!ctxMenu.filter) return { items: tidy(items), hidden: 0, moreAt: -1 };
    const q = ctxMenu.query.trim().toLowerCase();
    const cap = ctxMenu.maxVisible > 0 && !showAll ? ctxMenu.maxVisible : Infinity;
    const out: typeof items = [];
    let more: MenuItem | null = null;
    let shown = 0;
    let hidden = 0;
    for (const it of items) {
      if (it.pinned || it.separator || !it.label) {
        out.push(it);
        continue;
      }
      if (q && !it.label.toLowerCase().includes(q) && !it.searchText?.toLowerCase().includes(q)) continue;
      if (shown < cap) {
        out.push(it);
        shown++;
      } else {
        if (!more) out.push((more = { hint: 'type to narrow' }));
        hidden++;
      }
    }
    if (more) more.label = `Show all ${shown + hidden}`;
    const tidied = tidy(out);
    return { items: tidied, hidden, moreAt: more ? tidied.indexOf(more) : -1, matchedCount: shown + hidden };
  });

  const noFilterMatches = $derived(ctxMenu.filter && ctxMenu.query.trim() !== '' && (view.matchedCount ?? 1) === 0);

  // Re-clamp position whenever filter results change height.
  $effect(() => {
    if (!ctxMenu.open || !ctxMenu.filter || !ready) return;
    void ctxMenu.query;
    void tick().then(() => {
      if (ctxMenu.open) place();
    });
  });

  /** "Show all N": lift the cap in place, re-clamp the taller menu, and put
   *  focus on the first row that was hidden (it takes the row's index). */
  async function expand(index: number): Promise<void> {
    showAll = true;
    await tick();
    place();
    const row = menuEl?.querySelector<HTMLButtonElement>(`.ctx-item[data-ctx-idx="${index}"]`);
    row?.focus({ preventScroll: true });
    row?.scrollIntoView({ block: 'nearest' });
  }

  const activeSubItems = $derived.by((): MenuItem[] => {
    if (openSubIndex < 0 || openSubIndex >= view.items.length) return [];
    const parent = view.items[openSubIndex];
    return hasChildren(parent) ? tidy(parent.children ?? []) : [];
  });

  let searchEl: HTMLInputElement | null = $state(null);
  let clearBtnEl: HTMLButtonElement | null = $state(null);

  /** Enter in the search box activates the first matched list item. */
  function onSearchKey(e: KeyboardEvent): void {
    if (e.isComposing || e.keyCode === 229) return;
    if (e.key !== 'Enter') return;
    e.preventDefault();
    const first = view.items.find((it) => !it.pinned && !it.separator && it.label && !it.disabled && it.action);
    if (first) clickItem(first);
  }
</script>

{#if ctxMenu.open}
  <!-- Backdrop: transparent, full-screen, closes menu on any interaction -->
  <div
    class="ctx-backdrop"
    onclick={() => ctxMenu.close()}
    oncontextmenu={(e) => { e.preventDefault(); ctxMenu.close(); }}
    onwheel={() => ctxMenu.close()}
    role="presentation"
  ></div>

  <div
    bind:this={menuEl}
    class="ctx-menu glass-raised"
    class:ctx-ready={ready}
    class:ctx-filterable={ctxMenu.filter}
    class:ctx-wide={ctxMenu.wide}
    style="left:{cx}px;top:{cy}px;max-height:{maxH}px;--ctx-max-width:{maxW}px;visibility:{ready ? 'visible' : 'hidden'}"
    role={ctxMenu.filter ? 'group' : 'menu'}
    aria-label={ctxMenu.filter ? 'Filter and options' : 'Context menu'}
    tabindex="-1"
    onscroll={onMenuScroll}
  >
    {#if ctxMenu.filter}
      <div class="ctx-search">
        <Icon name="search" size={12} />
        <input dir="auto"
          bind:this={searchEl}
          class="ctx-search-input"
          type="text"
          placeholder={ctxMenu.filterPlaceholder}
          aria-label={ctxMenu.filterPlaceholder}
          bind:value={ctxMenu.query}
          spellcheck="false"
          onkeydown={onSearchKey}
          oninput={() => { if (openSubIndex >= 0) closeSubmenu(false); }}
        />
        {#if ctxMenu.query}
          <button bind:this={clearBtnEl} type="button" class="ctx-search-clear" aria-label="Clear filter" title="Clear filter"
            onclick={() => { ctxMenu.query = ''; searchEl?.focus({ preventScroll: true }); }}>
            <Icon name="x" size={12} />
          </button>
        {/if}
      </div>
    {/if}
    <!-- Search is a sibling of the menu, never an item within it. -->
    {#snippet rows()}
    {#each view.items as item, i (i)}
      {#if item.separator || !item.label}
        <div class="ctx-sep" role="separator"></div>
      {:else}
        {@const itemHasSub = hasChildren(item)}
        {@const descId = item.disabled && item.title ? `ctx-desc-${i}` : undefined}
        <button
          class="ctx-item"
          class:danger={item.danger}
          class:disabled={item.disabled}
          class:has-open-sub={openSubIndex === i}
          class:ctx-more={i === view.moreAt}
          data-ctx-idx={i}
          title={item.title}
          aria-disabled={item.disabled ? 'true' : undefined}
          aria-describedby={descId}
          aria-haspopup={itemHasSub ? 'menu' : undefined}
          aria-expanded={itemHasSub ? openSubIndex === i : undefined}
          role={item.checked === undefined ? 'menuitem' : 'menuitemcheckbox'}
          aria-checked={item.checked === undefined ? undefined : item.checked}
          tabindex="-1"
          onclick={(e) => clickItem(item, i, e.currentTarget)}
          onmouseenter={(e) => {
            titleIfClipped(e, item);
            if (!pointer.moved(e)) return;
            if (itemHasSub) openSubmenuAt(i, e.currentTarget, false);
            else if (openSubIndex >= 0) scheduleCloseSubmenu();
          }}
          onmousemove={(e) => {
            if (!pointer.track(e) || item.disabled) return;
            const el = e.currentTarget;
            if (document.activeElement !== el && document.activeElement !== searchEl) el.focus({ preventScroll: true });
          }}
        >
          <!-- One leading column: the row's icon, else a checkable row's check.
               A checkable row WITH an icon shows its check at the end, so it
               lines up with its neighbours (no second, empty column). -->
          {#if item.icon}
            <span class="ctx-icon"><Icon name={asIcon(item.icon)} size={13} /></span>
          {:else if item.checked}
            <span class="ctx-icon ctx-check"><Icon name="check" size={13} /></span>
          {:else}
            <span class="ctx-icon-gap"></span>
          {/if}
          <span class="ctx-label" dir="auto">{item.label}</span>
          {#if descId}<span id={descId} class="sr-only">{item.title}</span>{/if}
          {#if item.icon && item.checked}<span class="ctx-icon ctx-check" data-check-end><Icon name="check" size={13} /></span>{/if}
          {#if itemHasSub}
            <span class="ctx-chevron"><Icon name="chevronRight" size={12} /></span>
          {:else if item.hint}
            <span class="ctx-hint" class:ctx-keys={/^[⌘⇧⌥⌃]/.test(item.hint)}>{item.hint}</span>
          {/if}
        </button>
      {/if}
    {/each}
    {/snippet}
    {#if ctxMenu.filter && view.items.length}
      <div class="ctx-options" role="menu" aria-label="Context menu" onscroll={onMenuScroll}>{@render rows()}</div>
    {:else}{@render rows()}{/if}
    {#if noFilterMatches}
      <div class="ctx-empty" use:announceShown={'No matching items'}>No matching items</div>
    {/if}
  </div>

  {#if activeSubItems.length > 0}
    <div
      bind:this={subEl}
      class="ctx-menu ctx-submenu glass-raised"
      class:ctx-ready={subReady}
      style="left:{subX}px;top:{subY}px;max-height:{subMaxH ?? maxH}px;--ctx-max-width:{maxW}px"
      role="menu"
      aria-label={view.items[openSubIndex]?.label ?? 'Submenu'}
      tabindex="-1"
      onmouseenter={() => {
        if (subCloseTimer) {
          clearTimeout(subCloseTimer);
          subCloseTimer = null;
        }
      }}
    >
      {#each activeSubItems as subItem, si (si)}
        {#if subItem.separator || !subItem.label}
          <div class="ctx-sep" role="separator"></div>
        {:else}
          {@const subDescId = subItem.disabled && subItem.title ? `ctx-sub-desc-${si}` : undefined}
          <button
            class="ctx-item"
            class:danger={subItem.danger}
            class:disabled={subItem.disabled}
            title={subItem.title}
            aria-disabled={subItem.disabled ? 'true' : undefined}
            aria-describedby={subDescId}
            role={subItem.checked === undefined ? 'menuitem' : 'menuitemcheckbox'}
            aria-checked={subItem.checked === undefined ? undefined : subItem.checked}
            tabindex="-1"
            onclick={() => clickItem(subItem)}
            onmouseenter={(e) => titleIfClipped(e, subItem)}
            onmousemove={(e) => {
              const el = e.currentTarget;
              if (!pointer.track(e) || subItem.disabled) return;
              if (document.activeElement !== el) el.focus({ preventScroll: true });
            }}
          >
            {#if subItem.icon}
              <span class="ctx-icon"><Icon name={asIcon(subItem.icon)} size={13} /></span>
            {:else if subItem.checked}
              <span class="ctx-icon ctx-check"><Icon name="check" size={13} /></span>
            {:else}
              <span class="ctx-icon-gap"></span>
            {/if}
            <span class="ctx-label" dir="auto">{subItem.label}</span>
            {#if subDescId}<span id={subDescId} class="sr-only">{subItem.title}</span>{/if}
            {#if subItem.icon && subItem.checked}<span class="ctx-icon ctx-check" data-check-end><Icon name="check" size={13} /></span>{/if}
            {#if subItem.hint}<span class="ctx-hint" class:ctx-keys={/^[⌘⇧⌥⌃]/.test(subItem.hint)}>{subItem.hint}</span>{/if}
          </button>
        {/if}
      {/each}
    </div>
  {/if}
{/if}

<style>
  .ctx-backdrop {
    position: fixed;
    inset: 0;
    z-index: var(--z-popover-backdrop);
  }

  .ctx-menu {
    position: fixed;
    z-index: var(--z-popover);
    /* Measure the same intrinsic width before and after the initial clamp. */
    inline-size: max-content;
    min-inline-size: min(160px, var(--ctx-max-width));
    max-inline-size: min(260px, var(--ctx-max-width));
    border-radius: var(--radius-m);
    padding: 4px;
    display: flex;
    flex-direction: column;
    /* Scroll long menus within the visible viewport, including above the keyboard. */
    overflow-y: auto;
    overscroll-behavior: contain;
    outline: none;
    visibility: hidden;
  }
  /* Until an item takes focus, show the keyboard ring on the menu. */
  .ctx-menu:focus-visible {
    box-shadow: var(--glass-shadow), inset 0 0 0 1px var(--accent-text);
  }
  .ctx-menu.ctx-ready {
    visibility: visible;
    animation: otto-fade-in var(--dur-enter) var(--ease-out);
  }

  .ctx-item {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    min-height: 26px;
    padding-block: 0;
    padding-inline: 6px 8px;
    border: none;
    background: transparent;
    border-radius: var(--radius-s);
    color: var(--text);
    font-size: var(--fs-m);
    cursor: pointer;
    text-align: start;
    outline: none;
    transition: background var(--dur-fast) ease-out;
    flex-shrink: 0;
  }

  .ctx-item:hover:not(.disabled),
  .ctx-item:focus:not(.disabled),
  .ctx-item.has-open-sub:not(.disabled) { background: var(--hover); }
  .ctx-item:focus-visible { box-shadow: inset 0 0 0 2px var(--accent-text); }
  .ctx-chevron { display: inline-flex; align-items: center; flex-shrink: 0; margin-inline-start: 10px; color: var(--text-dim); }
  .ctx-item.danger { color: var(--danger); }
  .ctx-item.danger:hover:not(.disabled),
  .ctx-item.danger:focus:not(.disabled) { background: var(--danger-soft); }
  .ctx-item.disabled { opacity: var(--disabled-opacity); cursor: default; }
  .ctx-icon { display: flex; align-items: center; color: var(--text-dim); flex-shrink: 0; }
  .ctx-check { color: var(--accent-text); }
  @media (pointer: coarse), (max-width: 1024px) {
    .ctx-menu { background: var(--surface); backdrop-filter: none; -webkit-backdrop-filter: none; max-inline-size: min(300px, var(--ctx-max-width)); }
  }
  .ctx-menu.ctx-wide { max-inline-size: min(360px, var(--ctx-max-width)); }
  /* Searchable menus list branches and repositories, whose names differ at the end. */
  .ctx-menu.ctx-filterable { max-inline-size: min(440px, var(--ctx-max-width)); }
  /* Short names must not make it so narrow that the search field's words are cut. */
  .ctx-menu.ctx-wide.ctx-filterable { min-inline-size: min(320px, var(--ctx-max-width)); }
  @media (pointer: coarse) {
    .ctx-keys { display: none; }
    .ctx-item { min-height: 44px; padding-block: 6px; padding-inline: 10px 12px; }
  }
  .ctx-item.danger .ctx-icon { color: var(--danger); }
  .ctx-icon-gap { width: 13px; flex-shrink: 0; }
  .ctx-label { text-align: match-parent; flex: 1 1000 auto; min-inline-size: 40%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .ctx-hint { flex: 0 1 auto; min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; margin-inline-start: 12px; font-size: var(--fs-xs); color: var(--text-dim); white-space: nowrap; }
  .ctx-item.disabled .ctx-hint { opacity: 1; }
  /* All words must show: room kept for a short name is not taken from the hint, which only leaves some for a long one. */
  .ctx-wide .ctx-label { min-inline-size: 0; }
  .ctx-wide .ctx-hint { flex-shrink: 0; max-inline-size: max(60%, 160px); }
  .ctx-sep { height: 1px; background: var(--border); margin: 4px; flex-shrink: 0; }
  /* Keep the search field in place while the options list itself scrolls.
     This also keeps the accessible menu rectangle inside the viewport. */
  /* Grid: WebKit leaves a block's or a flex column's rows 10px too wide once the scrollbar shows. */
  .ctx-options { display: grid; grid-template-columns: minmax(0, 1fr); align-content: start; min-block-size: 0; overflow-y: auto; overscroll-behavior: contain; }
  .ctx-search { position: sticky; top: -4px; z-index: 1; display: flex; align-items: center; gap: 6px; margin: -4px -4px 4px; padding: 8px 12px; background: var(--surface); border-bottom: 1px solid var(--border); color: var(--text-dim); flex-shrink: 0; }
  .ctx-search-input { flex: 1; min-width: 0; border: none; background: transparent; color: var(--text); font-size: var(--fs-m); outline: none; }
  .ctx-search-clear { display: inline-flex; align-items: center; justify-content: center; width: 18px; height: 18px; padding: 0; border: none; border-radius: var(--radius-s); background: transparent; color: var(--text-dim); cursor: pointer; flex-shrink: 0; }
  @media (pointer: coarse) {
    .ctx-search-clear { min-inline-size: var(--hit-min); min-block-size: var(--hit-min); }
  }
  .ctx-search-clear:hover { background: var(--hover); color: var(--text); }
  .ctx-empty { padding: 10px 8px; text-align: center; font-size: var(--fs-s); color: var(--text-dim); }
  .ctx-search:focus-within { box-shadow: inset 0 -2px 0 var(--accent-text); }
  .ctx-item.ctx-more { color: var(--text-dim); }
  .ctx-menu.ctx-filterable { overflow-y: hidden; }
</style>
