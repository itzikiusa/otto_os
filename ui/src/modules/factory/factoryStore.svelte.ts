// Factory's live store: the workspace's queue (list rows) and the work items
// a page holds open. Event-driven, never a fast poll:
//  - every `factory_item_updated` of the workspace on screen, and of an item a
//    page holds open (`watch`, whatever its workspace and however the page was
//    reached), refetches that item; the detail carries its list row, so one
//    GET refreshes both (`deleted: true` drops both);
//  - a socket resync, and a 30 s fallback while the socket is down, come from
//    the pages' `liveQuery`s (FactoryPage / FactoryItemPage), which call
//    `loadList` / `loadItem`;
//  - a slower, older answer never lands last: every load takes a
//    `latestOnly` ticket, and a fetched item replaces the held one only when
//    its `rev` is not older.
import { onLive, type LiveEvent } from '../../lib/live';
import { loadErrorText } from '../../lib/loadError';
import { latestOnly, type Latest } from '../../lib/latest';
import * as factoryApi from '../../lib/api/factory';
import type { FactoryItemDetail, FactoryItemSummary } from '../../lib/api/types';
import { asksYou, isNewer, summaryOf, upsertRow, type Slots } from './factoryModel';

class FactoryStore {
  /** The queue of `listWs`, as the daemon ordered it. */
  items = $state.raw<FactoryItemSummary[]>([]);
  listWs = $state<string | null>(null);
  listLoading = $state(false);
  /** Human cause of the last failed list load; cleared by the next good one. */
  listError = $state<string | null>(null);
  /** True once the list of `listWs` loaded at least once (empty ≠ loading). */
  listLoaded = $state(false);
  /** item id → its detail. */
  details = $state.raw<Record<string, FactoryItemDetail>>({});
  /** item id → why its last load failed. */
  detailErrors = $state.raw<Record<string, string>>({});
  /** item id → the item is gone (deleted / archived, or 404). */
  gone = $state.raw<Record<string, true>>({});

  /** workspace id → the items that hold a slot now, and the limit. */
  slots = $state.raw<Record<string, Slots>>({});

  private listSeq = latestOnly();
  private itemSeq = new Map<string, Latest>();
  private off: (() => void) | null = null;
  /** item id → how many pages show it now. */
  private watched = new Map<string, number>();
  private recount: ReturnType<typeof setTimeout> | null = null;

  /** Subscribe to item events once, on first use. */
  private live(): void {
    if (this.off) return;
    this.off = onLive(['factory_item_updated'], (ev) => this.onEvent(ev));
  }

  /** A page shows this item: follow it until the returned release is called. */
  watch(id: string): () => void {
    this.live();
    this.watched.set(id, (this.watched.get(id) ?? 0) + 1);
    let held = true;
    return () => {
      if (!held) return;
      held = false;
      const n = (this.watched.get(id) ?? 1) - 1;
      if (n > 0) this.watched.set(id, n);
      else this.watched.delete(id);
    };
  }

  onEvent(ev: LiveEvent): void {
    const id = typeof ev.item_id === 'string' ? ev.item_id : null;
    if (!id || (ev.workspace_id !== this.listWs && !this.watched.has(id))) return;
    if (ev.deleted === true) {
      this.drop(id);
      return;
    }
    const held = this.details[id];
    if (held && typeof ev.rev === 'number' && ev.rev <= held.rev) return; // already have it
    void this.loadItem(id);
  }

  /** (Re)load the queue of `workspaceId`. Resolves false on failure. */
  async loadList(workspaceId: string, signal?: AbortSignal): Promise<boolean> {
    this.live();
    if (this.listWs !== workspaceId) {
      // Another workspace's items are not "stale data" for this one.
      this.listWs = workspaceId;
      this.items = [];
      this.listLoaded = false;
      this.listError = null;
    }
    const t = this.listSeq.begin();
    signal?.addEventListener('abort', () => this.listSeq.cancel(), { once: true });
    this.listLoading = true;
    try {
      const resp = await factoryApi.listFactoryItems(workspaceId, {}, t.signal);
      if (!t.current) return true;
      // A held detail newer than the list's row speaks for that row.
      this.takeSlots(workspaceId, resp);
      this.items = resp.items.map((r) => {
        const d = this.details[r.id];
        return d && !isNewer(d, r) ? summaryOf(d) : r;
      });
      this.listError = null;
      this.listLoaded = true;
      return true;
    } catch (e) {
      if (!t.current) return true;
      this.listError = loadErrorText(e);
      return false;
    } finally {
      if (t.current) this.listLoading = false;
    }
  }

  private takeSlots(workspaceId: string, r: { items: FactoryItemSummary[]; running?: number; max_running?: number }): void {
    if (r.running === undefined || r.max_running === undefined) return;
    this.slots = { ...this.slots, [workspaceId]: { running: r.running, max: r.max_running, asks: r.items.filter(asksYou).length } };
  }

  /** How many of the workspace's items run now, for a page without its queue. */
  async loadSlots(workspaceId: string): Promise<void> {
    try {
      this.takeSlots(workspaceId, await factoryApi.listFactoryItems(workspaceId, { state: 'active', limit: 500 }));
    } catch {
      // Only a hint beside "Start now"; the daemon decides.
    }
  }

  /** (Re)load one item (and its list row). Resolves the held detail, or null. */
  async loadItem(id: string): Promise<FactoryItemDetail | null> {
    this.live();
    let seq = this.itemSeq.get(id);
    if (!seq) this.itemSeq.set(id, (seq = latestOnly()));
    const t = seq.begin();
    try {
      const d = await factoryApi.getFactoryItem(id, t.signal);
      if (!t.current) return this.details[id] ?? null;
      this.put(d);
      if (this.detailErrors[id]) {
        const { [id]: _, ...rest } = this.detailErrors;
        this.detailErrors = rest;
      }
      return this.details[id] ?? null;
    } catch (e) {
      if (!t.current) return this.details[id] ?? null;
      const status = (e as { status?: number } | null)?.status;
      if (status === 404) this.drop(id);
      else this.detailErrors = { ...this.detailErrors, [id]: loadErrorText(e) };
      return null;
    }
  }

  /** Take a detail a write returned (or a fetch), unless a newer one is held. */
  put(d: FactoryItemDetail): void {
    if (!isNewer(this.details[d.id], d)) return;
    this.details = { ...this.details, [d.id]: d };
    if (d.workspace_id !== this.listWs) return;
    const was = this.items.find((r) => r.id === d.id)?.state;
    this.items = upsertRow(this.items, summaryOf(d));
    // A start or an end changes how many slots are taken.
    if (was !== d.state && this.slots[d.workspace_id]) {
      if (this.recount) clearTimeout(this.recount);
      this.recount = setTimeout(() => void this.loadSlots(d.workspace_id), 400);
    }
  }

  private drop(id: string): void {
    this.itemSeq.get(id)?.cancel();
    this.items = this.items.filter((r) => r.id !== id);
    if (this.details[id]) {
      const { [id]: _, ...rest } = this.details;
      this.details = rest;
    }
    this.gone = { ...this.gone, [id]: true };
  }

  /** After DELETE: drop the row and the detail. */
  forget(id: string): void {
    this.drop(id);
  }
}

export const factory = new FactoryStore();
