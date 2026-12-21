// Persistent client-side storage for Pass 5 Security Report Quality &
// Governance records (reviewer confidence, reusable internal remediation
// guidance, repository move mappings, ownership rules, license decisions,
// configured waivers, and lifecycle verification events).
//
// Uses an injectable StorageLike interface so Node unit tests can assert
// persistence across component unmount/reopen deterministically without a DOM.

import type {
  ConfidenceInput,
  InternalRemediationGuidance,
  RepoMoveMapping,
} from './reportQualityGovernance.ts';
import { safeJsonParse } from '../../../lib/safeJson.ts';
import type {
  PackageLicenseDecision,
  WorkspaceDefinition,
} from './reportQualityDependencies.ts';
import type {
  FindingLifecycleInput,
  OwnershipRule,
} from './reportQualityProvenance.ts';
import type {
  ConfiguredSuppression,
  ExpiryUrgency,
  WaiverDescriptor,
} from './reportQualityWaivers.ts';
import type { ReportScanInput } from './reportQualityTypes.ts';

export interface StorageLike {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem?(key: string): void;
}

export interface PersistedOwnershipConfig {
  repository_maintainer: string;
  rules: OwnershipRule[];
}

const memoryFallback = new Map<string, string>();
const fallbackStorage: StorageLike = {
  getItem: (key) => memoryFallback.get(key) ?? null,
  setItem: (key, value) => {
    memoryFallback.set(key, value);
  },
  removeItem: (key) => {
    memoryFallback.delete(key);
  },
};

function defaultStorage(): StorageLike {
  try {
    if (typeof globalThis !== 'undefined' && 'localStorage' in globalThis && globalThis.localStorage) {
      return globalThis.localStorage;
    }
  } catch {
    // Restricted webview or private context: fall back to in-memory map.
  }
  return fallbackStorage;
}

let storeVersion = 0;
const listeners = new Set<() => void>();

export function getReportQualityStoreVersion(): number {
  return storeVersion;
}

export function subscribeReportQualityStore(listener: () => void): () => void {
  listeners.add(listener);
  return () => {
    listeners.delete(listener);
  };
}

function notifyStoreChange(): void {
  storeVersion += 1;
  for (const listener of listeners) {
    try {
      listener();
    } catch {
      // Keep store notifications resilient.
    }
  }
}

function readJson<T>(key: string, fallback: T, storage?: StorageLike): T {
  const backend = storage ?? defaultStorage();
  try {
    const raw = backend.getItem(key);
    if (!raw) return fallback;
    return safeJsonParse(raw, fallback);
  } catch {
    return fallback;
  }
}

function writeJson<T>(key: string, value: T, storage?: StorageLike): void {
  const backend = storage ?? defaultStorage();
  try {
    backend.setItem(key, JSON.stringify(value));
  } catch {
    // Ignore quota errors while still updating listeners.
  }
  if (!storage) notifyStoreChange();
}

export function createMemoryStorage(): StorageLike {
  const map = new Map<string, string>();
  return {
    getItem: (key) => map.get(key) ?? null,
    setItem: (key, value) => {
      map.set(key, value);
    },
    removeItem: (key) => {
      map.delete(key);
    },
  };
}

// ---------------------------------------------------------------------------
// OT-18.24: Reviewer confidence persisted per report & finding identity
// ---------------------------------------------------------------------------

const CONFIDENCE_PREFIX = 'otto.security.confidence.v1:';

export function loadReviewerConfidence(
  reportId: string,
  storage?: StorageLike,
): ConfidenceInput[] {
  if (!reportId) return [];
  const data = readJson<unknown>(`${CONFIDENCE_PREFIX}${reportId}`, [], storage);
  return Array.isArray(data) ? (data as ConfidenceInput[]) : [];
}

export function saveReviewerConfidence(
  reportId: string,
  inputs: readonly ConfidenceInput[],
  storage?: StorageLike,
): void {
  if (!reportId) return;
  writeJson(`${CONFIDENCE_PREFIX}${reportId}`, [...inputs], storage);
}

// ---------------------------------------------------------------------------
// OT-18.25: Reusable internal remediation guidance persisted per scope
// ---------------------------------------------------------------------------

const GUIDANCE_PREFIX = 'otto.security.guidance.v1:';

export function loadInternalGuidance(
  scopeKey = 'default',
  storage?: StorageLike,
): InternalRemediationGuidance[] {
  const data = readJson<unknown>(`${GUIDANCE_PREFIX}${scopeKey || 'default'}`, [], storage);
  return Array.isArray(data) ? (data as InternalRemediationGuidance[]) : [];
}

export function saveInternalGuidance(
  scopeKey: string,
  library: readonly InternalRemediationGuidance[],
  storage?: StorageLike,
): void {
  writeJson(`${GUIDANCE_PREFIX}${scopeKey || 'default'}`, [...library], storage);
}

// ---------------------------------------------------------------------------
// OT-18.21: Repository move mappings applied during evidence link navigation
// ---------------------------------------------------------------------------

const REPO_MOVES_PREFIX = 'otto.security.repo_moves.v1:';

