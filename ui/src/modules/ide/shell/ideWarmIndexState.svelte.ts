// Reactive Svelte 5 bridge around `IdeWarmSymbolIndex` for IDE navigation & status strip (OT-16.03).

import { ideWebStorage } from '../../../lib/components/cm-ide-drafts';
import type { IdeFsEntry, IdeSearchItem, IdeSymbolNode } from '../store/ideTypes';
import {
  IdeWarmSymbolIndex,
  type WarmIndexDelta,
  type WarmIndexStatus,
  type WarmSearchOptions,
  type WarmSearchResult,
} from './ideWarmSymbolIndex';

const PERSIST_DEBOUNCE_MS = 2500;

class IdeWarmIndexState {
  private readonly index = new IdeWarmSymbolIndex();
  private persistTimer: ReturnType<typeof setTimeout> | null = null;
  status = $state<WarmIndexStatus>(this.index.getStatus());

  constructor() {
    this.index.subscribe((next) => {
      this.status = next;
    });
  }

  private schedulePersist(): void {
    if (this.persistTimer !== null) clearTimeout(this.persistTimer);
    this.persistTimer = setTimeout(() => {
      this.persistTimer = null;
      this.index.persistToStorage(ideWebStorage());
    }, PERSIST_DEBOUNCE_MS);
  }

  useRoot(rootKey: string): void {
    const clean = rootKey.trim();
    if (this.index.rootKey === clean) return;
    if (this.persistTimer !== null) {
      clearTimeout(this.persistTimer);
      this.persistTimer = null;
    }
    this.index.reset(clean);
    if (clean) {
      this.index.hydrateFromStorage(ideWebStorage(), clean);
    }
    this.status = this.index.getStatus();
  }

  searchWarm(rootKey: string, query: string, opts: WarmSearchOptions = {}): WarmSearchResult {
    if (rootKey && this.index.rootKey !== rootKey) this.useRoot(rootKey);
    const res = this.index.search(query, opts);
    this.status = this.index.getStatus();
    return res;
  }

  ingestTreeEntries(rootKey: string, entries: readonly IdeFsEntry[]): void {
    if (!rootKey || entries.length === 0) return;
    if (this.index.rootKey !== rootKey) this.useRoot(rootKey);
    this.index.ingestTreeEntries(entries);
    this.schedulePersist();
  }

  ingestFileSymbols(rootKey: string, path: string, nodes: readonly IdeSymbolNode[]): void {
    if (!rootKey || !path) return;
    if (this.index.rootKey !== rootKey) this.useRoot(rootKey);
    this.index.ingestFileSymbols(path, nodes);
    this.schedulePersist();
  }

  ingestSearchItems(rootKey: string, items: readonly IdeSearchItem[]): void {
    if (!rootKey || items.length === 0) return;
    if (this.index.rootKey !== rootKey) this.useRoot(rootKey);
    this.index.ingestSearchItems(items);
    this.schedulePersist();
  }

  enqueueDelta(rootKey: string, delta: WarmIndexDelta): void {
    if (!rootKey) return;
    if (this.index.rootKey !== rootKey) this.useRoot(rootKey);
    this.index.enqueueUpdates(delta);
    this.schedulePersist();
  }
}

export const ideWarmIndex = new IdeWarmIndexState();
