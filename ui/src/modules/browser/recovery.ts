// Research-session crash recovery without automatic form resubmission
// (OT-23.03). Mirrors `crates/otto-browser/src/recovery.rs`.
//
// Tracks safe read-only (`GET`) tab locations, scroll offsets, and saved mark
// IDs separately from mutating (`POST`/`PUT`/`PATCH`/`DELETE`) form state,
// strictly scoped by `(workspaceId, userId)`. On renderer crash, restores
// safe locations and marks while refusing to blindly resubmit pending forms.

import type { BrowserLiveRecoverReq } from '../../lib/api/types/browser-recovery';
import { safeJsonParseObject } from '../../lib/safeJson.ts';

export interface ScrollPosition {
  x: number;
  y: number;
}

export type NavigationSafety = 'safe_read_only' | 'pending_form_submission';

export interface PendingFormState {
  form_page_url: string;
  action_target: string;
  method: string;
  dirty_field_count: number;
  recorded_at: string;
}

export interface TabRecoverySnapshot {
  tab_id: string;
  workspace_id: string;
  owner_id: string;
  safe_url: string;
  title: string;
  method: 'GET';
  scroll: ScrollPosition;
  annotation_ids: string[];
  safety: NavigationSafety;
  pending_form?: PendingFormState | null;
  crashed: boolean;
  updated_at: string;
}

export type TabRestoreAction = 'restore_safe_get' | 'restore_safe_hold_form' | 'skip_unsafe_url';

export interface TabRecoveryDecision {
  tab_id: string;
  action: TabRestoreAction;
  restore_url: string | null;
  title: string;
  scroll: ScrollPosition;
  annotation_ids: string[];
  resubmit_blocked: boolean;
  pending_form: PendingFormState | null;
  reason: string;
}

export interface SessionRecoveryPlan {
  workspace_id: string;
  owner_id: string;
  tabs: TabRecoveryDecision[];
  safe_restorable_count: number;
  blocked_form_count: number;
  preserved_annotation_count: number;
}

const MAX_TABS_PER_SCOPE = 64;
const recoveryKey = (workspaceId: string, userId: string) =>
  `otto_browser_recovery_v1:${workspaceId}:${userId || '_anon'}`;

/** Only http(s) URLs with a host are safe for automatic GET recovery. */
export function isSafeRestoreUrl(url: string | null | undefined): boolean {
  if (!url) return false;
  try {
    const parsed = new URL(url.trim());
    return (parsed.protocol === 'http:' || parsed.protocol === 'https:') && !!parsed.hostname;
  } catch {
    return false;
  }
}

/** Strip credentials, query parameters, and fragments from a form action URL. */
export function redactActionTarget(url: string): string {
  try {
    const parsed = new URL(url.trim());
    parsed.username = '';
    parsed.password = '';
    parsed.search = '';
    parsed.hash = '';
    return parsed.toString();
  } catch {
    return '';
  }
}

function sanitizeScroll(s: ScrollPosition | undefined): ScrollPosition {
  return {
    x: s && Number.isFinite(s.x) && s.x >= 0 ? s.x : 0,
    y: s && Number.isFinite(s.y) && s.y >= 0 ? s.y : 0,
  };
}

/** Compute the safe recovery decision for one tab snapshot.
 *  NEVER auto-resubmits pending POST/mutating forms: restores the safe GET
 *  location and marks, setting `resubmit_blocked = true` so submission stays manual. */
export function planTabRecovery(snap: TabRecoverySnapshot): TabRecoveryDecision {
  const hasPendingForm = snap.safety === 'pending_form_submission' || !!snap.pending_form;
  const restoreUrl = isSafeRestoreUrl(snap.safe_url) ? snap.safe_url.trim() : null;
  const scroll = sanitizeScroll(snap.scroll);

  if (hasPendingForm) {
    const form = snap.pending_form
      ? {
          ...snap.pending_form,
          action_target: redactActionTarget(snap.pending_form.action_target),
          method: (snap.pending_form.method || 'POST').toUpperCase(),
        }
      : null;
    const method = form?.method || 'POST';
    const target = form?.action_target || 'the form endpoint';
    return {
      tab_id: snap.tab_id,
      action: restoreUrl ? 'restore_safe_hold_form' : 'skip_unsafe_url',
      restore_url: restoreUrl,
      title: snap.title,
      scroll,
      annotation_ids: [...snap.annotation_ids],
      resubmit_blocked: true,
      pending_form: form,
      reason: `Restored safe page and marks without resubmitting ${method} to ${target}; review and submit manually.`,
    };
  }

  if (restoreUrl) {
    return {
      tab_id: snap.tab_id,
      action: 'restore_safe_get',
      restore_url: restoreUrl,
      title: snap.title,
      scroll,
      annotation_ids: [...snap.annotation_ids],
      resubmit_blocked: false,
      pending_form: null,
      reason: 'Safe read-only GET location and marks restored.',
    };
  }

  return {
    tab_id: snap.tab_id,
    action: 'skip_unsafe_url',
    restore_url: null,
    title: snap.title,
    scroll,
    annotation_ids: [...snap.annotation_ids],
    resubmit_blocked: false,
    pending_form: null,
    reason: 'Skipped non-web URL while preserving saved marks.',
  };
}

