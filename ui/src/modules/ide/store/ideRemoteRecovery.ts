// Remote SSH unsaved-draft recovery & host-identity verification engine (OT-16.26).
// Pure TypeScript (no Svelte runes) so both the IDE store and `node --test` share it.
//
// Guarantees:
//   1. Continuously journals unsaved remote SSH drafts locally keyed by
//      `(connectionId, hostKeyFingerprint, remotePath)` using bounded safe JSON.
//   2. Preserves dirty local edits across SSH disconnects (`awaiting_reconnect`).
//   3. On reconnect, ALWAYS verifies SSH host-key fingerprint FIRST; any mismatch
//      or missing/unverified fingerprint HARD-BLOCKS remote writes/overwrites.
//   4. Compares all three versions (`baseText` vs `unsavedLocalText` vs current
//      remote file) via `threeWayMergeLines` and NEVER overwrites the remote file
//      automatically — remote writes require an explicit Save after verification.

import { diffLineArrays, type LineDiffOp } from '../../../lib/lineDiff.ts';
import { safeJsonParseArray, safeJsonParseObject } from '../../../lib/safeJson.ts';
import { threeWayMergeLines, type ThreeWayMergeResult } from './ideConflictMerge.ts';

export const REMOTE_DRAFT_STORAGE_KEY = 'otto.ide.remoteDrafts.v1';
export const REMOTE_BACKUP_STORAGE_KEY = 'otto.ide.remoteRecoveryBackups.v1';
export const REMOTE_FINGERPRINT_STORAGE_KEY = 'otto.ide.remoteHostFingerprints.v1';

export const MAX_REMOTE_DRAFTS = 24;
export const MAX_REMOTE_BACKUPS = 24;
export const MAX_REMOTE_DRAFT_CHARS = 160_000;
export const MAX_REMOTE_TOTAL_CHARS = 800_000;

export type RemoteDraftStatus =
  | 'editing'
  | 'awaiting_reconnect'
  | 'reconciling'
  | 'host_mismatch_blocked'
  | 'resolved';

export interface RemoteDraftSnapshot {
  version: 1;
  key: string;
  connectionId: string;
  connectionName: string;
  hostEndpoint: string;
  hostKeyFingerprint: string;
  remotePath: string;
  baseText: string;
  baseSha256: string;
  unsavedLocalText: string;
  eol: '\n' | '\r\n';
  savedAt: number;
  disconnectedAt: number | null;
  status: RemoteDraftStatus;
}

export interface RemoteDraftInput {
  connectionId: string;
  connectionName?: string | null;
  hostEndpoint?: string | null;
  hostKeyFingerprint: string;
  remotePath: string;
  baseText: string;
  baseSha256: string;
  unsavedLocalText: string;
  eol?: '\n' | '\r\n';
  savedAt?: number;
}

export interface RemoteDraftBackup {
  id: string;
  connectionId: string;
  connectionName: string;
  hostKeyFingerprint: string;
  remotePath: string;
  localDraftText: string;
  baseText: string;
  remoteTextAtAdoption: string;
  remoteSha256: string;
  createdAt: number;
}

export type HostKeyVerificationStatus = 'verified' | 'mismatch' | 'unverified';

export interface HostKeyVerificationResult {
  ok: boolean;
  status: HostKeyVerificationStatus;
  blocked: boolean;
  expected: string;
  observed: string;
  reason: string;
}

export interface RemoteReconnectFileState {
  observedHostKeyFingerprint: string | null | undefined;
  remoteContent: string;
  remoteSha256: string;
  hostEndpoint?: string | null;
}

export interface RemoteVersionDiffSummary {
  ops: LineDiffOp[];
  added: number;
  removed: number;
  changed: boolean;
}

export type RemoteRecoveryVerdict =
  | 'host_mismatch_blocked'
  | 'host_unverified_blocked'
  | 'identical'
  | 'remote_unchanged'
  | 'clean_merge'
  | 'conflict';

