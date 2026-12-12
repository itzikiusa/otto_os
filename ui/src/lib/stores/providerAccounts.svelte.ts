// The signed-in person's named provider accounts (Settings › Agent accounts):
// Threads' start composer offers them (re-read each time it opens, so an
// account added since shows up), a thread's model chip names the one it runs
// on. An unavailable list keeps any previously selected ID intact.
import { api, authedResponse } from '../api/client';
import type { ProviderAccount, ProviderAccountModels } from '../api/types';
import { auth } from './auth.svelte';

let cache = $state<{ who: string | null; rows: ProviderAccount[] }>({ who: null, rows: [] });
let asked: string | null | undefined;
let request = 0;

/** Read the list again (the start composer, on open). */
export function refreshProviderAccounts(): void {
  const who = (asked = auth.me?.id ?? null);
  const seq = ++request;
  api.get<ProviderAccount[]>('/auth/provider-accounts').then((rows) => {
    if (request === seq && who === (auth.me?.id ?? null)) cache = { who, rows };
  }, () => {});
}

/** The accounts (empty until the first read lands). */
export function providerAccounts(): ProviderAccount[] {
  const who = auth.me?.id ?? null;
  if (asked !== who) refreshProviderAccounts();
  return cache.who === who ? cache.rows : [];
}

/** A named login's own model list. Never fall through to the default login. */
export function accountModels(id: string): Promise<ProviderAccountModels> {
  return api.get<ProviderAccountModels>(`/auth/provider-accounts/${encodeURIComponent(id)}/models`);
}

/** One catalog per mounted view. The account and owner form the identity,
 *  so a late response after a switch cannot repopulate the current list. */
export function accountCatalog(current: () => string | null | undefined) {
  type Read = { id: string; owner: string | undefined; rows: ProviderAccountModels | null; modified: string | null; readAt: number };
  let read = $state.raw<Read | null>(null);
  let revision = $state(0);
  const selected = $derived(read && read.id === current() && read.owner === auth.me?.id ? read : null);
  $effect(() => {
    const id = current();
    const owner = auth.me?.id;
    void revision;
    read = null;
    if (!id) return;
    const request = new AbortController();
    const owns = () => !request.signal.aborted && owner === auth.me?.id && id === current();
    void authedResponse(`/auth/provider-accounts/${encodeURIComponent(id)}/models`, { signal: request.signal })
      .then(async response => {
        const rows: ProviderAccountModels = await response.json();
        const header = response.headers.get('Last-Modified');
        const modified = header && Number.isFinite(Date.parse(header)) ? header : null;
        if (owns()) read = { id, owner, rows, modified, readAt: Date.now() };
      })
      .catch(() => {
        if (owns()) read = { id, owner, rows: null, modified: null, readAt: Date.now() };
      });
    return () => request.abort();
  });
  const meta = $derived(current() && auth.meta ? {
    ...auth.meta, provider_models: { ...auth.meta.provider_models, codex: selected?.rows ?? [] },
  } : auth.meta);
  return {
    get meta() { return meta; },
    get failed() { return selected?.rows === null; },
    get rows() { return selected?.rows ?? null; },
    get modified() { return selected?.modified; },
    get readAt() { return selected?.readAt; },
    get unavailable() { return !!current() && !selected?.rows?.length; },
    retry() { revision++; },
  };
}
