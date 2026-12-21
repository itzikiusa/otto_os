// Identity & workspace containment helpers for Browser state (OT-23.02).
// Ensures authenticated browser views, cached snapshots, annotations, and
// assistant handoffs stay strictly partitioned by `(workspaceId, userId)`.

import type { BrowserAnnotation } from '../../lib/api/types';
import type { BrowserAskDraftPayload, BrowserDraftTarget } from '../../lib/browserPort';

export interface IdentityScope {
  workspaceId: string | null;
  userId: string | null;
}

/** Canonical `(workspaceId, userId)` scope key for React/Svelte effect invalidation
 *  and per-identity browser storage isolation. */
export function identityScopeKey(workspaceId: string | null | undefined, userId: string | null | undefined): string {
  const ws = (workspaceId ?? '').trim();
  const uid = (userId ?? '').trim();
  if (!ws && !uid) return '';
  return `ws:${ws}\u001fuser:${uid}`;
}

/** True when either the active workspace OR the signed-in identity changed. */
export function didIdentityScopeChange(prev: IdentityScope | null, next: IdentityScope): boolean {
  if (!prev) return false;
  return (prev.workspaceId ?? null) !== (next.workspaceId ?? null) || (prev.userId ?? null) !== (next.userId ?? null);
}

/** Filter marks strictly to the active workspace and exact URL so switching
 *  workspaces never leaks annotations into assistant handoffs. */
export function filterScopedAnnotations(
  annotations: readonly BrowserAnnotation[],
  workspaceId: string | null | undefined,
  url: string,
): BrowserAnnotation[] {
  if (!workspaceId || !url) return [];
  return annotations.filter((a) => a.workspace_id === workspaceId && a.url === url);
}

/** Validate that a draft handoff target belongs to the active workspace before
 *  transferring browser excerpts or marks into an assistant thread. */
export function isTargetInScope(
  target: BrowserDraftTarget | null | undefined,
  activeWorkspaceId: string | null | undefined,
): boolean {
  if (!target) return false;
  if (!activeWorkspaceId) return true;
  if (!target.workspaceId) return true;
  return target.workspaceId === activeWorkspaceId;
}

/** Validate an outgoing BrowserAskDraftPayload against the active workspace boundary. */
export function assertDraftPayloadInScope(
  payload: BrowserAskDraftPayload,
  activeWorkspaceId: string | null | undefined,
): boolean {
  if (!activeWorkspaceId || !payload.targetWorkspaceId) return true;
  return payload.targetWorkspaceId === activeWorkspaceId;
}

/** Tracks per-`(workspaceId, userId)` reader snapshot ownership and local UI
 *  cache reuse (OT-23.02 + OT-23.12):
 *  - When User B switches into the same workspace previously used by User A,
 *    the global `browser` store may still hold User A's cached `BrowserPage`
 *    keyed by `(ws, url)`. `isOwnedByScope(scopeKey, page)` returns `false`
 *    for User A's object, signaling `BrowserView` to hide it and force a fresh
 *    identity-scoped fetch (`fresh: true`).
 *  - Within the SAME `(workspaceId, userId)` scope, switching tabs A -> B -> A
 *    reuses the exact previously fetched `BrowserPage` object without a second
 *    network request; `observeActivePage` flags `fromLocalCache: true` while
 *    preserving the original retrieval timestamp. */
export interface ScopedPageOwnershipTracker {
  recordFreshFetch(scopeKey: string, url: string, page: object): void;
  isOwnedByScope(scopeKey: string, page: object | null | undefined): boolean;
  isLocalCacheReuse(scopeKey: string, url: string, page: object | null | undefined, wasLoading: boolean): boolean;
  clearScope(scopeKey: string): void;
  clearAll(): void;
}

export function createScopedPageOwnershipTracker(): ScopedPageOwnershipTracker {
  const ownedByScope = new Map<string, WeakSet<object>>();
  const seenUrlsByScope = new Map<string, Map<string, object>>();

  return {
    recordFreshFetch(scopeKey: string, url: string, page: object): void {
      if (!scopeKey || !page) return;
      let set = ownedByScope.get(scopeKey);
      if (!set) {
        set = new WeakSet<object>();
        ownedByScope.set(scopeKey, set);
      }
      set.add(page);
      let urls = seenUrlsByScope.get(scopeKey);
      if (!urls) {
        urls = new Map<string, object>();
        seenUrlsByScope.set(scopeKey, urls);
      }
      urls.set(url, page);
    },

    isOwnedByScope(scopeKey: string, page: object | null | undefined): boolean {
      if (!scopeKey || !page) return false;
      return ownedByScope.get(scopeKey)?.has(page) ?? false;
    },

    isLocalCacheReuse(
      scopeKey: string,
      url: string,
      page: object | null | undefined,
      wasLoading: boolean,
    ): boolean {
      if (!scopeKey || !url || !page || wasLoading) return false;
      return seenUrlsByScope.get(scopeKey)?.get(url) === page;
    },

    clearScope(scopeKey: string): void {
      ownedByScope.delete(scopeKey);
      seenUrlsByScope.delete(scopeKey);
    },

    clearAll(): void {
      ownedByScope.clear();
      seenUrlsByScope.clear();
    },
  };
}
