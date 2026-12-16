import { tick } from 'svelte';
import { resyncViewportFit } from '../../lib/viewportFit';

export const searchOptionId = (id: string): string => `conn-search-opt-${id}`;

// WebKit can deliver a pending resize after Back mounts the list. Let it
// settle before focusing, so viewportFit sees the new keyboard-free height
// and doesn't scroll back up to the input as if a keyboard had opened.
export function restoreSearchPreview(list: HTMLElement, body: HTMLElement, selected: () => string | null) {
  const frame = requestAnimationFrame(() => {
    const id = selected();
    if (!id || !list.isConnected || (document.activeElement !== document.body &&
        document.activeElement?.id !== 'app-content')) return;
    resyncViewportFit();
    body.querySelector<HTMLInputElement>('.conn-search-field input')?.focus({ preventScroll: true });
    void scrollSearchRowIntoView(list, id);
  });
  return () => cancelAnimationFrame(frame);
}

export async function scrollSearchRowIntoView(listEl: HTMLElement | null, id: string, index = -1, rowH = 54): Promise<void> {
  await tick();
  const hit = listEl?.querySelector<HTMLElement>(`.conn-row[data-connection-id="${CSS.escape(id)}"]`);
  if (hit) {
    hit.scrollIntoView?.({ block: 'nearest' });
    return;
  }
  if (!listEl || index < 0) return;
  const body = listEl.closest<HTMLElement>('.page-body');
  if (!body) return;
  const rowTop = listEl.getBoundingClientRect().top + index * rowH;
  const br = body.getBoundingClientRect();
  if (rowTop < br.top || rowTop + rowH > br.bottom) {
    body.scrollTop += rowTop - br.top - body.clientHeight / 2;
    await new Promise<void>(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve())));
    listEl.querySelector<HTMLElement>(`.conn-row[data-connection-id="${CSS.escape(id)}"]`)?.scrollIntoView({ block: 'nearest' });
  }
}
