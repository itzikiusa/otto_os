// OT-03.23: Save filtered history searches across workspaces with explicit
// access checks so unauthorized workspaces are never queried or leaked.
// Uses safeJsonParseArray (zero raw JSON.parse).
import type { RuntimeSession, RuntimeThreadMatch } from '../../lib/api/types.ts';
import { safeJsonParseArray } from '../../lib/safeJson.ts';

export interface HistorySearchFilters {
  status?: 'all' | 'closed' | 'failed' | 'completed';
  provider?: string | null;
  filePattern?: string | null;
  sinceIso?: string | null;
}

export interface SavedHistorySearch {
  id: string;
  name: string;
  ownerId: string;
  query: string;
  /** Empty array means "all currently authorized workspaces". */
  workspaceIds: string[];
  filters: HistorySearchFilters;
  createdAt: string;
}

export interface HistorySearchRecord {
  threadId: string;
  workspaceId: string;
  title: string;
  snippet: string;
  status: 'closed' | 'failed' | 'completed';
  provider: string;
  changedFiles: readonly string[];
  updatedAt: string;
}

export interface SavedSearchAccessEvaluation {
  searchId: string;
  allowedWorkspaceIds: string[];
  deniedWorkspaceIds: string[];
  allDenied: boolean;
  accessNotice: string | null;
}

export interface SavedSearchExecutionResult {
  searchId: string;
  access: SavedSearchAccessEvaluation;
  matches: HistorySearchRecord[];
}

export function createSavedHistorySearch(params: {
  id?: string;
  name: string;
  ownerId: string;
  query: string;
  workspaceIds: readonly string[];
  filters?: HistorySearchFilters;
  createdAt?: string;
}): SavedHistorySearch {
  const cleanName = params.name.trim() || 'Saved search';
  const cleanQuery = params.query.trim();
  const uniqueWs = [...new Set(params.workspaceIds.map((w) => w.trim()).filter(Boolean))];
  const createdAt = params.createdAt ?? new Date().toISOString();
  return {
    id: params.id ?? `saved-search:${params.ownerId}:${cleanName.toLowerCase().replace(/[^a-z0-9]+/g, '-')}`,
    name: cleanName,
    ownerId: params.ownerId,
    query: cleanQuery,
    workspaceIds: uniqueWs,
    filters: {
      status: params.filters?.status ?? 'all',
      provider: params.filters?.provider?.trim() || null,
      filePattern: params.filters?.filePattern?.trim() || null,
      sinceIso: params.filters?.sinceIso ?? null,
    },
    createdAt,
  };
}

/** Evaluate workspace ACLs before executing or restoring a saved history search. */
export function evaluateSavedSearchAccess(
  search: SavedHistorySearch,
  authorizedWorkspaceIds: ReadonlySet<string>,
  currentOwnerId?: string | null,
): SavedSearchAccessEvaluation {
  if (currentOwnerId && search.ownerId !== currentOwnerId) {
    return {
      searchId: search.id,
      allowedWorkspaceIds: [],
      deniedWorkspaceIds: search.workspaceIds.length ? [...search.workspaceIds] : ['*'],
      allDenied: true,
      accessNotice: 'Saved search belongs to a different account and cannot run.',
    };
  }

  if (search.workspaceIds.length === 0) {
    const allowed = [...authorizedWorkspaceIds];
    return {
      searchId: search.id,
      allowedWorkspaceIds: allowed,
      deniedWorkspaceIds: [],
      allDenied: allowed.length === 0,
      accessNotice: allowed.length === 0 ? 'No accessible workspaces for this search.' : null,
    };
  }

  const allowedWorkspaceIds: string[] = [];
  const deniedWorkspaceIds: string[] = [];
  for (const wsId of search.workspaceIds) {
    if (authorizedWorkspaceIds.has(wsId)) allowedWorkspaceIds.push(wsId);
    else deniedWorkspaceIds.push(wsId);
  }

  const allDenied = allowedWorkspaceIds.length === 0;
  const accessNotice =
    deniedWorkspaceIds.length === 0
      ? null
      : allDenied
        ? `Access denied to all ${deniedWorkspaceIds.length} workspace(s) in “${search.name}”.`
        : `Skipped ${deniedWorkspaceIds.length} restricted workspace(s): ${deniedWorkspaceIds.join(', ')}.`;

  return {
    searchId: search.id,
    allowedWorkspaceIds,
    deniedWorkspaceIds,
    allDenied,
    accessNotice,
  };
}

/** Run a saved cross-workspace history search strictly over authorized workspaces. */
export function executeSavedHistorySearch(
  search: SavedHistorySearch,
  records: readonly HistorySearchRecord[],
  authorizedWorkspaceIds: ReadonlySet<string>,
  currentOwnerId?: string | null,
): SavedSearchExecutionResult {
  const access = evaluateSavedSearchAccess(search, authorizedWorkspaceIds, currentOwnerId);
  if (access.allDenied) {
    return { searchId: search.id, access, matches: [] };
  }

  const allowedSet = new Set(access.allowedWorkspaceIds);
  const queryLower = search.query.toLowerCase();
  const fileLower = search.filters.filePattern?.toLowerCase() ?? null;
  const providerLower = search.filters.provider?.toLowerCase() ?? null;
  const sinceMs = search.filters.sinceIso ? Date.parse(search.filters.sinceIso) : NaN;

  const matches = records.filter((rec) => {
    if (!allowedSet.has(rec.workspaceId)) return false;
    if (search.filters.status && search.filters.status !== 'all' && rec.status !== search.filters.status) return false;
    if (providerLower && rec.provider.toLowerCase() !== providerLower) return false;
    if (Number.isFinite(sinceMs) && (Date.parse(rec.updatedAt) || 0) < sinceMs) return false;
    if (fileLower && !rec.changedFiles.some((f) => f.toLowerCase().includes(fileLower))) return false;
    if (queryLower) {
      const hay = `${rec.title} ${rec.snippet} ${rec.changedFiles.join(' ')}`.toLowerCase();
      if (!hay.includes(queryLower)) return false;
    }
    return true;
  });

  return { searchId: search.id, access, matches };
}

