import { safeJsonParseObject } from '../../../lib/safeJson.ts';
import { formatDateTime, getDateTimeFormat } from '../../../lib/intlCache.ts';
// Types, timezone/quiet-hours helpers, and opaque device-scoped preferences
// for the opt-in Home Morning Briefing (X9/X10). Pure TS (Node unit-testable).

import { lsGet, lsSet } from '../../../lib/storage.ts';
import type {
  ActiveWorkflowRun,
  InsightReport,
  JenkinsController,
  JenkinsPin,
  K8sMonitorOverviewRow,
  McpApproval,
  Notice,
  PersonalAgentListItem,
  Repo,
  ScheduledTask,
  Session,
} from '../../../lib/api/types.ts';
import type { LimitsResp } from '../../../lib/api/types/usage-limits.ts';
import type { UsageStatus } from '../../../lib/api/types/usage.ts';
import type { Receipt } from '../../../lib/receipts/model.ts';
import type { LocalReviewRawItem, PrQueueRawItem } from '../boxes/homeBoxesData.ts';

export interface BriefingScope { user: string; workspace: string }
export type BriefingSourceId = 'approvals' | 'updates' | 'routines' | 'reviews' | 'builds' | 'incidents' | 'insights' | 'usage';
export type BriefingSourceStatus = 'ok' | 'partial' | 'stale' | 'unavailable' | 'error' | 'disabled';
export type BriefingTone = 'bad' | 'warn' | 'info' | 'ok' | 'neutral';
export type BriefingCategory = 'approval' | 'waiting' | 'review' | 'build' | 'incident' | 'routine' | 'receipt' | 'insight' | 'completed' | 'usage';

export interface BriefingSourceState {
  id: BriefingSourceId;
  label: string;
  status: BriefingSourceStatus;
  detail?: string;
  updatedAt?: string;
  retryable: boolean;
}

export type BriefingOpenTarget =
  | { kind: 'route'; route: string }
  | { kind: 'session'; id: string }
  | { kind: 'notice'; noticeId: string }
  | { kind: 'build'; controller: string; job: string; build?: number }
  | { kind: 'receipt'; receiptId: string };

export interface BriefingItem {
  id: string;
  revision: string;
  group: 'actionable' | 'completed' | 'usage';
  category: BriefingCategory;
  source: BriefingSourceId;
  title: string;
  detail: string;
  evidence: string;
  badge: string;
  tone: BriefingTone;
  priority: number;
  at?: string;
  sinceLastVisit: boolean;
  stale: boolean;
  snoozeKey: string;
  sharedSnooze: boolean;
  openTarget: BriefingOpenTarget;
}

export interface BriefingSnoozedRow { item: BriefingItem; until: number }
export interface QuietHoursPref { enabled: boolean; start: string; end: string }

/** Only opaque IDs, timestamps, timezone and quiet hours persist — never titles or payloads. */
export interface BriefingPrefs {
  lastOpenedAt: number | null;
  dismissed: Record<string, string>;
  snoozed: Record<string, { revision: string; until: number }>;
  timezone: string;
  quietHours: QuietHoursPref;
}

export interface BriefingReviewScope {
  checkedPrRepos: number;
  totalPrRepos: number;
  checkedLocalRepos: number;
  totalLocalRepos: number;
  truncatedPrRepos: number;
  /** Pull request lists that couldn’t be read. */
  failedPrRepos?: number;
  /** Local review lists that couldn’t be read. */
  failedLocalRepos?: number;
  prPageSize: number;
}

export interface BriefingSourceInput<T> {
  status: BriefingSourceStatus;
  data: T;
  detail?: string;
  updatedAt?: string;
}

export interface BriefingInput {
  scope: BriefingScope;
  nowMs: number;
  sinceAt: number;
  prefs: BriefingPrefs;
  sharedSnoozeUntil?: (key: string) => number;
  approvals: BriefingSourceInput<readonly McpApproval[]>;
  waitingSessions: readonly Session[];
  waitingThreads: readonly Session[];
  runtimeWaiting: readonly { id: string; title: string; at?: number }[];
  exitedSessions: readonly Session[];
  activeWorkflowRuns: readonly ActiveWorkflowRun[];
  notices: BriefingSourceInput<readonly Notice[]>;
  scheduled: BriefingSourceInput<readonly ScheduledTask[]>;
  personalAgents: BriefingSourceInput<readonly PersonalAgentListItem[]>;
  reviews: BriefingSourceInput<{ repos: readonly Repo[]; prs: readonly PrQueueRawItem[]; localReviews: readonly LocalReviewRawItem[]; partialDetail?: string; scope?: BriefingReviewScope }>;
  builds: BriefingSourceInput<{ controllers: readonly JenkinsController[]; pins: readonly JenkinsPin[] }>;
  receipts: readonly Receipt[];
  incidents: BriefingSourceInput<readonly K8sMonitorOverviewRow[]>;
  insights: BriefingSourceInput<readonly InsightReport[]>;
  usage: BriefingSourceInput<{ status: UsageStatus | null; limits: LimitsResp | null }>;
}

