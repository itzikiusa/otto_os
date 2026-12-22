// The order of the Recent view: fixed while someone uses the list (a row must not
// move under the pointer or lose focus), and never reordered by an open made
// here; what another window or device opened moves up once the list is left alone.
import { untrack } from 'svelte';
import { ctxMenu } from '../../lib/contextmenu.svelte';
import { recentIds, type ListItem } from './connectionRows';

export class RecentOrder {
  ids = $state.raw<string[]>([]);
  private readonly own = new Set<string>();

  take(ids: string[]): void {
    this.ids = ids;
    this.own.clear();
  }

  /** Opened from this list: its new place shows on the next visit. */
  opened(id: string): void {
    this.own.add(id);
  }

  /** `next` differs by more than what was opened here. */
  changedElsewhere(next: readonly string[]): boolean {
    const others = (ids: readonly string[]) => ids.filter((id) => !this.own.has(id)).join('\n');
    return others(next) !== others(this.ids);
  }
}

/** The Recent order of one page. Call while the component is created. */
export function followRecent(o: { active: () => boolean; items: () => readonly ListItem[]; list: () => HTMLElement | null }): RecentOrder {
  const order = new RecentOrder();
  $effect(() => {
    if (!o.active()) return;
    const next = recentIds(o.items()), el = o.list(), menu = ctxMenu.open;
    if (!untrack(() => order.changedElsewhere(next))) return;
    const use = (): void => {
      if (menu || el?.matches(':hover') || el?.contains(document.activeElement)) return;
      order.take(next);
    };
    untrack(use);
    if (!el) return;
    // The focus and the pointer have left only after the event itself.
    const later = (): void => void setTimeout(use, 0);
    el.addEventListener('pointerleave', later);
    el.addEventListener('focusout', later);
    return () => {
      el.removeEventListener('pointerleave', later);
      el.removeEventListener('focusout', later);
    };
  });
  return order;
}
