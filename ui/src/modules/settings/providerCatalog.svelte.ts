import { untrack } from 'svelte';
import { api } from '../../lib/api/client';
import { toasts } from '../../lib/toast.svelte';
import { loadErrorText } from '../../lib/loadError';
import { usePagePoll } from '../../lib/pagePoll.svelte';

export function providerCatalog() {
  // Dynamic model catalog: per-provider counts + freshness from
  // GET /providers/models; Refresh re-runs the daemon's source chain
  // (CLI probe / docs scrape / models.dev). Loaded independently of the
  // settings blob so a catalog hiccup never blocks this page.
  interface CatalogEntry {
    models: { id: string; label: string; source: string }[];
    fetched_at: string | null;
    stale: boolean;
    last_error?: string;
  }
  let catalog: Record<string, CatalogEntry> = $state({});
  let refreshingModels: string | null = $state(null); // provider slug, or '*' for all

  let catalogError = $state<string | null>(null);
  let sequence = 0;
  let catalogLoading = $state(false);
  let refreshErrors = $state<Record<string, string>>({});
  /** `background`: no loading state, and a failed read keeps the catalog. */
  async function loadCatalog(background = false): Promise<boolean> {
    const quiet = background && !catalogLoading;
    if (quiet && refreshingModels) return true;
    const seq = ++sequence;
    if (!quiet) { catalogLoading = true; catalogError = null; }
    try {
      const r = await api.get<{ providers: Record<string, CatalogEntry> }>('/providers/models');
      if (seq === sequence) { catalog = r.providers; catalogError = null; }
      return true;
    } catch (e) {
      if (seq !== sequence || quiet) return false;
      // Non-fatal for the page, but an unread catalog must not read as "none yet".
      catalogError = loadErrorText(e);
      return false;
    } finally {
      if (seq === sequence) catalogLoading = false;
    }
  }

  async function refreshModels(provider?: string): Promise<void> {
    if (refreshingModels || catalogLoading) return;
    const seq = ++sequence;
    refreshingModels = provider ?? '*';
    try {
      const r = await api.post<{ providers: Record<string, CatalogEntry> }>(
        '/providers/models/refresh',
        provider ? { provider } : {},
      );
      if (seq !== sequence) return;
      const next = provider ? r.providers[provider] : null;
      if (provider && !next) throw new Error('Provider missing from the catalog response.');
      catalog = provider && next ? { ...catalog, [provider]: next } : r.providers;
      if (provider) delete refreshErrors[provider];
      else refreshErrors = {};
      catalogError = null;
      if (!(next ? [next] : Object.values(r.providers)).some(c => c.stale || c.last_error)) {
        toasts.info('Model catalog refreshed');
      }
    } catch (e) {
      if (seq !== sequence) return;
      if (provider) refreshErrors[provider] = loadErrorText(e);
      else catalogError = loadErrorText(e);
    } finally {
      refreshingModels = null;
    }
  }

  $effect(() => {
    untrack(() => void loadCatalog());
  });
  // The daemon refreshes the lists on its own schedule; this reads its table.
  usePagePoll(() => loadCatalog(true), 60_000);


  return {
    get catalog() { return catalog; },
    get refreshingModels() { return refreshingModels; },
    get catalogError() { return catalogError; },
    get catalogLoading() { return catalogLoading; },
    get refreshErrors() { return refreshErrors; },
    loadCatalog, refreshModels,
  };
}
