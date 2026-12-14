/** Each filter has a viewport. Hold just a row id and its offset, not a
 *  reference to the old DOM or potentially huge arrays of sessions. */
type Position = { id?: string; offset: number; scroll: number };
const positions = new Map<string, Position>();

export function keepHistoryPosition(node: HTMLElement, key: string | null) {
  let position = key ? positions.get(key) : undefined;
  let lastScroll = node.scrollTop;
  const anchor = (id: string) => node.querySelector<HTMLElement>(`[data-thread-row-id="${CSS.escape(id)}"]`);

  function restore() {
    if (!key || !position || !node.clientHeight) return;
    const row = position.id && anchor(position.id);
    // A late page may contain the anchor. Keep it for the next render.
    if (position.id && !row) return;
    const delta = row ? row.getBoundingClientRect().top - node.getBoundingClientRect().top - position.offset : 0;
    node.scrollTop = row ? node.scrollTop + delta : position.scroll;
    lastScroll = node.scrollTop;
  }

  // Layout observers may run after a wheel or keyboard jump, before its
  // scroll event. Let the new position win instead of undoing that jump.
  function onLayout() {
    if (node.scrollTop === lastScroll) restore();
  }

  function remember(event: Event) {
    if (!key || !node.clientHeight) return;
    const rect = node.getBoundingClientRect();
    const target = event.target instanceof Element ? event.target.closest<HTMLElement>('[data-thread-row-id]') : null;
    const middle = document.elementFromPoint(rect.left + rect.width / 2, rect.top + rect.height / 2);
    const row = target ?? middle?.closest<HTMLElement>('[data-thread-row-id]');
    const visible = row && node.contains(row) ? row : null;
    lastScroll = node.scrollTop;
    position = {
      id: visible?.dataset.threadRowId,
      offset: visible ? visible.getBoundingClientRect().top - rect.top : 0,
      scroll: lastScroll,
    };
    positions.delete(key);
    positions.set(key, position);
    if (positions.size > 48) positions.delete(positions.keys().next().value!);
  }

  // Folding, mobile push navigation and virtual rows can all replace the
  // contents without changing the scroller element or triggering a scroll.
  const rows = new MutationObserver(onLayout);
  rows.observe(node, { childList: true });
  const resizes = new ResizeObserver(onLayout);
  resizes.observe(node);
  node.addEventListener('scroll', remember, { passive: true });
  node.addEventListener('click', remember, true);
  restore();
  return {
    update(next: string | null) {
      if (key === next) return;
      key = next;
      position = key ? positions.get(key) : undefined;
      if (!position) node.scrollTop = 0;
      else restore();
      lastScroll = node.scrollTop;
    },
    destroy() {
      node.removeEventListener('scroll', remember);
      node.removeEventListener('click', remember, true);
      rows.disconnect();
      resizes.disconnect();
    },
  };
}

/** Live metadata can change while a pointer or keyboard cursor is over
 *  History. Keep the previous order, show fresh rows and append new ones. */
export function historyOrder() {
  let last = '';
  let ids: string[] = [];
  return <T extends { session: { id: string } }>(key: string, rows: T[], hold: boolean): T[] => {
    if (hold && key === last && ids.length) {
      const pending = new Map(rows.map(row => [row.session.id, row]));
      rows = [];
      for (const id of ids) {
        const row = pending.get(id);
        if (row) rows.push(row);
        pending.delete(id);
      }
      rows.push(...pending.values());
    }
    ids = rows.map(row => row.session.id);
    last = key;
    return rows;
  };
}
