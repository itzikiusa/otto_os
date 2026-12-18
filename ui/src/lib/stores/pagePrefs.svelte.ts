import { safeJsonParse } from '../safeJson';
type PagePreference = { actions?: string[]; view?: string };

export interface ViewActionDef {
  id: string;
  label: string;
}

export interface ViewOptionDef {
  id: string;
  label: string;
}

export interface ViewCustomization {
  pageId: string;
  actions?: readonly ViewActionDef[];
  defaultActions?: readonly string[];
  views?: readonly ViewOptionDef[];
  fallbackView?: string;
}

const STORAGE_KEY = 'otto.pagePrefs';

function readPreferences(): Map<string, PagePreference> {
  const pages = new Map<string, PagePreference>();
  try {
    const saved: unknown = safeJsonParse<unknown>(globalThis.localStorage?.getItem(STORAGE_KEY), null);
    if (!saved || typeof saved !== 'object' || Array.isArray(saved)) return pages;

    for (const [id, value] of Object.entries(saved)) {
      if (!value || typeof value !== 'object') continue;
      const { actions, view } = value;
      pages.set(id, {
        actions: Array.isArray(actions) ? actions.filter((action): action is string => typeof action === 'string') : undefined,
        view: typeof view === 'string' ? view : undefined,
      });
    }
  } catch {
    // A corrupt or unavailable localStorage starts with the page's defaults.
  }
  return pages;
}

class PagePrefs {
  private pages = $state.raw(readPreferences());

  pinnedActions(pageId: string, defaults: readonly string[] = []): string[] {
    return [...(this.pages.get(pageId)?.actions ?? defaults)];
  }

  toggleAction(pageId: string, actionId: string, defaults: readonly string[] = []): void {
    const pinned = new Set(this.pinnedActions(pageId, defaults));
    if (!pinned.delete(actionId)) pinned.add(actionId);
    this.save(pageId, { ...this.pages.get(pageId), actions: [...pinned] });
  }

  defaultView(pageId: string, fallback: string, views?: readonly ViewOptionDef[]): string {
    const saved = this.pages.get(pageId)?.view;
    return saved !== undefined && (!views || views.some(({ id }) => id === saved)) ? saved : fallback;
  }

  setDefaultView(pageId: string, viewId: string): void {
    this.save(pageId, { ...this.pages.get(pageId), view: viewId });
  }

  resetPage(pageId: string): void {
    this.save(pageId, undefined);
  }

  private save(pageId: string, preference: PagePreference | undefined): void {
    const next = new Map(this.pages);
    if (preference) next.set(pageId, preference);
    else next.delete(pageId);
    this.pages = next;

    try {
      globalThis.localStorage?.setItem(STORAGE_KEY, JSON.stringify(Object.fromEntries(next)));
    } catch {
      // The new preference still applies for this app session.
    }
  }
}

export const pagePrefs = new PagePrefs();
