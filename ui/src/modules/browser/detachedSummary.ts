// Detached long-running page summary state (OT-23.25).
// Lets users detach a running or completed page summary from active tab
// navigation so browsing to another page never cancels, clears, or misbinds
// the summary's source URL and title.

export interface DetachedSummaryRecord {
  id: string;
  /** Optional identity scope key (`workspaceId + userId`) so switching users or
   *  workspaces never displays or settles another scope's detached summary (OT-23.02/25). */
  scopeKey?: string;
  sourceUrl: string;
  sourceTitle: string;
  startedAt: string;
  finishedAt: string | null;
  status: 'running' | 'done' | 'error';
  summary: string;
  engine: string;
  degraded: boolean;
  error: string;
  detached: boolean;
  /** True when the browser has navigated away from `sourceUrl`. */
  viewingDifferentPage: boolean;
}

/** Create a detached (or attached) summary job bound immutably to `sourceUrl`. */
export function createDetachedSummary(opts: {
  id: string;
  scopeKey?: string;
  sourceUrl: string;
  sourceTitle?: string;
  startedAt?: string;
  status?: 'running' | 'done' | 'error';
  summary?: string;
  engine?: string;
  degraded?: boolean;
  detached?: boolean;
}): DetachedSummaryRecord {
  return {
    id: opts.id,
    ...(opts.scopeKey ? { scopeKey: opts.scopeKey } : {}),
    sourceUrl: opts.sourceUrl,
    sourceTitle: opts.sourceTitle || opts.sourceUrl,
    startedAt: opts.startedAt || new Date().toISOString(),
    finishedAt: opts.status === 'done' ? opts.startedAt || new Date().toISOString() : null,
    status: opts.status ?? 'running',
    summary: opts.summary ?? '',
    engine: opts.engine ?? '',
    degraded: opts.degraded ?? false,
    error: '',
    detached: opts.detached ?? true,
    viewingDifferentPage: false,
  };
}

/** Toggle detachment on an existing summary record. Returns the SAME record
 *  reference when neither `detached` nor `viewingDifferentPage` changes. */
export function setSummaryDetached(
  record: DetachedSummaryRecord | null,
  detached: boolean,
  activePageUrl: string,
): DetachedSummaryRecord | null {
  if (!record) return null;
  const viewingDifferentPage = !!activePageUrl && record.sourceUrl.trim() !== activePageUrl.trim();
  if (record.detached === detached && record.viewingDifferentPage === viewingDifferentPage) {
    return record;
  }
  return {
    ...record,
    detached,
    viewingDifferentPage,
  };
}

/** Apply a browser navigation event to the summary state:
 *  - Attached summary (`detached === false`): cleared on navigation to a new URL.
 *  - Detached summary (`detached === true`): survives navigation untouched,
 *    keeps its original `sourceUrl`/`sourceTitle`, and flags `viewingDifferentPage`.
 *  Returns the EXACT SAME object reference when unchanged so reactive Svelte
 *  `$effect`s never schedule an infinite update loop (OT-23.25). */
export function applyNavigationToSummary(
  record: DetachedSummaryRecord | null,
  nextPageUrl: string,
): DetachedSummaryRecord | null {
  if (!record) return null;
  const samePage = nextPageUrl.trim() === record.sourceUrl.trim();
  if (!record.detached && !samePage) {
    return null;
  }
  const nextViewingDifferent = !samePage;
  if (record.viewingDifferentPage === nextViewingDifferent) {
    return record;
  }
  return {
    ...record,
    viewingDifferentPage: nextViewingDifferent,
  };
}

/** Settle a detached summary request strictly onto the matching job ID (and
 *  optional `sourceUrl` + `scopeKey`) so concurrent A/B requests can never
 *  cross-contaminate a detached record (OT-23.25). */
export function settleDetachedSummary(
  record: DetachedSummaryRecord | null,
  jobId: string,
  outcome:
    | { ok: true; summary: string; engine: string; degraded: boolean; finishedAt?: string; sourceUrl?: string; scopeKey?: string }
    | { ok: false; error: string; finishedAt?: string; sourceUrl?: string; scopeKey?: string },
): DetachedSummaryRecord | null {
  if (!record || record.id !== jobId) return record;
  if (outcome.sourceUrl && outcome.sourceUrl.trim() !== record.sourceUrl.trim()) return record;
  if (outcome.scopeKey && record.scopeKey && outcome.scopeKey !== record.scopeKey) return record;
  const finishedAt = outcome.finishedAt || new Date().toISOString();
  if (outcome.ok) {
    return {
      ...record,
      status: 'done',
      summary: outcome.summary,
      engine: outcome.engine,
      degraded: outcome.degraded,
      error: '',
      finishedAt,
    };
  }
  return {
    ...record,
    status: 'error',
    error: outcome.error,
    finishedAt,
  };
}