/** Build a recovery plan strictly for `(workspaceId, ownerId)`. */
export function planSessionRecovery(
  workspaceId: string,
  ownerId: string,
  snapshots: readonly TabRecoverySnapshot[],
): SessionRecoveryPlan {
  const tabs: TabRecoveryDecision[] = [];
  let safe_restorable_count = 0;
  let blocked_form_count = 0;
  let preserved_annotation_count = 0;

  for (const snap of snapshots) {
    if (snap.workspace_id !== workspaceId || snap.owner_id !== ownerId) continue;
    const decision = planTabRecovery(snap);
    preserved_annotation_count += decision.annotation_ids.length;
    if (decision.resubmit_blocked) blocked_form_count += 1;
    if (decision.action === 'restore_safe_get' || decision.action === 'restore_safe_hold_form') {
      safe_restorable_count += 1;
    }
    tabs.push(decision);
  }

  return {
    workspace_id: workspaceId,
    owner_id: ownerId,
    tabs,
    safe_restorable_count,
    blocked_form_count,
    preserved_annotation_count,
  };
}

function readScopeMap(workspaceId: string, ownerId: string): Record<string, TabRecoverySnapshot> {
  if (!workspaceId || typeof localStorage === 'undefined') return {};
  try {
    const raw = localStorage.getItem(recoveryKey(workspaceId, ownerId));
    return safeJsonParseObject<Record<string, TabRecoverySnapshot>>(raw, {});
  } catch {
    return {};
  }
}

function writeScopeMap(workspaceId: string, ownerId: string, map: Record<string, TabRecoverySnapshot>): void {
  if (!workspaceId || typeof localStorage === 'undefined') return;
  try {
    localStorage.setItem(recoveryKey(workspaceId, ownerId), JSON.stringify(map));
  } catch {
    /* ignore storage quota / private mode */
  }
}

export function upsertRecoverySnapshot(snap: TabRecoverySnapshot): void {
  if (!snap.workspace_id || !snap.tab_id) return;
  const map = readScopeMap(snap.workspace_id, snap.owner_id);
  const keys = Object.keys(map);
  if (!(snap.tab_id in map) && keys.length >= MAX_TABS_PER_SCOPE) {
    keys.sort((a, b) => (map[a]?.updated_at ?? '').localeCompare(map[b]?.updated_at ?? ''));
    delete map[keys[0]];
  }
  map[snap.tab_id] = {
    ...snap,
    method: 'GET',
    scroll: sanitizeScroll(snap.scroll),
    pending_form: snap.pending_form
      ? {
          ...snap.pending_form,
          action_target: redactActionTarget(snap.pending_form.action_target),
          method: (snap.pending_form.method || 'POST').toUpperCase(),
        }
      : null,
  };
  writeScopeMap(snap.workspace_id, snap.owner_id, map);
}

export function loadCrashedRecoveryPlan(workspaceId: string, ownerId: string): SessionRecoveryPlan {
  if (!workspaceId) {
    return {
      workspace_id: '',
      owner_id: ownerId,
      tabs: [],
      safe_restorable_count: 0,
      blocked_form_count: 0,
      preserved_annotation_count: 0,
    };
  }
  const map = readScopeMap(workspaceId, ownerId);
  const crashed = Object.values(map)
    .filter((s) => s.crashed)
    .sort((a, b) => a.tab_id.localeCompare(b.tab_id));
  return planSessionRecovery(workspaceId, ownerId, crashed);
}

export function acknowledgeRecoveredTab(workspaceId: string, ownerId: string, tabId: string): void {
  if (!workspaceId || !tabId) return;
  const map = readScopeMap(workspaceId, ownerId);
  if (tabId in map) {
    delete map[tabId];
    writeScopeMap(workspaceId, ownerId, map);
  }
}

export function clearRecoveryScope(workspaceId: string, ownerId: string): void {
  if (!workspaceId) return;
  writeScopeMap(workspaceId, ownerId, {});
}

/** Build a fallback crash snapshot when a socket closes with `reason: "crashed"`
 *  before a server-emitted `recovery_available` frame arrived. */
export function makeFallbackCrashSnapshot(opts: {
  tabId: string;
  workspaceId: string;
  ownerId: string;
  url: string;
  title: string;
  scrollX?: number;
  scrollY?: number;
}): TabRecoverySnapshot {
  return {
    tab_id: opts.tabId,
    workspace_id: opts.workspaceId,
    owner_id: opts.ownerId,
    safe_url: opts.url,
    title: opts.title,
    method: 'GET',
    scroll: sanitizeScroll({ x: opts.scrollX ?? 0, y: opts.scrollY ?? 0 }),
    annotation_ids: [],
    safety: 'safe_read_only',
    pending_form: null,
    crashed: true,
    updated_at: new Date().toISOString(),
  };
}

