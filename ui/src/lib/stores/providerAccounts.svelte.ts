// The signed-in person's named provider accounts (Settings › Accounts):
// Threads' start composer offers them (re-read each time it opens, so an
// account added since shows up), a thread's model chip names the one it runs
// on. A failed read offers none (the default login).
import { api } from '../api/client';
import type { ProviderAccount } from '../api/types';
import { auth } from './auth.svelte';

let cache = $state<{ who: string | null; rows: ProviderAccount[] }>({ who: null, rows: [] });
let asked: string | null | undefined;

/** Read the list again (the start composer, on open). */
export function refreshProviderAccounts(): void {
  const who = (asked = auth.me?.id ?? null);
  api.get<ProviderAccount[]>('/auth/provider-accounts').then((rows) => (cache = { who, rows }), () => {});
}

/** The accounts (empty until the first read lands). */
export function providerAccounts(): ProviderAccount[] {
  const who = auth.me?.id ?? null;
  if (asked !== who) refreshProviderAccounts();
  return cache.who === who ? cache.rows : [];
}