export function loadRepoMoveMappings(
  scopeKey = 'default',
  storage?: StorageLike,
): RepoMoveMapping[] {
  const data = readJson<unknown>(`${REPO_MOVES_PREFIX}${scopeKey || 'default'}`, [], storage);
  return Array.isArray(data) ? (data as RepoMoveMapping[]) : [];
}

export function saveRepoMoveMappings(
  scopeKey: string,
  mappings: readonly RepoMoveMapping[],
  storage?: StorageLike,
): void {
  writeJson(`${REPO_MOVES_PREFIX}${scopeKey || 'default'}`, [...mappings], storage);
}

export function applyRepoMoveMapping(
  root: string,
  mappings: readonly RepoMoveMapping[],
): string {
  const norm = root.replace(/\/+$/, '');
  const hit = mappings.find((m) => m.old_root.replace(/\/+$/, '') === norm);
  return hit ? hit.new_root.replace(/\/+$/, '') : root;
}

// ---------------------------------------------------------------------------
// OT-18.17: Ownership rules & repository maintainer fallback config
// ---------------------------------------------------------------------------

const OWNERSHIP_PREFIX = 'otto.security.ownership.v1:';

export function loadOwnershipConfig(
  scopeKey = 'default',
  storage?: StorageLike,
): PersistedOwnershipConfig {
  const fallback: PersistedOwnershipConfig = {
    repository_maintainer: 'repository-maintainer',
    rules: [],
  };
  const data = readJson<unknown>(`${OWNERSHIP_PREFIX}${scopeKey || 'default'}`, fallback, storage);
  if (!data || typeof data !== 'object' || Array.isArray(data)) return fallback;
  const rec = data as Partial<PersistedOwnershipConfig>;
  return {
    repository_maintainer:
      typeof rec.repository_maintainer === 'string' && rec.repository_maintainer.trim()
        ? rec.repository_maintainer.trim()
        : fallback.repository_maintainer,
    rules: Array.isArray(rec.rules) ? rec.rules : [],
  };
}

export function saveOwnershipConfig(
  scopeKey: string,
  config: PersistedOwnershipConfig,
  storage?: StorageLike,
): void {
  writeJson(`${OWNERSHIP_PREFIX}${scopeKey || 'default'}`, config, storage);
}

// ---------------------------------------------------------------------------
// OT-18.13: Inherited parent package license decisions
// ---------------------------------------------------------------------------

const LICENSE_PREFIX = 'otto.security.licenses.v1:';

export function loadLicenseDecisions(
  scopeKey = 'default',
  storage?: StorageLike,
): PackageLicenseDecision[] {
  const data = readJson<unknown>(`${LICENSE_PREFIX}${scopeKey || 'default'}`, [], storage);
  return Array.isArray(data) ? (data as PackageLicenseDecision[]) : [];
}

export function saveLicenseDecisions(
  scopeKey: string,
  decisions: readonly PackageLicenseDecision[],
  storage?: StorageLike,
): void {
  writeJson(`${LICENSE_PREFIX}${scopeKey || 'default'}`, [...decisions], storage);
}

// ---------------------------------------------------------------------------
// OT-18.05 / OT-18.07 / OT-18.18: Waivers, configured suppressions, lifecycles
// ---------------------------------------------------------------------------

const WAIVERS_PREFIX = 'otto.security.waivers.v1:';
const SUPPRESSIONS_PREFIX = 'otto.security.suppressions.v1:';
const LIFECYCLES_PREFIX = 'otto.security.lifecycles.v1:';

export function loadConfiguredWaivers(
  scopeKey = 'default',
  storage?: StorageLike,
): WaiverDescriptor[] {
  const data = readJson<unknown>(`${WAIVERS_PREFIX}${scopeKey || 'default'}`, [], storage);
  return Array.isArray(data) ? (data as WaiverDescriptor[]) : [];
}

export function saveConfiguredWaivers(
  scopeKey: string,
  waivers: readonly WaiverDescriptor[],
  storage?: StorageLike,
): void {
  writeJson(`${WAIVERS_PREFIX}${scopeKey || 'default'}`, [...waivers], storage);
}

export function loadConfiguredSuppressions(
  scopeKey = 'default',
  storage?: StorageLike,
): ConfiguredSuppression[] {
  const data = readJson<unknown>(`${SUPPRESSIONS_PREFIX}${scopeKey || 'default'}`, [], storage);
  return Array.isArray(data) ? (data as ConfiguredSuppression[]) : [];
}

export function saveConfiguredSuppressions(
  scopeKey: string,
  suppressions: readonly ConfiguredSuppression[],
  storage?: StorageLike,
): void {
  writeJson(`${SUPPRESSIONS_PREFIX}${scopeKey || 'default'}`, [...suppressions], storage);
}

export function loadLifecycleEvents(
  reportId: string,
  storage?: StorageLike,
): FindingLifecycleInput[] {
  if (!reportId) return [];
  const data = readJson<unknown>(`${LIFECYCLES_PREFIX}${reportId}`, [], storage);
  return Array.isArray(data) ? (data as FindingLifecycleInput[]) : [];
}