export interface BriefingResult {
  actionable: BriefingItem[];
  completed: BriefingItem[];
  usage: BriefingItem[];
  snoozed: BriefingSnoozedRow[];
  dismissed: BriefingItem[];
  sources: BriefingSourceState[];
  hasDegradedSource: boolean;
  cleanSlate: boolean;
  inQuietHours: boolean;
  sinceLastVisitCount: number;
}

const MAX_STORED_IDS = 200;
const CLOCK_RE = /^([01]\d|2[0-3]):([0-5]\d)$/;
const SAFE_ID_RE = /^[^\x00-\x1f]{1,180}$/;

export function briefingStorageKey(scope: BriefingScope): string {
  return 'otto.briefing.v1.' + JSON.stringify([scope.user, scope.workspace]);
}

export function defaultTimezone(): string {
  try { return Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC'; } catch { return 'UTC'; }
}

const VALID_TZ_CACHE = new Map<string, boolean>();
const QUIET_FMT_CACHE = new Map<string, Intl.DateTimeFormat>();
const BRIEFING_TIME_FMT_CACHE = new Map<string, Intl.DateTimeFormat>();
const MAX_TZ_CACHE = 64;

function cachedFmt(
  cache: Map<string, Intl.DateTimeFormat>,
  tz: string,
  build: () => Intl.DateTimeFormat,
): Intl.DateTimeFormat {
  let fmt = cache.get(tz);
  if (!fmt) {
    fmt = build();
    if (cache.size >= MAX_TZ_CACHE) cache.clear();
    cache.set(tz, fmt);
  }
  return fmt;
}

export function isValidTimezone(tz: string): boolean {
  if (!tz || typeof tz !== 'string' || tz.length > 80) return false;
  const cached = VALID_TZ_CACHE.get(tz);
  if (cached !== undefined) return cached;
  let ok = false;
  try {
    getDateTimeFormat('en-US', { timeZone: tz });
    ok = true;
  } catch {
    ok = false;
  }
  if (VALID_TZ_CACHE.size >= MAX_TZ_CACHE) VALID_TZ_CACHE.clear();
  VALID_TZ_CACHE.set(tz, ok);
  return ok;
}

export function isValidClock(value: string): boolean { return CLOCK_RE.test(value); }

export function defaultBriefingPrefs(fallbackTz = defaultTimezone()): BriefingPrefs {
  return {
    lastOpenedAt: null,
    dismissed: {},
    snoozed: {},
    timezone: isValidTimezone(fallbackTz) ? fallbackTz : 'UTC',
    quietHours: { enabled: false, start: '22:00', end: '08:00' },
  };
}

function sanitizeDismissed(raw: unknown): Record<string, string> {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return {};
  const out: Record<string, string> = {};
  let count = 0;
  for (const [k, v] of Object.entries(raw as Record<string, unknown>)) {
    if (count >= MAX_STORED_IDS) break;
    if (SAFE_ID_RE.test(k) && typeof v === 'string' && SAFE_ID_RE.test(v)) { out[k] = v; count++; }
  }
  return out;
}

function sanitizeSnoozed(raw: unknown, nowMs: number): Record<string, { revision: string; until: number }> {
  if (!raw || typeof raw !== 'object' || Array.isArray(raw)) return {};
  const out: Record<string, { revision: string; until: number }> = {};
  let count = 0;
  for (const [k, v] of Object.entries(raw as Record<string, unknown>)) {
    if (count >= MAX_STORED_IDS) break;
    if (!SAFE_ID_RE.test(k) || !v || typeof v !== 'object') continue;
    const rec = v as Record<string, unknown>;
    if (typeof rec.revision === 'string' && SAFE_ID_RE.test(rec.revision) && typeof rec.until === 'number' && Number.isFinite(rec.until) && rec.until > nowMs) {
      out[k] = { revision: rec.revision, until: rec.until };
      count++;
    }
  }
  return out;
}

export function readBriefingPrefs(scope: BriefingScope, nowMs = Date.now(), fallbackTz = defaultTimezone()): BriefingPrefs {
  const base = defaultBriefingPrefs(fallbackTz);
  if (!scope.user || !scope.workspace) return base;
  const raw = lsGet(briefingStorageKey(scope));
  if (!raw) return base;
  try {
    const p = safeJsonParseObject<Record<string, unknown>>(raw, {});
    if (Object.keys(p).length === 0) return base;
    const q = p.quietHours && typeof p.quietHours === 'object' ? (p.quietHours as Record<string, unknown>) : null;
    return {
      lastOpenedAt: typeof p.lastOpenedAt === 'number' && Number.isFinite(p.lastOpenedAt) && p.lastOpenedAt > 0 ? p.lastOpenedAt : null,
      dismissed: sanitizeDismissed(p.dismissed),
      snoozed: sanitizeSnoozed(p.snoozed, nowMs),
      timezone: typeof p.timezone === 'string' && isValidTimezone(p.timezone) ? p.timezone : base.timezone,
      quietHours: {
        enabled: q?.enabled === true,
        start: typeof q?.start === 'string' && isValidClock(q.start) ? q.start : base.quietHours.start,
        end: typeof q?.end === 'string' && isValidClock(q.end) ? q.end : base.quietHours.end,
      },
    };
  } catch { return base; }
}

export function writeBriefingPrefs(scope: BriefingScope, prefs: BriefingPrefs, nowMs = Date.now()): boolean {
  if (!scope.user || !scope.workspace) return false;
  const clean: BriefingPrefs = {
    lastOpenedAt: prefs.lastOpenedAt && Number.isFinite(prefs.lastOpenedAt) ? prefs.lastOpenedAt : null,
    dismissed: sanitizeDismissed(prefs.dismissed),
    snoozed: sanitizeSnoozed(prefs.snoozed, nowMs),
    timezone: isValidTimezone(prefs.timezone) ? prefs.timezone : defaultTimezone(),
    quietHours: {
      enabled: !!prefs.quietHours.enabled,
      start: isValidClock(prefs.quietHours.start) ? prefs.quietHours.start : '22:00',
      end: isValidClock(prefs.quietHours.end) ? prefs.quietHours.end : '08:00',
    },
  };
  const key = briefingStorageKey(scope);
  const raw = JSON.stringify(clean);
  lsSet(key, raw);
  return lsGet(key) === raw;
}

function clockMinutes(clock: string): number {
  const m = CLOCK_RE.exec(clock);
  return m ? Number(m[1]) * 60 + Number(m[2]) : 0;
}

export function isInQuietHours(nowMs: number, prefs: BriefingPrefs): boolean {
  if (!prefs.quietHours.enabled || !isValidClock(prefs.quietHours.start) || !isValidClock(prefs.quietHours.end)) return false;
  const tz = isValidTimezone(prefs.timezone) ? prefs.timezone : 'UTC';
  let hour = 0, minute = 0;
  try {
    const fmt = cachedFmt(QUIET_FMT_CACHE, tz, () => getDateTimeFormat('en-US', { timeZone: tz, hour: '2-digit', minute: '2-digit', hourCycle: 'h23' }));
    const parts = fmt.formatToParts(new Date(nowMs));
    for (const p of parts) {
      if (p.type === 'hour') hour = Number(p.value) % 24;
      else if (p.type === 'minute') minute = Number(p.value);
    }
  } catch {
    const d = new Date(nowMs);
    hour = d.getUTCHours();
    minute = d.getUTCMinutes();
  }
  const cur = hour * 60 + minute;
  const start = clockMinutes(prefs.quietHours.start);
  const end = clockMinutes(prefs.quietHours.end);
  if (start === end) return true;
  return start < end ? cur >= start && cur < end : cur >= start || cur < end;
}

export function formatBriefingTime(isoOrMs: string | number | null | undefined, timezone: string): string {
  if (isoOrMs === null || isoOrMs === undefined || isoOrMs === '') return '';
  const ms = typeof isoOrMs === 'number' ? isoOrMs : Date.parse(isoOrMs);
  if (!Number.isFinite(ms)) return '';
  const tz = isValidTimezone(timezone) ? timezone : 'UTC';
  try {
    const fmt = cachedFmt(BRIEFING_TIME_FMT_CACHE, tz, () => getDateTimeFormat(undefined, { timeZone: tz, month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' }));
    return fmt.format(new Date(ms));
  } catch { return formatDateTime(ms); }
}
