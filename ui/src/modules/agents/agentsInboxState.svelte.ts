// Module-level UI state and per-user persisted preferences for AgentsInbox so
// switching away from Agents (e.g. to Git) and returning keeps active filter
// query, fold states, and view preferences intact, and AgentsPage (⌥⌘N) reads
// the exact same hideThreads flag even when the sidebar is collapsed.

import { lsGet, lsSet } from '../../lib/storage';
import { auth } from '../../lib/stores/auth.svelte';
import { ws } from '../../lib/stores/workspace.svelte';
import { agentsInboxPrefsKey, parseAgentsInboxPreferences, type AgentsInboxPreferences } from './agentsInbox';

class AgentsInboxState {
  query = $state('');
  historyOpen = $state(false);
  telegramOpen = $state(false);
  slackOpen = $state(false);

  private edit = $state.raw<{ key: string; value: AgentsInboxPreferences } | null>(null);
  /** Parsed prefs of the last key read; localStorage is re-read only when the
   *  key changes (another user) or another window writes it (storage event). */
  private cache: { key: string; value: AgentsInboxPreferences } | null = null;
  private storageRev = $state(0);

  constructor() {
    ws.registerAgentsFilterBridge({
      getQuery: () => this.query,
      setQuery: (q: string) => { this.query = q; },
    });
    if (typeof window === 'undefined') return;
    window.addEventListener('storage', (e) => {
      if (e.key !== null && e.key !== this.cache?.key) return;
      this.cache = null;
      this.edit = null;
      this.storageRev++;
    });
  }

  get preferences(): AgentsInboxPreferences {
    void this.storageRev;
    const key = agentsInboxPrefsKey(auth.me?.id);
    if (this.edit?.key === key) return this.edit.value;
    if (this.cache?.key === key) return this.cache.value;
    const value = parseAgentsInboxPreferences(lsGet(key));
    this.cache = { key, value };
    return value;
  }

  get hideThreads(): boolean {
    return this.preferences.hideThreads;
  }

  patchPreferences(patch: Partial<AgentsInboxPreferences>): void {
    const key = agentsInboxPrefsKey(auth.me?.id);
    const value: AgentsInboxPreferences = { ...this.preferences, ...patch };
    this.edit = { key, value };
    this.cache = { key, value };
    lsSet(key, JSON.stringify(value));
  }

  setHideThreads(hideThreads: boolean): void {
    if (this.hideThreads !== hideThreads) this.patchPreferences({ hideThreads });
  }
}

export const agentsInboxState = new AgentsInboxState();
