// MCP profiles, shared by the MCP → Profiles page, the new-session "MCP tools"
// picker and the session menu's "MCP tools" row. One cached `GET
// /mcp/profiles` per page life (reloaded after an edit); the daemon resolves
// what a session actually gets, this only labels and offers.
import { mcpCpApi } from '../api/mcp';
import { loadErrorText } from '../loadError';
import type { McpProfile, McpToolGroup } from '../api/types';
import { selectionLabel } from '../mcpProfiles';
import { syncResource } from '../resourceSync';

class McpProfilesStore {
  profiles = $state.raw<McpProfile[]>([]);
  groups = $state.raw<McpToolGroup[]>([]);
  defaultId = $state('full');
  loaded = $state(false);
  loading = $state(false);
  error = $state<string | null>(null);
  #inflight: Promise<void> | null = null;
  #queued: Promise<void> | null = null;

  /** A forced read after a write must start after any older GET settles.
   *  Concurrent forced callers share that next read. */
  load(force = false): Promise<void> {
    if (this.loaded && !force) return Promise.resolve();
    if (this.#inflight) {
      if (!force) return this.#inflight;
      return this.#queued ??= this.#inflight.then(() => {
        this.#queued = null;
        return this.load(true);
      });
    }
    this.loading = true;
    this.error = null;
    this.#inflight = mcpCpApi
      .cpProfiles()
      .then((r) => {
        this.profiles = r.profiles;
        this.groups = r.groups;
        this.defaultId = r.default_id;
        this.loaded = true;
      })
      .catch((e) => {
        this.error = loadErrorText(e);
      })
      .finally(() => {
        this.loading = false;
        this.#inflight = null;
      });
    return this.#inflight;
  }

  /** "Database + Issues", or "Full (default)" for a session storing none. */
  labelFor(ids: string[]): string {
    return selectionLabel(ids, this.profiles, this.defaultId);
  }
}

export const mcpProfiles = new McpProfilesStore();

// A profile created, edited, removed or made default from another window or
// device (`resource_changed` kind `mcp_profile`). Only a store someone loaded
// re-reads; one never loaded has nothing stale.
if (typeof window !== 'undefined') {
  syncResource({ kinds: ['mcp_profile'], refetch: () => (mcpProfiles.loaded ? mcpProfiles.load(true) : undefined) });
}
