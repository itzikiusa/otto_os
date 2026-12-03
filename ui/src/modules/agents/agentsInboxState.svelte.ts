// Module-level UI state and per-user persisted preferences for AgentsInbox so
// switching away from Agents (e.g. to Git) and returning keeps active filter
// query, fold states, and view preferences intact, and AgentsPage (⌥⌘N) reads
// the exact same hideThreads flag even when the sidebar is collapsed.

import { lsGet, lsSet } from '../../lib/storage';
import { auth } from '../../lib/stores/auth.svelte';
import { agentsInboxPrefsKey, parseAgentsInboxPreferences, type AgentsInboxPreferences } from './agentsInbox';

class AgentsInboxState {
  query = $state('');
  historyOpen = $state(false);
  telegramOpen = $state(false);
  slackOpen = $state(false);

  private edit = $state.raw<{ key: string; value: AgentsInboxPreferences } | null>(null);
  private cache: { key: string; raw: string | null; value: AgentsInboxPreferences } | null = null;

  get preferences(): AgentsInboxPreferences {
    const key = agentsInboxPrefsKey(auth.me?.id);
    if (this.edit?.key === key) return this.edit.value;
    const raw = lsGet(key);
    if (this.cache?.key === key && this.cache.raw === raw) return this.cache.value;
    const value = parseAgentsInboxPreferences(raw);
    this.cache = { key, raw, value };
    return value;
  }

  get hideThreads(): boolean {
    return this.preferences.hideThreads;
  }

  patchPreferences(patch: Partial<AgentsInboxPreferences>): void {
    const key = agentsInboxPrefsKey(auth.me?.id);
    const value: AgentsInboxPreferences = { ...this.preferences, ...patch };
    const raw = JSON.stringify(value);
    this.edit = { key, value };
    this.cache = { key, raw, value };
    lsSet(key, raw);
  }

  setHideThreads(hideThreads: boolean): void {
    if (this.hideThreads !== hideThreads) this.patchPreferences({ hideThreads });
  }
}

export const agentsInboxState = new AgentsInboxState();