export interface RemoteRecoveryPlan {
  draft: RemoteDraftSnapshot;
  hostVerification: HostKeyVerificationResult;
  remoteContent: string;
  remoteSha256: string;
  remoteChangedSinceBase: boolean;
  verdict: RemoteRecoveryVerdict;
  merge: ThreeWayMergeResult;
  diffBaseVsLocal: RemoteVersionDiffSummary;
  diffBaseVsRemote: RemoteVersionDiffSummary;
  diffLocalVsRemote: RemoteVersionDiffSummary;
  canWriteRemote: boolean;
  canMergeClean: boolean;
  canAdoptRemote: boolean;
}

export type RemoteRecoveryAction =
  | 'merge_clean'
  | 'keep_resolved'
  | 'adopt_remote_with_backup'
  | 'cancel_keep_local';

export interface RemoteRecoveryResolution {
  action: RemoteRecoveryAction;
  planKey: string;
  remotePath: string;
  editorContent: string;
  nextSavedContent: string;
  nextSha256: string;
  dirty: boolean;
  /** Always false: recovery NEVER overwrites the remote file automatically. */
  remoteWritten: false;
  clearJournal: boolean;
  backup: RemoteDraftBackup | null;
}

export class RemoteHostIdentityError extends Error {
  readonly verification: HostKeyVerificationResult;
  constructor(verification: HostKeyVerificationResult) {
    super(verification.reason);
    this.name = 'RemoteHostIdentityError';
    this.verification = verification;
  }
}

export type StorageLike = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>;

function defaultStorage(): StorageLike | null {
  try {
    return globalThis.localStorage ?? null;
  } catch {
    return null;
  }
}

function normalizeLf(text: string): string {
  return text.indexOf('\r') >= 0 ? text.replace(/\r\n?/g, '\n') : text;
}

const SECRET_EXACT = new Set([
  'id_rsa', 'id_dsa', 'id_ecdsa', 'id_ed25519', '.env', '.netrc', '.pgpass',
  '.npmrc', '.pypirc', '.git-credentials', 'credentials', 'credentials.toml', 'auth.json',
]);
const SECRET_SUFFIXES = ['.pem', '.key', '.pfx', '.p12', '.keystore', '.jks'];

/** Never persist credential or private-key files into local Web Storage. */
export function isSecretRemotePath(remotePath: string): boolean {
  if (!remotePath) return true;
  const clean = remotePath.split('?')[0].replace(/\\/g, '/').replace(/\/+$/, '').toLowerCase();
  if (!clean) return true;
  const base = clean.slice(clean.lastIndexOf('/') + 1);
  if (!base || SECRET_EXACT.has(base) || base.startsWith('.env.')) return true;
  if (clean.includes('/.ssh/') || clean.includes('/.aws/') || clean.includes('/.gnupg/')) return true;
  for (let i = 0; i < SECRET_SUFFIXES.length; i++) {
    if (base.endsWith(SECRET_SUFFIXES[i])) return true;
  }
  return false;
}

/** Normalize an SSH host-key fingerprint for reliable comparison. */
export function normalizeHostKeyFingerprint(raw: string | null | undefined): string {
  if (typeof raw !== 'string') return '';
  const trimmed = raw.trim();
  if (!trimmed) return '';
  // Standard OpenSSH SHA256:<base64> — prefix case-insensitive, base64 payload case-sensitive!
  const shaMatch = /^sha256:([A-Za-z0-9+/=]{16,128})$/i.exec(trimmed);
  if (shaMatch) return `SHA256:${shaMatch[1].replace(/=+$/, '')}`;
  // MD5:aa:bb:... or colon-delimited hex fingerprint — hex is case-insensitive.
  const md5Match = /^(?:md5:)?([0-9a-f]{2}(?::[0-9a-f]{2}){15,31})$/i.exec(trimmed);
  if (md5Match) return `MD5:${md5Match[1].toLowerCase()}`;
  // Reject whitespace/control chars or suspiciously short tokens.
  if (/\s/.test(trimmed) || trimmed.length < 16) return '';
  return trimmed;
}