/** Merge the daemon's server-enriched recovery plan (which includes unwatched
 *  crashed tabs and SQLite-enriched `annotation_ids`) with any local crash
 *  snapshots for the same `(workspaceId, ownerId)` scope (OT-23.03). */
export function mergeRecoveryPlans(
  workspaceId: string,
  ownerId: string,
  daemonPlan: SessionRecoveryPlan | null,
  localPlan: SessionRecoveryPlan | null,
): SessionRecoveryPlan {
  const byTab = new Map<string, TabRecoveryDecision>();
  const ingest = (plan: SessionRecoveryPlan | null) => {
    if (!plan) return;
    if (plan.workspace_id && plan.workspace_id !== workspaceId) return;
    if (plan.owner_id && ownerId && plan.owner_id !== ownerId) return;
    for (const d of plan.tabs) {
      const existing = byTab.get(d.tab_id);
      if (!existing) {
        byTab.set(d.tab_id, {
          ...d,
          annotation_ids: [...new Set(d.annotation_ids)],
        });
        continue;
      }
      const mergedMarks = [...new Set([...existing.annotation_ids, ...d.annotation_ids])];
      const resubmitBlocked = existing.resubmit_blocked || d.resubmit_blocked;
      const restoreUrl = existing.restore_url || d.restore_url;
      byTab.set(d.tab_id, {
        ...existing,
        restore_url: restoreUrl,
        title: existing.title || d.title,
        annotation_ids: mergedMarks,
        resubmit_blocked: resubmitBlocked,
        pending_form: existing.pending_form ?? d.pending_form,
        action: resubmitBlocked
          ? (restoreUrl ? 'restore_safe_hold_form' : 'skip_unsafe_url')
          : existing.action,
        reason: resubmitBlocked ? (d.resubmit_blocked ? d.reason : existing.reason) : existing.reason,
      });
    }
  };
  // Daemon plan is authoritative (carries unwatched tabs + DB mark IDs); local
  // snapshots fill in any client-only crash detected before the daemon poll.
  ingest(daemonPlan);
  ingest(localPlan);

  const tabs = Array.from(byTab.values()).sort((a, b) => a.tab_id.localeCompare(b.tab_id));
  let safe_restorable_count = 0;
  let blocked_form_count = 0;
  let preserved_annotation_count = 0;
  for (const t of tabs) {
    if (t.action === 'restore_safe_get' || t.action === 'restore_safe_hold_form') {
      safe_restorable_count += 1;
    }
    if (t.resubmit_blocked) blocked_form_count += 1;
    preserved_annotation_count += t.annotation_ids.length;
  }
  return {
    workspace_id: workspaceId,
    owner_id: ownerId,
    tabs,
    safe_restorable_count,
    blocked_form_count,
    preserved_annotation_count,
  };
}

export interface RecoverLiveTabResponse {
  session: import('../../lib/api/types').BrowserLiveSession;
  recovery: TabRecoveryDecision;
}

/** Fetch the daemon's scoped crash-recovery plan (`GET /workspaces/{wid}/browser/live/recovery`). */
export async function fetchDaemonRecoveryPlan(
  workspaceId: string,
  fetcher?: (path: string) => Promise<SessionRecoveryPlan>,
): Promise<SessionRecoveryPlan | null> {
  if (!workspaceId) return null;
  const path = `/workspaces/${encodeURIComponent(workspaceId)}/browser/live/recovery`;
  try {
    if (fetcher) return await fetcher(path);
    const { api } = await import('../../lib/api/client');
    return await api.get<SessionRecoveryPlan>(path);
  } catch {
    return null;
  }
}

/** Dismiss pending daemon crash-recovery snapshots (`DELETE /workspaces/{wid}/browser/live/recovery`). */
export async function clearDaemonRecoveryPlan(
  workspaceId: string,
  deleter?: (path: string) => Promise<void>,
): Promise<void> {
  if (!workspaceId) return;
  const path = `/workspaces/${encodeURIComponent(workspaceId)}/browser/live/recovery`;
  try {
    if (deleter) {
      await deleter(path);
      return;
    }
    const { api } = await import('../../lib/api/client');
    await api.del<void>(path);
  } catch {
    /* ignore if daemon lacks live recovery or already cleared */
  }
}

/** Recover a crashed live tab via the daemon's safe GET endpoint
 *  (`POST /browser/tabs/{id}/live/recover`), never replaying pending forms. */
export async function recoverDaemonLiveTab(
  tabId: string,
  body: BrowserLiveRecoverReq = {},
  poster?: (path: string, payload: unknown) => Promise<RecoverLiveTabResponse>,
): Promise<RecoverLiveTabResponse> {
  const path = `/browser/tabs/${encodeURIComponent(tabId)}/live/recover`;
  if (poster) return await poster(path, body);
  const { api } = await import('../../lib/api/client');
  return await api.post<RecoverLiveTabResponse>(path, body);
}
