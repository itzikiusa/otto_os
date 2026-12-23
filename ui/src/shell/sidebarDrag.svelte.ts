// Dragging a page in the sidebar, the same for the Navigator (its rows and the
// Customize rows) and the collapsed Rail: onto a favorite puts it there, onto
// another page of its own section reorders, and a favorite dropped among the
// other pages leaves Favorites. ⌥↑ / ⌥↓ moves a favorite from the keyboard.
import { moveAmong, reorderAmong } from '../lib/sidebar';
import { navUsage } from '../lib/stores/navUsage.svelte';
import { ui } from '../lib/stores/ui.svelte';

export type DropKind = 'favorite' | 'order' | 'out';

export interface SidebarDragList {
  /** Favorites on screen, in order. */
  favorites: readonly string[];
  /** Every page in the saved order. */
  modules: readonly { id: string; group: string }[];
}

export class SidebarDrag {
  /** The page being dragged. */
  id = $state<string | null>(null);
  overId = $state<string | null>(null);
  side = $state<'before' | 'after'>('before');
  /** The section (or drop area) under the pointer that takes the drop whole. */
  zone = $state<string | null>(null);
  /** Set a task after the drag began: a list that changes inside `dragstart`
   *  ends the drag in Chromium, so the empty Favorites area waits for this. */
  live = $state(false);

  /** `rowsTakeOut`: a row among the other pages takes a favorite itself (the
   *  Rail). In the Navigator the whole section around the row does. */
  constructor(private readonly list: () => SidebarDragList, private readonly rowsTakeOut = false) {}

  private isFavorite(id: string): boolean {
    return this.list().favorites.includes(id);
  }

  /** What dropping `from` on the row `to` does; null = nothing. */
  kind(from: string | null, to: string): DropKind | null {
    if (!from || from === to) return null;
    if (this.isFavorite(to)) return 'favorite';
    if (this.isFavorite(from)) return 'out';
    const group = (id: string) => this.list().modules.find((m) => m.id === id)?.group;
    return group(from) !== undefined && group(from) === group(to) ? 'order' : null;
  }

  start(e: DragEvent, id: string): void {
    this.id = id;
    e.dataTransfer?.setData('text/plain', id);
    if (e.dataTransfer) e.dataTransfer.effectAllowed = 'move';
    setTimeout(() => { if (this.id === id) this.live = true; }, 0);
  }

  over(e: DragEvent, id: string): void {
    const kind = this.kind(this.id, id);
    if (kind === 'out' && this.rowsTakeOut) this.zoneOver(e, 'rest', id);
    if (!kind || kind === 'out') return;
    e.preventDefault();
    e.stopPropagation();
    if (e.dataTransfer) e.dataTransfer.dropEffect = 'move';
    this.zone = null;
    this.overId = id;
    const order = kind === 'favorite' ? this.list().favorites : this.list().modules.map((m) => m.id);
    const at = order.indexOf(this.id!);
    this.side = at >= 0 && at < order.indexOf(id) ? 'after' : 'before';
  }

  leave(id: string): void {
    if (this.overId === id) this.overId = null;
    if (this.rowsTakeOut) this.zoneLeave(id);
  }

  drop(e: DragEvent, id: string): void {
    const from = this.id;
    const kind = this.kind(from, id);
    if (kind === 'out' && this.rowsTakeOut) this.zoneDrop(e, 'rest');
    if (!from || !kind || kind === 'out') return;
    e.preventDefault();
    e.stopPropagation();
    this.end();
    if (kind === 'order') ui.reorderSidebar(this.list().modules.map((m) => m.id), from, id);
    else if (this.isFavorite(from)) {
      const next = reorderAmong(ui.sidebarFavorites, from, id);
      if (next) ui.setSidebarFavorites(next);
    } else navUsage.addFavorite(from, id);
  }

  /** Whether an area takes the page being dragged: Favorites one that is not
   *  in it yet, the rest a favorite. */
  zoneTakes(area: 'favorites' | 'rest'): boolean {
    return this.id !== null && this.isFavorite(this.id) === (area === 'rest');
  }

  zoneOver(e: DragEvent, area: 'favorites' | 'rest', zone: string): void {
    if (!this.zoneTakes(area)) return;
    e.preventDefault();
    if (e.dataTransfer) e.dataTransfer.dropEffect = 'move';
    this.overId = null;
    this.zone = zone;
  }

  zoneLeave(zone: string): void {
    if (this.zone === zone) this.zone = null;
  }

  zoneDrop(e: DragEvent, area: 'favorites' | 'rest'): void {
    const from = this.id;
    if (!from || !this.zoneTakes(area)) return;
    e.preventDefault();
    this.end();
    if (area === 'favorites') navUsage.addFavorite(from);
    else ui.removeSidebarFavorite(from);
  }

  end(): void {
    this.id = this.overId = this.zone = null;
    this.live = false;
  }

  /** Move a favorite one place among the ones on screen. */
  moveFavorite(id: string, delta: -1 | 1): void {
    const next = moveAmong(ui.sidebarFavorites, id, delta, (x) => this.isFavorite(x));
    if (next) ui.setSidebarFavorites(next);
  }

  /** What a row spreads on its button: the drag, and ⌥↑ / ⌥↓ on a favorite
   *  (`moved` puts the focus back on the row it moved). */
  rowProps(id: string, moved: (id: string) => void): Record<string, unknown> {
    const props: Record<string, unknown> = {
      draggable: true,
      ondragstart: (e: DragEvent) => this.start(e, id),
      ondragover: (e: DragEvent) => this.over(e, id),
      ondragleave: () => this.leave(id),
      ondrop: (e: DragEvent) => this.drop(e, id),
      ondragend: () => this.end(),
    };
    if (!this.isFavorite(id)) return props;
    return {
      ...props,
      'aria-keyshortcuts': 'Alt+ArrowUp Alt+ArrowDown',
      onkeydown: (e: KeyboardEvent) => {
        if (!e.altKey || e.metaKey || e.ctrlKey || (e.key !== 'ArrowUp' && e.key !== 'ArrowDown')) return;
        e.preventDefault();
        this.moveFavorite(id, e.key === 'ArrowUp' ? -1 : 1);
        moved(id);
      },
    };
  }
}
