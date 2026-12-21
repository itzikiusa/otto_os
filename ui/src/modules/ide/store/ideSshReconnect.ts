// Authenticated SSH reconnect & host-key verification coordinator (OT-16.26).
// Strict separation of concerns:
//   - Configured fingerprint (`conn.params.host_key_fingerprint`, etc.) is ONLY a
//     pre-disconnect expected pin — NEVER seeded as the observed server handshake key.
//   - Observed fingerprint MUST come from a live authenticated reconnect probe bound
//     to THIS session (`POST /connections/{id}/test` or an injected verified probe).
//   - Missing observed identity or config-vs-handshake mismatch hard-blocks remote writes.

import { api } from '../../../lib/api/client';
import type { TestConnectionResp } from '../../../lib/api/types';
import { normalizeHostKeyFingerprint, type RemoteRecoveryPlan } from './ideRemoteRecovery';
import type { RemoteRecoveryIdeHost } from './ideRemoteRecoveryState.svelte';

export interface SshProbeResponse extends Partial<TestConnectionResp> {
  host_key_fingerprint?: string | null;
  observed_host_key_fingerprint?: string | null;
  server_fingerprint?: string | null;
  fingerprint?: string | null;
}

export interface SshHostKeyProbeResult {
  authenticated: boolean;
  observedFingerprint: string | null;
}

export interface SshReconnectIdeHost extends RemoteRecoveryIdeHost {
  setSshTarget(connectionId: string, root: string, connectionName?: string | null): Promise<boolean>;
}

export interface SshReconnectRecoveryController {
  pinnedFingerprintFor(connectionId: string | null | undefined): string;
  registerHostFingerprint(
    connectionId: string | null | undefined,
    fingerprint: string | null | undefined,
    hostEndpoint?: string | null,
  ): void;
  recordHostVerification(
    connectionId: string | null | undefined,
    expectedFingerprint: string | null | undefined,
    observedFingerprint: string | null | undefined,
  ): { ok: boolean; blocked: boolean };
  beginReconnect?(connectionId: string | null | undefined): void;
  endReconnect?(connectionId: string | null | undefined): void;
  isConnectionDisconnected(connectionId: string | null | undefined): boolean;
  hasDraftsForConnection(connectionId: string | null | undefined): boolean;
  invalidateTargetSession(nextTarget?: { kind: 'local' | 'ssh'; connection_id?: string | null; root: string } | null): void;
  reconcileOnReconnect(
    host: RemoteRecoveryIdeHost,
    observedHostKeyFingerprint: string | null | undefined,
    fetchRemoteFile?: (remotePath: string) => Promise<{ content: string; sha256: string }>,
  ): Promise<RemoteRecoveryPlan[]>;
}

export interface SshConnectionDescriptor {
  id: string;
  name: string;
  params?: Record<string, unknown> | null;
}

const FINGERPRINT_PATTERN = /\b(SHA256:[A-Za-z0-9+/=]{16,}|MD5:(?:[0-9a-fA-F]{2}:){15}[0-9a-fA-F]{2})\b/;

/** Read a saved/configured expected host-key pin (NEVER treated as an observed handshake key). */
export function readConfiguredHostKeyPin(params?: Record<string, unknown> | null): string | null {
  if (!params) return null;
  const raw = typeof params.host_key_fingerprint === 'string'
    ? params.host_key_fingerprint
    : typeof params.fingerprint === 'string'
      ? params.fingerprint
      : typeof params.hostKeyFingerprint === 'string'
        ? params.hostKeyFingerprint
        : null;
  const norm = normalizeHostKeyFingerprint(raw);
  return norm || null;
}

/**
 * Extract the live observed server host-key fingerprint strictly from an
 * authenticated (`ok === true`) session-bound probe response. Never scans error
 * text, never trusts unauthenticated responses, and never falls back to config.
 */
export function extractObservedFingerprintFromProbe(
  resp: SshProbeResponse | null | undefined,
): SshHostKeyProbeResult {
  if (!resp || resp.ok !== true) {
    return { authenticated: false, observedFingerprint: null };
  }
  const explicit =
    (typeof resp.observed_host_key_fingerprint === 'string' && resp.observed_host_key_fingerprint)
    || (typeof resp.host_key_fingerprint === 'string' && resp.host_key_fingerprint)
    || (typeof resp.server_fingerprint === 'string' && resp.server_fingerprint)
    || (typeof resp.fingerprint === 'string' && resp.fingerprint)
    || null;
  const fromField = normalizeHostKeyFingerprint(explicit);
  if (fromField) {
    return { authenticated: true, observedFingerprint: fromField };
  }
  const match = FINGERPRINT_PATTERN.exec(resp.message ?? '');
  const fromText = match ? normalizeHostKeyFingerprint(match[1]) : '';
  return {
    authenticated: true,
    observedFingerprint: fromText || null,
  };
}