/**
 * Verify the reconnected SSH host's identity BEFORE allowing any comparison merge
 * or remote write. A mismatch or missing/unverified fingerprint HARD-BLOCKS writes.
 */
export function verifyHostKeyIdentity(
  expectedFingerprint: string | null | undefined,
  observedFingerprint: string | null | undefined,
): HostKeyVerificationResult {
  const expected = normalizeHostKeyFingerprint(expectedFingerprint);
  const observed = normalizeHostKeyFingerprint(observedFingerprint);
  if (!expected || !observed) {
    return {
      ok: false,
      status: 'unverified',
      blocked: true,
      expected,
      observed,
      reason: !expected
        ? 'No pinned SSH host-key fingerprint was recorded before disconnect. Remote writes are blocked until host identity is verified.'
        : 'Reconnected SSH server did not provide a verifiable host-key fingerprint. Remote writes are blocked.',
    };
  }
  if (expected !== observed) {
    return {
      ok: false,
      status: 'mismatch',
      blocked: true,
      expected,
      observed,
      reason: `SSH host identity mismatch! Expected ${expected}, observed ${observed}. Remote writes are hard-blocked to protect against host spoofing or accidental overwrite.`,
    };
  }
  return {
    ok: true,
    status: 'verified',
    blocked: false,
    expected,
    observed,
    reason: `SSH host identity verified (${observed}).`,
  };
}

/** Throw `RemoteHostIdentityError` if a remote write is attempted without verified host identity. */
export function assertHostVerifiedForRemoteWrite(
  verification: HostKeyVerificationResult,
): void {
  if (!verification.ok || verification.blocked) {
    throw new RemoteHostIdentityError(verification);
  }
}

/** Deterministic local journal key scoped by `(connectionId, hostKeyFingerprint, remotePath)`. */
export function remoteDraftKey(
  connectionId: string,
  hostKeyFingerprint: string,
  remotePath: string,
): string {
  const fp = normalizeHostKeyFingerprint(hostKeyFingerprint) || 'unpinned';
  const cleanPath = remotePath.replace(/\\/g, '/').replace(/\/+$/, '') || '/';
  return `${connectionId}::${fp}::${cleanPath}`;
}

/** Detect SSH transport disconnects vs ordinary HTTP application/conflict errors. */
export function isSshDisconnectError(err: unknown, status?: number | null): boolean {
  if (status === 409 || status === 401 || status === 403 || status === 404) return false;
  if (status === 502 || status === 503 || status === 504 || status === 0) return true;
  const msg = err instanceof Error ? err.message : typeof err === 'string' ? err : '';
  if (!msg) return false;
  return /ssh|disconnect|connection reset|broken pipe|closed by remote|timed?\s*out|unreachable|econnreset|econnrefused|ehostunreach|network|load failed|fetch\s+failed|failed\s+to\s+fetch/i.test(msg);
}

function summarizeDiff(oldText: string, newText: string): RemoteVersionDiffSummary {
  const oldLines = oldText ? oldText.split('\n') : [];
  const newLines = newText ? newText.split('\n') : [];
  const ops = diffLineArrays(oldLines, newLines);
  let added = 0;
  let removed = 0;
  for (let i = 0; i < ops.length; i++) {
    if (ops[i].op === 'insert') added++;
    else if (ops[i].op === 'delete') removed++;
  }
  return { ops, added, removed, changed: added > 0 || removed > 0 };
}

/**
 * Build a complete reconnect recovery plan:
 *  1. Verify SSH host identity FIRST.
 *  2. Compare all three versions (`Base` vs `Unsaved local draft` vs `Current remote file`)
 *     using `threeWayMergeLines`.
 *  3. Never mutate or overwrite the remote file.
 */