export function saveLifecycleEvents(
  reportId: string,
  events: readonly FindingLifecycleInput[],
  storage?: StorageLike,
): void {
  if (!reportId) return;
  writeJson(`${LIFECYCLES_PREFIX}${reportId}`, [...events], storage);
}

/**
 * Record or update a single finding's timestamped lifecycle event (e.g.
 * confirmed_at, verified_resolved_at, resolution_verified) and persist it
 * immediately (OT-18.18).
 */
export function recordLifecycleEvent(
  reportId: string,
  event: FindingLifecycleInput,
  storage?: StorageLike,
): FindingLifecycleInput[] {
  if (!reportId) return [];
  const existing = loadLifecycleEvents(reportId, storage);
  const next = [
    ...existing.filter((e) => e.finding_fingerprint !== event.finding_fingerprint),
    event,
  ];
  saveLifecycleEvents(reportId, next, storage);
  return next;
}

// ---------------------------------------------------------------------------
// OT-18.09 / OT-18.10 / OT-18.12: Persisted workspace definitions
// ---------------------------------------------------------------------------

const WORKSPACES_PREFIX = 'otto.security.workspaces.v1:';

export function loadWorkspaceDefinitions(
  scopeKey = 'default',
  storage?: StorageLike,
): WorkspaceDefinition[] {
  const data = readJson<unknown>(`${WORKSPACES_PREFIX}${scopeKey || 'default'}`, [], storage);
  return Array.isArray(data) ? (data as WorkspaceDefinition[]) : [];
}

export function saveWorkspaceDefinitions(
  scopeKey: string,
  workspaces: readonly WorkspaceDefinition[],
  storage?: StorageLike,
): void {
  writeJson(`${WORKSPACES_PREFIX}${scopeKey || 'default'}`, [...workspaces], storage);
}

// ---------------------------------------------------------------------------
// OT-18.06: Owner-routed expiry notification inbox & closed-report tracking
// ---------------------------------------------------------------------------

export interface OwnerNotificationRecord {
  id: string;
  recipient: string;
  viewer: string | null;
  channel: 'owner_inbox' | 'viewer_toast';
  delivered_at: string;
  report_id: string;
  finding_fingerprint: string;
  rule: string;
  expires_at: string;
  urgency: ExpiryUrgency;
  message: string;
  acknowledged: boolean;
}

const OWNER_INBOX_PREFIX = 'otto.security.owner_notifications.v1:';
const TRACKED_EXPIRY_PREFIX = 'otto.security.tracked_expiry_scans.v1:';

function normIdentityKey(identity: string): string {
  return identity.trim().toLowerCase().replace(/^@/, '');
}

export function loadOwnerNotifications(
  recipient: string,
  storage?: StorageLike,
): OwnerNotificationRecord[] {
  const key = normIdentityKey(recipient);
  if (!key) return [];
  const data = readJson<unknown>(`${OWNER_INBOX_PREFIX}${key}`, [], storage);
  return Array.isArray(data) ? (data as OwnerNotificationRecord[]) : [];
}

export function enqueueOwnerNotification(
  record: OwnerNotificationRecord,
  storage?: StorageLike,
): OwnerNotificationRecord[] {
  const key = normIdentityKey(record.recipient);
  if (!key) return [];
  const existing = loadOwnerNotifications(record.recipient, storage);
  if (existing.some((r) => r.id === record.id)) return existing;
  const next = [...existing, record];
  writeJson(`${OWNER_INBOX_PREFIX}${key}`, next, storage);
  return next;
}

export function acknowledgeOwnerNotification(
  recipient: string,
  id: string,
  storage?: StorageLike,
): void {
  const key = normIdentityKey(recipient);
  if (!key) return;
  const next = loadOwnerNotifications(recipient, storage).map((r) =>
    r.id === id ? { ...r, acknowledged: true } : r,
  );
  writeJson(`${OWNER_INBOX_PREFIX}${key}`, next, storage);
}

export function loadTrackedExpiryScans(
  scopeKey = 'default',
  storage?: StorageLike,
): ReportScanInput[] {
  const data = readJson<unknown>(`${TRACKED_EXPIRY_PREFIX}${scopeKey || 'default'}`, [], storage);
  return Array.isArray(data) ? (data as ReportScanInput[]) : [];
}

export function saveTrackedExpiryScan(
  scopeKey: string,
  scan: ReportScanInput,
  storage?: StorageLike,
): void {
  if (!scan.scan?.id) return;
  const expiringFindings = scan.findings.filter((f) =>
    (f.suppressions ?? []).some((s) => Boolean(s.expires_at)),
  );
  const existing = loadTrackedExpiryScans(scopeKey, storage).filter(
    (s) => s.scan.id !== scan.scan.id,
  );
  if (expiringFindings.length === 0) {
    writeJson(`${TRACKED_EXPIRY_PREFIX}${scopeKey || 'default'}`, existing, storage);
    return;
  }
  const compact: ReportScanInput = {
    ...scan,
    findings: expiringFindings,
  };
  writeJson(
    `${TRACKED_EXPIRY_PREFIX}${scopeKey || 'default'}`,
    [compact, ...existing].slice(0, 10),
    storage,
  );
}