/** Run a live host-verification probe against the daemon for `connectionId`. */
export async function probeSshObservedHostKey(
  connectionId: string,
  postProbe?: (path: string, body: Record<string, unknown>) => Promise<SshProbeResponse>,
): Promise<SshHostKeyProbeResult> {
  if (!connectionId) return { authenticated: false, observedFingerprint: null };
  try {
    const poster = postProbe ?? ((path: string, body: Record<string, unknown>) => api.post<SshProbeResponse>(path, body));
    const resp = await poster(`/connections/${encodeURIComponent(connectionId)}/test`, {});
    return extractObservedFingerprintFromProbe(resp);
  } catch {
    return { authenticated: false, observedFingerprint: null };
  }
}

export interface ConnectAndReconcileResult {
  connected: boolean;
  plans: RemoteRecoveryPlan[];
  observedFingerprint: string | null;
  authenticated: boolean;
}

/**
 * Connect or reconnect the IDE to an SSH target and reconcile any preserved
 * unsaved drafts using ONLY the live observed handshake fingerprint compared
 * against the pre-disconnect pin (never seeding both sides from config).
 */
export async function connectAndReconcileSshTarget(opts: {
  ide: SshReconnectIdeHost;
  recovery: SshReconnectRecoveryController;
  conn: SshConnectionDescriptor;
  root: string;
  endpoint?: string | null;
  probeHostKey?: (connectionId: string) => Promise<SshHostKeyProbeResult>;
  fetchRemoteFile?: (remotePath: string) => Promise<{ content: string; sha256: string }>;
}): Promise<ConnectAndReconcileResult> {
  const { ide, recovery, conn, root, endpoint } = opts;
  const wasDisconnected = recovery.isConnectionDisconnected(conn.id);
  const hadDrafts = recovery.hasDraftsForConnection(conn.id);
  const configuredPin = readConfiguredHostKeyPin(conn.params);
  const existingPin = recovery.pinnedFingerprintFor(conn.id);

  // Arm reconnect write-block BEFORE probing or switching targets so autosave,
  // discard prompts, or conflict retries cannot issue any PUT before verification.
  recovery.beginReconnect?.(conn.id);
  try {
    // Source the observed fingerprint strictly from a live authenticated session-bound
    // probe, NEVER from saved connection configuration or failed error text.
    const probe = await (opts.probeHostKey ? opts.probeHostKey(conn.id) : probeSshObservedHostKey(conn.id));
    const observedFp = probe.authenticated
      ? (normalizeHostKeyFingerprint(probe.observedFingerprint) || null)
      : null;

    if (!wasDisconnected && !hadDrafts) {
      // Initial connect: establish the expected pin for future reconnects without
      // equating configuration with an observed handshake.
      if (configuredPin && !existingPin) {
        recovery.registerHostFingerprint(conn.id, configuredPin, endpoint);
      } else if (probe.authenticated && observedFp && !existingPin) {
        recovery.registerHostFingerprint(conn.id, observedFp, endpoint);
      }
      const expected = recovery.pinnedFingerprintFor(conn.id) || configuredPin || '';
      if (expected && (!probe.authenticated || (observedFp && expected !== observedFp))) {
        recovery.recordHostVerification(conn.id, expected, observedFp);
      }
    } else {
      // Reconnect with pending recovery: NEVER seed the observed side from config,
      // and NEVER overwrite an existing pre-disconnect pin. Only seed a missing
      // pre-disconnect pin from static config as the *expected* baseline so config A
      // vs handshake B triggers a mismatch hard-block (and missing/failed probe triggers
      // unverified hard-block).
      if (!existingPin && configuredPin) {
        recovery.registerHostFingerprint(conn.id, configuredPin, endpoint);
      }
      const expected = recovery.pinnedFingerprintFor(conn.id) || configuredPin || '';
      recovery.recordHostVerification(conn.id, expected, observedFp);
    }

    // Advance recovery generation before switching targets so any in-flight reads
    // from a previous host/root are immediately rejected as obsolete.
    recovery.invalidateTargetSession({ kind: 'ssh', connection_id: conn.id, root });

    const switched = await ide.setSshTarget(conn.id, root, conn.name);
    if (!switched) {
      return { connected: false, plans: [], observedFingerprint: observedFp, authenticated: probe.authenticated };
    }

    if (wasDisconnected || hadDrafts) {
      const plans = await recovery.reconcileOnReconnect(ide, observedFp, opts.fetchRemoteFile);
      return { connected: true, plans, observedFingerprint: observedFp, authenticated: probe.authenticated };
    }
    return { connected: true, plans: [], observedFingerprint: observedFp, authenticated: probe.authenticated };
  } finally {
    recovery.endReconnect?.(conn.id);
  }
}