export function buildRemoteRecoveryPlan(
  draft: RemoteDraftSnapshot,
  reconnect: RemoteReconnectFileState,
): RemoteRecoveryPlan {
  const hostVerification = verifyHostKeyIdentity(
    draft.hostKeyFingerprint,
    reconnect.observedHostKeyFingerprint,
  );
  const normBase = normalizeLf(draft.baseText);
  const normLocal = normalizeLf(draft.unsavedLocalText);
  const normRemote = normalizeLf(reconnect.remoteContent);

  const merge = threeWayMergeLines(normBase, normLocal, normRemote, 'Current remote file');
  const remoteChangedSinceBase =
    draft.baseSha256 && reconnect.remoteSha256
      ? draft.baseSha256 !== reconnect.remoteSha256 || normRemote !== normBase
      : normRemote !== normBase;

  const diffBaseVsLocal = summarizeDiff(normBase, normLocal);
  const diffBaseVsRemote = summarizeDiff(normBase, normRemote);
  const diffLocalVsRemote = summarizeDiff(normLocal, normRemote);

  let verdict: RemoteRecoveryVerdict;
  if (!hostVerification.ok) {
    verdict = hostVerification.status === 'mismatch'
      ? 'host_mismatch_blocked'
      : 'host_unverified_blocked';
  } else if (normRemote === normLocal) {
    verdict = 'identical';
  } else if (!remoteChangedSinceBase) {
    verdict = 'remote_unchanged';
  } else if (merge.kind === 'clean') {
    verdict = 'clean_merge';
  } else {
    verdict = 'conflict';
  }

  return {
    draft: {
      ...draft,
      hostEndpoint: reconnect.hostEndpoint || draft.hostEndpoint,
      status: hostVerification.ok ? 'reconciling' : 'host_mismatch_blocked',
    },
    hostVerification,
    remoteContent: normRemote,
    remoteSha256: reconnect.remoteSha256,
    remoteChangedSinceBase,
    verdict,
    merge,
    diffBaseVsLocal,
    diffBaseVsRemote,
    diffLocalVsRemote,
    canWriteRemote: hostVerification.ok,
    canMergeClean: hostVerification.ok && merge.kind === 'clean',
    canAdoptRemote: hostVerification.ok,
  };
}

function readDraftMap(storage?: StorageLike | null): Record<string, RemoteDraftSnapshot> {
  const store = storage ?? defaultStorage();
  if (!store) return {};
  try {
    const raw = store.getItem(REMOTE_DRAFT_STORAGE_KEY);
    if (!raw) return {};
    const parsed = safeJsonParseObject<Record<string, unknown>>(raw, {});
    const valid: Record<string, RemoteDraftSnapshot> = {};
    for (const [k, v] of Object.entries(parsed)) {
      if (!v || typeof v !== 'object' || Array.isArray(v)) continue;
      const rec = v as Partial<RemoteDraftSnapshot>;
      if (
        rec.version === 1 &&
        typeof rec.connectionId === 'string' &&
        typeof rec.remotePath === 'string' &&
        typeof rec.baseText === 'string' &&
        typeof rec.unsavedLocalText === 'string'
      ) {
        valid[k] = {
          version: 1,
          key: typeof rec.key === 'string' ? rec.key : k,
          connectionId: rec.connectionId,
          connectionName: typeof rec.connectionName === 'string' ? rec.connectionName : rec.connectionId,
          hostEndpoint: typeof rec.hostEndpoint === 'string' ? rec.hostEndpoint : '',
          hostKeyFingerprint: typeof rec.hostKeyFingerprint === 'string' ? rec.hostKeyFingerprint : '',
          remotePath: rec.remotePath,
          baseText: rec.baseText,
          baseSha256: typeof rec.baseSha256 === 'string' ? rec.baseSha256 : '',
          unsavedLocalText: rec.unsavedLocalText,
          eol: rec.eol === '\r\n' ? '\r\n' : '\n',
          savedAt: typeof rec.savedAt === 'number' ? rec.savedAt : 0,
          disconnectedAt: typeof rec.disconnectedAt === 'number' ? rec.disconnectedAt : null,
          status: rec.status ?? 'editing',
        };
      }
    }
    return valid;
  } catch {
    return {};
  }
}