export function serializeSavedHistorySearches(searches: readonly SavedHistorySearch[]): string {
  return JSON.stringify(searches);
}

/** Safely deserialize saved history searches with strict schema validation. */
export function deserializeSavedHistorySearches(raw: string | null | undefined): SavedHistorySearch[] {
  const parsed = safeJsonParseArray<unknown>(raw, []);
  const out: SavedHistorySearch[] = [];
  for (const item of parsed) {
    if (!item || typeof item !== 'object') continue;
    const obj = item as Record<string, unknown>;
    if (typeof obj.id !== 'string' || typeof obj.name !== 'string' || typeof obj.ownerId !== 'string') continue;
    const workspaceIds = Array.isArray(obj.workspaceIds)
      ? obj.workspaceIds.filter((w): w is string => typeof w === 'string' && w.length > 0)
      : [];
    const f = obj.filters && typeof obj.filters === 'object' ? (obj.filters as Record<string, unknown>) : {};
    out.push({
      id: obj.id,
      name: obj.name,
      ownerId: obj.ownerId,
      query: typeof obj.query === 'string' ? obj.query : '',
      workspaceIds,
      filters: {
        status:
          f.status === 'closed' || f.status === 'failed' || f.status === 'completed' || f.status === 'all'
            ? f.status
            : 'all',
        provider: typeof f.provider === 'string' ? f.provider : null,
        filePattern: typeof f.filePattern === 'string' ? f.filePattern : null,
        sinceIso: typeof f.sinceIso === 'string' ? f.sinceIso : null,
      },
      createdAt: typeof obj.createdAt === 'string' ? obj.createdAt : '',
    });
  }
  return out;
}

/** Enriched browse row returned by `/runtime-sessions?browse=true` (OT-03.23).
 *  Older daemons may omit `workspace_id`, `status`, and `last_turn_status`. */
export type HistoryBrowseRow = RuntimeThreadMatch & {
  workspace_id?: string;
  status?: RuntimeSession['status'];
  last_turn_status?: RuntimeSession['last_turn_status'];
};

/** Filter a daemon browse page using authoritative permitted history metadata
 *  returned on each row first, falling back to the local inbox cache only when
 *  an older daemon omits `workspace_id` / `status` (OT-03.23). */
export function filterHistoryPage(
  page: readonly HistoryBrowseRow[],
  search: SavedHistorySearch,
  authorized: ReadonlySet<string>,
  ownerId: string,
  lookup: (id: string) => Pick<RuntimeSession, 'workspace_id' | 'status' | 'last_turn_status'> | null,
): { rows: HistoryBrowseRow[]; notice: string | null } {
  const access = evaluateSavedSearchAccess(search, authorized, ownerId);
  if (access.allDenied) return { rows: [], notice: access.accessNotice };
  const allowed = new Set(access.allowedWorkspaceIds);
  const { status = 'all', provider, sinceIso, filePattern } = search.filters;
  const since = sinceIso ? Date.parse(sinceIso) : NaN;
  let incomplete = false;
  const rows = page.filter((row) => {
    if (provider && row.provider.toLowerCase() !== provider.toLowerCase()) return false;
    if (Number.isFinite(since) && Date.parse(row.last_active_at) < since) return false;
    // Always enforce workspace authorization whenever authoritative workspace_id is present.
    const cached = lookup(row.id);
    const workspaceId = row.workspace_id ?? cached?.workspace_id ?? null;
    const rowStatus = row.status ?? cached?.status ?? null;
    const lastTurnStatus = row.last_turn_status !== undefined ? row.last_turn_status : (cached?.last_turn_status ?? null);

    if (workspaceId && !authorized.has(workspaceId)) return false;
    if (!search.workspaceIds.length && status === 'all' && !filePattern) return true;
    if (filePattern) {
      incomplete = true;
      return false;
    }
    if (search.workspaceIds.length > 0) {
      if (!workspaceId) {
        incomplete = true;
        return false;
      }
      if (!allowed.has(workspaceId)) return false;
    }
    if (status === 'closed') {
      if (!rowStatus) {
        incomplete = true;
        return false;
      }
      return rowStatus === 'closed';
    }
    if (status !== 'all') {
      if (!rowStatus && lastTurnStatus === null) {
        incomplete = true;
        return false;
      }
      return lastTurnStatus === status;
    }
    return true;
  });
  const notice = incomplete ? 'Some older threads lack filter details. Clear filters to see all results.' : null;
  return { rows, notice: [access.accessNotice, notice].filter(Boolean).join(' ') || null };
}
