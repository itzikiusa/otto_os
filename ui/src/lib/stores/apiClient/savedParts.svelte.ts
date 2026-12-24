// The presets (saved logins, header groups and scripts) of every workspace the
// person can see: one list for the tabs of a request, the dialog and a send.

import { api } from '../../api/client';
import { exportRequest, sortParts, wholeRequest, type SavedParts, type WholeRequest } from '../../api/savedParts';
import type { ApiRequest, ApiSavedKind, ApiSavedPart, ApiSavedPartUses, ApiUsePresetReq, ApiUsePresetResp, Id, UpsertApiSavedPartReq } from '../../api/types';
import { loadErrorText } from '../../loadError';
import { apiClient } from '../apiClient.svelte';
import type { ApiDraft } from './model';

class SavedPartsStore {
  list = $state.raw<readonly ApiSavedPart[]>([]);
  error = $state<string | null>(null);
  loading = $state(false);
  loaded = $state(false);
  readonly byId = $derived(new Map(this.list.map((p) => [p.id, p])));
  private seq = 0;
  private base = '';

  /** Re-read the list; null when that failed (what is shown stays). */
  async refresh(): Promise<SavedParts | null> {
    const base = apiClient.base();
    if (!base) return null;
    if (base !== this.base) { this.reset(); this.base = base; }
    const seq = ++this.seq;
    this.loading = true;
    try {
      const list = await api.get<ApiSavedPart[]>(this.path(), undefined, { noDedupe: true });
      if (seq === this.seq) { this.list = list; this.error = null; this.loaded = true; }
      return new Map(list.map((p) => [p.id, p]));
    } catch (e) {
      if (seq === this.seq) this.error = loadErrorText(e);
      return null;
    } finally {
      if (seq === this.seq) this.loading = false;
    }
  }

  of(kind: ApiSavedKind): ApiSavedPart[] {
    return sortParts(this.list, kind);
  }

  view(d: ApiDraft): ApiDraft {
    return this.loaded ? wholeRequest(d, this.byId).draft : d;
  }

  async written(requests: ApiRequest[]): Promise<ApiRequest[]> {
    const parts = await this.refresh();
    if (!parts) throw new Error(`Couldn’t read the presets. ${this.error ?? ''}`.trim());
    return requests.map((r) => exportRequest(r, parts));
  }

  async whole(d: ApiDraft): Promise<WholeRequest> {
    // What THIS read brought, not the list: a newer read may still be on its way.
    const parts = await this.refresh();
    if (!parts) throw new Error(`Couldn’t read the presets this request uses. ${this.error ?? ''}`.trim());
    const whole = wholeRequest(d, parts);
    if (whole.problem) throw whole.problem;
    return whole;
  }

  private path(rest = ''): string {
    return `${apiClient.base()}/saved-parts${rest}`;
  }
  private put(part: ApiSavedPart): ApiSavedPart {
    this.seq++; // a list read before this write doesn't know it
    this.loading = false;
    this.list = [...this.list.filter((p) => p.id !== part.id), part];
    return part;
  }

  async create(kind: ApiSavedKind, name: string, data: ApiSavedPart['data']): Promise<ApiSavedPart> {
    return this.put(await api.post<ApiSavedPart>(this.path(), { kind, name, data } satisfies UpsertApiSavedPartReq));
  }
  async change(part: ApiSavedPart, patch: Pick<UpsertApiSavedPartReq, 'name' | 'data' | 'hosts'>): Promise<ApiSavedPart> {
    return this.put(await api.patch<ApiSavedPart>(this.path(`/${encodeURIComponent(part.id)}`), { ...patch, expected_updated_at: part.updated_at } satisfies UpsertApiSavedPartReq));
  }
  uses(id: Id): Promise<ApiSavedPartUses> {
    return api.get<ApiSavedPartUses>(this.path(`/${encodeURIComponent(id)}/uses`), undefined, { noDedupe: true });
  }
  /** Put a preset on many requests at once; says which ones changed. */
  async use(id: Id, req: ApiUsePresetReq): Promise<ApiUsePresetResp> {
    return api.long.post<ApiUsePresetResp>(this.path(`/${encodeURIComponent(id)}/use`), req);
  }
  /** `copy`: every request that uses it gets its own copy first. */
  async remove(id: Id, copy: boolean): Promise<void> {
    await api.del(this.path(`/${encodeURIComponent(id)}${copy ? '?copy=true' : ''}`));
    this.seq++;
    this.loading = false;
    this.list = this.list.filter((p) => p.id !== id);
  }

  reset(): void {
    this.seq++;
    this.base = '';
    this.list = [];
    this.error = null;
    this.loading = this.loaded = false;
  }
}

export const savedParts = new SavedPartsStore();

if (typeof window !== 'undefined') window.addEventListener('otto:auth-changed', () => savedParts.reset());