function writeDraftMap(
  map: Record<string, RemoteDraftSnapshot>,
  storage?: StorageLike | null,
): void {
  const store = storage ?? defaultStorage();
  if (!store) return;
  const entries = Object.entries(map)
    .sort((a, b) => (b[1].savedAt ?? 0) - (a[1].savedAt ?? 0))
    .slice(0, MAX_REMOTE_DRAFTS);
  const bounded: Record<string, RemoteDraftSnapshot> = {};
  let totalChars = 0;
  for (let i = 0; i < entries.length; i++) {
    const [k, v] = entries[i];
    const size = v.baseText.length + v.unsavedLocalText.length + 256;
    if (totalChars > 0 && totalChars + size > MAX_REMOTE_TOTAL_CHARS) break;
    totalChars += size;
    bounded[k] = v;
  }
  try {
    store.setItem(REMOTE_DRAFT_STORAGE_KEY, JSON.stringify(bounded));
  } catch {
    /* storage quota exceeded */
  }
}

export function readRemoteBackups(storage?: StorageLike | null): RemoteDraftBackup[] {
  const store = storage ?? defaultStorage();
  if (!store) return [];
  try {
    const raw = store.getItem(REMOTE_BACKUP_STORAGE_KEY);
    if (!raw) return [];
    const list = safeJsonParseArray<unknown>(raw, []);
    return list.filter((item): item is RemoteDraftBackup => {
      if (!item || typeof item !== 'object' || Array.isArray(item)) return false;
      const b = item as Partial<RemoteDraftBackup>;
      return (
        typeof b.id === 'string' &&
        typeof b.connectionId === 'string' &&
        typeof b.remotePath === 'string' &&
        typeof b.localDraftText === 'string'
      );
    });
  } catch {
    return [];
  }
}

export function saveRemoteDraftBackup(
  plan: RemoteRecoveryPlan,
  storage?: StorageLike | null,
  now = Date.now(),
): RemoteDraftBackup {
  const backup: RemoteDraftBackup = {
    id: `bak:${plan.draft.connectionId}:${now}:${Math.abs(plan.draft.unsavedLocalText.length)}`,
    connectionId: plan.draft.connectionId,
    connectionName: plan.draft.connectionName,
    hostKeyFingerprint: plan.draft.hostKeyFingerprint,
    remotePath: plan.draft.remotePath,
    localDraftText: plan.draft.unsavedLocalText,
    baseText: plan.draft.baseText,
    remoteTextAtAdoption: plan.remoteContent,
    remoteSha256: plan.remoteSha256,
    createdAt: now,
  };
  const store = storage ?? defaultStorage();
  if (store && !isSecretRemotePath(plan.draft.remotePath)) {
    const existing = readRemoteBackups(store);
    const next = [backup, ...existing].slice(0, MAX_REMOTE_BACKUPS);
    try {
      store.setItem(REMOTE_BACKUP_STORAGE_KEY, JSON.stringify(next));
    } catch {
      /* ignore quota */
    }
  }
  return backup;
}

/**
 * Journal an unsaved remote SSH draft snapshot locally.
 * Clean edits (`unsavedLocalText === baseText`) remove any stale journal entry.
 */
export function recordRemoteDraftSnapshot(
  input: RemoteDraftInput,
  storage?: StorageLike | null,
): RemoteDraftSnapshot | null {
  if (!input.connectionId || !input.remotePath || isSecretRemotePath(input.remotePath)) return null;
  const normBase = normalizeLf(input.baseText);
  const normLocal = normalizeLf(input.unsavedLocalText);
  const fp = normalizeHostKeyFingerprint(input.hostKeyFingerprint);
  const key = remoteDraftKey(input.connectionId, fp, input.remotePath);
  const map = readDraftMap(storage);

  if (
    normLocal === normBase ||
    normBase.length > MAX_REMOTE_DRAFT_CHARS ||
    normLocal.length > MAX_REMOTE_DRAFT_CHARS
  ) {
    if (key in map) {
      delete map[key];
      writeDraftMap(map, storage);
    }
    return null;
  }

  const prev = map[key];
  const snapshot: RemoteDraftSnapshot = {
    version: 1,
    key,
    connectionId: input.connectionId,
    connectionName: input.connectionName?.trim() || input.connectionId,
    hostEndpoint: input.hostEndpoint?.trim() || prev?.hostEndpoint || '',
    hostKeyFingerprint: fp,
    remotePath: input.remotePath.replace(/\\/g, '/').replace(/\/+$/, '') || '/',
    baseText: normBase,
    baseSha256: input.baseSha256,
    unsavedLocalText: normLocal,
    eol: input.eol === '\r\n' ? '\r\n' : '\n',
    savedAt: input.savedAt ?? Date.now(),
    disconnectedAt: prev?.disconnectedAt ?? null,
    status: prev?.status === 'awaiting_reconnect' ? 'awaiting_reconnect' : 'editing',
  };
  map[key] = snapshot;
  writeDraftMap(map, storage);
  return snapshot;
}

export function listRemoteDraftsForConnection(
  connectionId: string,
  storage?: StorageLike | null,
): RemoteDraftSnapshot[] {
  if (!connectionId) return [];
  const map = readDraftMap(storage);
  return Object.values(map)
    .filter((d) => d.connectionId === connectionId)
    .sort((a, b) => b.savedAt - a.savedAt);
}

export function listAllRemoteDrafts(storage?: StorageLike | null): RemoteDraftSnapshot[] {
  return Object.values(readDraftMap(storage)).sort((a, b) => b.savedAt - a.savedAt);
}

export function removeRemoteDraftSnapshot(
  key: string,
  storage?: StorageLike | null,
): void {
  const map = readDraftMap(storage);
  if (key in map) {
    delete map[key];
    writeDraftMap(map, storage);
  }
}

/**
 * Mark all dirty remote drafts for `connectionId` as awaiting reconnect recovery.
 * Preserves every unsaved byte safely in local storage.
 */
export function markRemoteConnectionDisconnected(
  connectionId: string,
  now = Date.now(),
  storage?: StorageLike | null,
): RemoteDraftSnapshot[] {
  if (!connectionId) return [];
  const map = readDraftMap(storage);
  const affected: RemoteDraftSnapshot[] = [];
  for (const [k, snap] of Object.entries(map)) {
    if (snap.connectionId !== connectionId) continue;
    const updated: RemoteDraftSnapshot = {
      ...snap,
      disconnectedAt: snap.disconnectedAt ?? now,
      status: 'awaiting_reconnect',
    };
    map[k] = updated;
    affected.push(updated);
  }
  if (affected.length > 0) writeDraftMap(map, storage);
  return affected;
}

/**
 * Resolve a recovery plan with an explicit user choice.
 * - Throws `RemoteHostIdentityError` for any remote-facing action if host verification failed.
 * - NEVER writes to the remote host automatically (`remoteWritten` is always `false`).
 */
export function resolveRemoteRecoveryPlan(
  plan: RemoteRecoveryPlan,
  action: RemoteRecoveryAction,
  opts: { resolvedText?: string; storage?: StorageLike | null; now?: number } = {},
): RemoteRecoveryResolution {
  if (action === 'cancel_keep_local') {
    return {
      action,
      planKey: plan.draft.key,
      remotePath: plan.draft.remotePath,
      editorContent: plan.draft.unsavedLocalText,
      nextSavedContent: plan.draft.baseText,
      nextSha256: plan.draft.baseSha256,
      dirty: true,
      remoteWritten: false,
      clearJournal: false,
      backup: null,
    };
  }

  // Host identity MUST be verified before merging, rebasing, or adopting remote content.
  assertHostVerifiedForRemoteWrite(plan.hostVerification);

  if (action === 'merge_clean') {
    if (plan.merge.kind !== 'clean') {
      throw new Error('Cannot auto-merge overlapping conflicts; resolve manually and choose Keep resolved buffer.');
    }
    const merged = plan.merge.mergedText;
    // Update local journal base to the reconnected remote version while keeping local dirty state safe.
    recordRemoteDraftSnapshot(
      {
        connectionId: plan.draft.connectionId,
        connectionName: plan.draft.connectionName,
        hostEndpoint: plan.draft.hostEndpoint,
        hostKeyFingerprint: plan.hostVerification.observed,
        remotePath: plan.draft.remotePath,
        baseText: plan.remoteContent,
        baseSha256: plan.remoteSha256,
        unsavedLocalText: merged,
        eol: plan.draft.eol,
        savedAt: opts.now ?? Date.now(),
      },
      opts.storage,
    );
    return {
      action,
      planKey: plan.draft.key,
      remotePath: plan.draft.remotePath,
      editorContent: merged,
      nextSavedContent: plan.remoteContent,
      nextSha256: plan.remoteSha256,
      dirty: merged !== plan.remoteContent,
      remoteWritten: false,
      clearJournal: merged === plan.remoteContent,
      backup: null,
    };
  }

  if (action === 'keep_resolved') {
    const resolved = normalizeLf(opts.resolvedText ?? plan.merge.mergedText);
    recordRemoteDraftSnapshot(
      {
        connectionId: plan.draft.connectionId,
        connectionName: plan.draft.connectionName,
        hostEndpoint: plan.draft.hostEndpoint,
        hostKeyFingerprint: plan.hostVerification.observed,
        remotePath: plan.draft.remotePath,
        baseText: plan.remoteContent,
        baseSha256: plan.remoteSha256,
        unsavedLocalText: resolved,
        eol: plan.draft.eol,
        savedAt: opts.now ?? Date.now(),
      },
      opts.storage,
    );
    return {
      action,
      planKey: plan.draft.key,
      remotePath: plan.draft.remotePath,
      editorContent: resolved,
      nextSavedContent: plan.remoteContent,
      nextSha256: plan.remoteSha256,
      dirty: resolved !== plan.remoteContent,
      remoteWritten: false,
      clearJournal: resolved === plan.remoteContent,
      backup: null,
    };
  }

  // `adopt_remote_with_backup`: keep a safe local backup of the user's unsaved draft first!
  const backup = saveRemoteDraftBackup(plan, opts.storage, opts.now ?? Date.now());
  removeRemoteDraftSnapshot(plan.draft.key, opts.storage);
  return {
    action: 'adopt_remote_with_backup',
    planKey: plan.draft.key,
    remotePath: plan.draft.remotePath,
    editorContent: plan.remoteContent,
    nextSavedContent: plan.remoteContent,
    nextSha256: plan.remoteSha256,
    dirty: false,
    remoteWritten: false,
    clearJournal: true,
    backup,
  };
}

/** Read & write pinned host fingerprints per SSH connection ID using safe JSON parsing. */
export function readPinnedHostFingerprints(storage?: StorageLike | null): Record<string, string> {
  const store = storage ?? defaultStorage();
  if (!store) return {};
  try {
    const raw = store.getItem(REMOTE_FINGERPRINT_STORAGE_KEY);
    if (!raw) return {};
    const parsed = safeJsonParseObject<Record<string, unknown>>(raw, {});
    const out: Record<string, string> = {};
    for (const [k, v] of Object.entries(parsed)) {
      if (typeof v === 'string') {
        const norm = normalizeHostKeyFingerprint(v);
        if (norm) out[k] = norm;
      }
    }
    return out;
  } catch {
    return {};
  }
}

export function pinHostFingerprint(
  connectionId: string,
  fingerprint: string,
  storage?: StorageLike | null,
): string | null {
  if (!connectionId) return null;
  const norm = normalizeHostKeyFingerprint(fingerprint);
  if (!norm) return null;
  const store = storage ?? defaultStorage();
  const map = readPinnedHostFingerprints(store);
  map[connectionId] = norm;
  if (store) {
    try {
      store.setItem(REMOTE_FINGERPRINT_STORAGE_KEY, JSON.stringify(map));
    } catch {
      /* ignore quota */
    }
  }
  return norm;
}
