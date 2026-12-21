import { bindRemoteTransport } from './remoteTransportBinding.ts';
import { safeJsonParseArray, safeJsonParseObject } from './safeJson.ts';
// Browser bookmarks and pinned desktop destinations share one list. Never
// persist credentials, deep links or a change to the launching API base.
import type { PhoneAccessStatus } from './api/types';

type RemoteAddress = { origin: string; error: '' } | { origin: null; error: string };

export function parseRemote(value: string, currentOrigin: string): RemoteAddress {
  const raw = value.trim();
  const invalid = { origin: null, error: 'Enter just the HTTPS address, such as https://studio.example.com.' };
  // Check the original characters before URL resolves dot segments, drops
  // whitespace or normalizes an empty userinfo, query or fragment.
  if (!/^https:\/\/(?:[a-z0-9.-]+|\[[a-f0-9:.]+\])(?::\d{1,5})?\/?$/i.test(raw)) return invalid;
  let target: URL;
  try {
    target = new URL(raw);
  } catch {
    return invalid;
  }
  const host = target.hostname;
  if (target.port === '0' || host.length > 253) return invalid;
  if (!host.startsWith('[') && host.split('.').some((s) => !s || s.length > 63 || s.startsWith('-') || s.endsWith('-'))) {
    return invalid;
  }
  if (target.origin === currentOrigin) {
    return { origin: null, error: 'This Otto is already open. Enter the other computer’s address.' };
  }
  if (host === 'localhost' || host.endsWith('.localhost') || /^(?:127|0)\./.test(host) ||
      host === '[::1]' || host === '[::]' || host.startsWith('[::ffff:')) {
    return { origin: null, error: 'Use the remote computer’s network address.' };
  }
  return { origin: target.origin, error: '' };
}

export function remoteFingerprint(input: unknown): string | null {
  if (typeof input !== 'string') return null;
  const value = input.trim();
  if (!/^(?:[a-f0-9]{64}|(?:[a-f0-9]{2}:){31}[a-f0-9]{2})$/i.test(value)) return null;
  return value.replaceAll(':', '').toLowerCase();
}

/** Legacy string entries open in a browser. Store a paired address and pin
 * atomically so a failed write never leaves behind an unpinned bookmark. */
export type SavedComputer = { origin: string; fingerprint: string | null; profile?: string };

export function remoteComputerKey(daemon: string, user: string): string {
  return `otto.remoteComputers:${daemon}:${user}`;
}

// Only a random UUID identifying an isolated WebKit data store. Older pairs
// and malformed profile IDs still open privately using the existing pin.
function profileId(value: unknown): string | undefined {
  return typeof value === 'string' && /^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/.test(value)
    ? value : undefined;
}

export function savedComputers(raw: string | null, currentOrigin: string): SavedComputer[] {
  if (!raw) return [];
  try {
    const entries: unknown = safeJsonParseArray<unknown>(raw, []);
    if (!Array.isArray(entries)) return [];
    const valid = new Map<string, SavedComputer>();
    for (const entry of entries) {
      const bookmark = typeof entry === 'string';
      const address = bookmark ? entry : entry?.origin;
      if (typeof address !== 'string') continue;
      const { origin } = parseRemote(address, currentOrigin);
      if (!origin) continue;
      const fingerprint = bookmark ? null : remoteFingerprint(entry.fingerprint);
      const profile = bookmark ? undefined : profileId(entry.profile);
      // Distinguish an explicit Serve profile from a malformed pinned record.
      // An existing pin always wins over a profile or browser bookmark.
      const serve = !bookmark && entry.serve === true && entry.fingerprint === undefined
        && profile && isTailscaleServe(origin);
      if (!bookmark && (address !== origin || (!fingerprint && !serve))) continue;
      const previous = valid.get(origin);
      if (previous?.fingerprint || (previous?.profile && bookmark)) continue;
      valid.set(origin, profile ? { origin, fingerprint, profile } : { origin, fingerprint });
    }
    // Never associate the same store with two destinations.
    const seen = new Map<string, SavedComputer>();
    for (const item of valid.values()) {
      if (!item.profile) continue;
      const existing = seen.get(item.profile);
      if (!existing) seen.set(item.profile, item);
      else {
        delete existing.profile;
        delete item.profile;
      }
    }
    return [...valid.values()];
  } catch {
    return [];
  }
}

export function serializeComputers(entries: SavedComputer[]): string {
  return JSON.stringify(entries.map(({ origin, fingerprint, profile }) => {
    const id = profileId(profile);
    if (fingerprint) return { origin, fingerprint, profile: id };
    return id && isTailscaleServe(origin) ? { origin, serve: true, profile: id } : origin;
  }));
}

/** These are possible addresses, not evidence of an Otto installation.
 *  Only suggest online Macs in the same MagicDNS domain. Never probe them. */
/** Only canonical Serve origins on the default HTTPS port use WebKit trust. */
export function isTailscaleServe(origin: string | null): boolean {
  return !!origin && /^https:\/\/[a-z0-9-]+\.[a-z0-9-]+\.ts\.net$/.test(origin)
    && parseRemote(origin, '').origin === origin;
}

export function tailnetMacs(status: Pick<PhoneAccessStatus, 'self_name' | 'devices'>, currentOrigin: string): string[] {
  const self = status.self_name?.toLowerCase();
  if (!self || !/^[a-z0-9-]+\.[a-z0-9-]+\.ts\.net$/.test(self)) return [];
  const suffix = self.slice(self.indexOf('.'));
  const results = new Set<string>();
  for (const device of status.devices) {
    if (!device.online || !/^(?:macos|darwin)$/i.test(device.os ?? '')) continue;
    const name = device.dns_name?.toLowerCase();
    if (!name || name === self || name.slice(name.indexOf('.')) !== suffix) continue;
    const { origin } = parseRemote('https://' + name, currentOrigin);
    if (origin) results.add(origin);
  }
  return [...results];
}

/** Offer to remove a plain subpath. Never interpret an invite, userinfo or
 * credentials as an address suggestion. Revalidate the host independently. */
export function remoteSuggestion(raw: string, current: string): string | null {
  const match = /^(https:\/\/[^/]+)\/[a-z0-9_-]+(?:\/[a-z0-9_-]+)*\/?$/i.exec(raw.trim());
  return match ? parseRemote(match[1], current).origin : null;
}

/** Confirmation and toast messages are plain text. Isolate the alias and
 * keep the full address, including its port, readable in either direction. */
export function remoteDisplayName(origin: string, label?: string): string {
  const name = label?.replace(/[\u202a-\u202e\u2066-\u2069]/g, '').trim();
  return name ? `\u2068${name}\u2069 (\u2066${origin}\u2069)` : origin;
}

// Keep labels local, per account, separate from the validated URL list so
// older clients can still open saved computers.
export function remoteLabels(raw: string | null, origins: string[]): Record<string, string> {
  try {
    const values = safeJsonParseObject<Record<string, unknown>>(raw, {});
    return Object.fromEntries(origins.flatMap((origin) => {
      const name = values?.[origin];
      return typeof name === 'string' && name.trim() ? [[origin, name.trim().slice(0, 64)]] : [];
    }));
  } catch {
    return {};
  }
}

/** Tailscale assigns IPv4 addresses from the shared 100.64.0.0/10 range.
 *  No hostname is required. A candidate still needs the host's exact pin. */
export function tailnetIPv4(ips?: readonly string[]): string | undefined {
  return ips?.find(ip => {
    const octets = ip.split('.');
    return octets.length === 4 && octets.every(n => /^(0|[1-9]\d{0,2})$/.test(n) && +n <= 255)
      && octets[0] === '100' && +octets[1] >= 64 && +octets[1] <= 127;
  });
}

export function tailnetDirect(status: Pick<PhoneAccessStatus, 'self_ips' | 'devices'>, current: string) {
  const addresses = new Map<string, string>();
  for (const d of status.devices) {
    if (!d.online || !/^(macos|darwin)$/i.test(d.os ?? '')) continue;
    const ip = tailnetIPv4(d.ips);
    if (!ip || status.self_ips?.includes(ip)) continue;
    const origin = 'https://' + ip + ':7701';
    if (origin !== current) addresses.set(origin, d.name || ip);
  }
  return Array.from(addresses, ([origin, name]) => ({ origin, name }));
}

// ---- Machine-identity action guard across reconnects (OT-36.02) -----------

export interface MachineIdentity {
  machineId: string;
  origin: string;
  fingerprint: string | null;
  label?: string;
}

export type MachineCommandKind = 'api' | 'ws';
export type MachineCommandStatus = 'queued' | 'in_flight' | 'completed' | 'aborted_mismatch' | 'cancelled';

export interface MachineCommandEnvelope<T = unknown> {
  id: string;
  kind: MachineCommandKind;
  target: MachineIdentity;
  payload: T;
  enqueuedAt: number;
  status: MachineCommandStatus;
  mismatchWarning?: string;
}

export class MachineIdentityMismatchError extends Error {
  readonly code = 'machine_identity_mismatch';
  readonly expected: MachineIdentity | null;
  readonly actual: MachineIdentity | null;
  constructor(message: string, expected: MachineIdentity | null, actual: MachineIdentity | null) {
    super(message);
    this.name = 'MachineIdentityMismatchError';
    this.expected = expected;
    this.actual = actual;
  }
}

export function shortFingerprint(fp: string | null | undefined): string | null {
  const norm = remoteFingerprint(fp);
  return norm ? `${norm.slice(0, 6)}…${norm.slice(-6)}` : null;
}

function normalizedOrigin(origin: string): string {
  return origin.trim().replace(/\/+$/, '').toLowerCase();
}

/** Canonical identity key excluding human `label` so duplicate labels stay distinct. */
export function machineIdentityKey(id: MachineIdentity): string {
  const fp = id.fingerprint ? (remoteFingerprint(id.fingerprint) ?? id.fingerprint.trim().toLowerCase()) : '';
  return `${id.machineId.trim()}|${normalizedOrigin(id.origin)}|${fp}`;
}

/** True ONLY when `machineId`, canonical `origin`, and `fingerprint` all match (never `label`). */
export function sameMachineIdentity(a: MachineIdentity | null | undefined, b: MachineIdentity | null | undefined): boolean {
  if (!a || !b) return false;
  if (a.machineId.trim() !== b.machineId.trim()) return false;
  if (normalizedOrigin(a.origin) !== normalizedOrigin(b.origin)) return false;
  const fa = a.fingerprint ? (remoteFingerprint(a.fingerprint) ?? a.fingerprint.trim().toLowerCase()) : null;
  const fb = b.fingerprint ? (remoteFingerprint(b.fingerprint) ?? b.fingerprint.trim().toLowerCase()) : null;
  return fa === fb;
}

/** Headers tagging an outgoing remote REST request with its bound machine identity. */
export function machineIdentityHeaders(target: MachineIdentity): Record<string, string> {
  const headers: Record<string, string> = {
    'X-Otto-Expected-Machine': target.machineId.trim(),
    'X-Otto-Expected-Origin': normalizedOrigin(target.origin),
  };
  const fp = target.fingerprint ? remoteFingerprint(target.fingerprint) : null;
  if (fp) headers['X-Otto-Expected-Fingerprint'] = fp;
  return headers;
}

/** Tag an outgoing WS command frame with its bound machine identity. */
export function tagWsCommand<T extends Record<string, unknown>>(
  target: MachineIdentity,
  command: T,
): T & { _target_machine: { machine_id: string; origin: string; fingerprint: string | null } } {
  return {
    ...command,
    _target_machine: {
      machine_id: target.machineId.trim(),
      origin: normalizedOrigin(target.origin),
      fingerprint: target.fingerprint ? remoteFingerprint(target.fingerprint) : null,
    },
  };
}

/** Find origins whose saved local label duplicates another saved computer's label. */
export function findDuplicateComputerLabels(
  saved: readonly SavedComputer[],
  labels: Readonly<Record<string, string>>,
): Set<string> {
  const counts = new Map<string, string[]>();
  for (const item of saved) {
    const clean = labels[item.origin]?.trim().toLowerCase();
    if (!clean) continue;
    const list = counts.get(clean) ?? [];
    list.push(item.origin);
    counts.set(clean, list);
  }
  const dupes = new Set<string>();
  for (const origins of counts.values()) {
    if (origins.length > 1) {
      for (const o of origins) dupes.add(o);
    }
  }
  return dupes;
}

function describeIdentity(id: MachineIdentity): string {
  const fp = shortFingerprint(id.fingerprint);
  const name = remoteDisplayName(id.origin, id.label);
  return fp ? `${name} [SHA-256 ${fp}]` : `${name} [${id.machineId}]`;
}

export interface RemoteActionGuard {
  readonly activeIdentity: MachineIdentity | null;
  readonly requiresReselection: boolean;
  readonly mismatchWarning: string | null;
  readonly pendingCommands: readonly MachineCommandEnvelope[];
  readonly blockedCommands: readonly MachineCommandEnvelope[];
  enqueue<T>(cmd: { id: string; kind: MachineCommandKind; target?: MachineIdentity; payload: T; nowMs?: number }): MachineCommandEnvelope<T>;
  dispatch<T, R>(
    cmd: { id: string; kind: MachineCommandKind; target?: MachineIdentity; payload: T; nowMs?: number },
    run: (ctx: { signal: AbortSignal; headers: Record<string, string>; target: MachineIdentity }) => Promise<R>,
  ): Promise<R>;
  onReconnect(nextIdentity: MachineIdentity): { switched: boolean; abortedCount: number; warning: string | null };
  /** Pause outgoing sensitive commands when reconnect identity verification fails (OT-36.02). */
  markUnverifiedReconnect(reason?: string): { abortedCount: number; warning: string };
  reselectMachine(confirmedIdentity: MachineIdentity): void;
  clearBlocked(): void;
}

/** Guard outgoing remote API/WS actions against silent cross-machine execution after reconnect. */
export function createRemoteActionGuard(initialTarget: MachineIdentity | null = null): RemoteActionGuard {
  let active: MachineIdentity | null = initialTarget;
  let requiresReselection = false;
  let mismatchWarning: string | null = null;
  const pending: MachineCommandEnvelope[] = [];
  const blocked: MachineCommandEnvelope[] = [];
  const controllers = new Map<string, AbortController>();

  function assertAllowed(target: MachineIdentity): void {
    if (requiresReselection) {
      throw new MachineIdentityMismatchError(
        mismatchWarning ?? 'Target computer changed after reconnect. Reselect the intended computer before sending commands.',
        target,
        active,
      );
    }
    if (!active || !sameMachineIdentity(target, active)) {
      const msg = active
        ? `Command bound to ${describeIdentity(target)} cannot run on ${describeIdentity(active)}. Reselect the intended computer first.`
        : `No active verified machine for ${describeIdentity(target)}.`;
      throw new MachineIdentityMismatchError(msg, target, active);
    }
  }

  return {
    get activeIdentity() { return active; },
    get requiresReselection() { return requiresReselection; },
    get mismatchWarning() { return mismatchWarning; },
    get pendingCommands() { return pending; },
    get blockedCommands() { return blocked; },

    enqueue<T>(cmd: { id: string; kind: MachineCommandKind; target?: MachineIdentity; payload: T; nowMs?: number }): MachineCommandEnvelope<T> {
      const target = cmd.target ?? active;
      if (!target) throw new MachineIdentityMismatchError('No active computer selected.', null, active);
      assertAllowed(target);
      const env: MachineCommandEnvelope<T> = {
        id: cmd.id,
        kind: cmd.kind,
        target,
        payload: cmd.payload,
        enqueuedAt: cmd.nowMs ?? Date.now(),
        status: 'queued',
      };
      pending.push(env);
      return env;
    },

    async dispatch<T, R>(
      cmd: { id: string; kind: MachineCommandKind; target?: MachineIdentity; payload: T; nowMs?: number },
      run: (ctx: { signal: AbortSignal; headers: Record<string, string>; target: MachineIdentity }) => Promise<R>,
    ): Promise<R> {
      const target = cmd.target ?? active;
      if (!target) throw new MachineIdentityMismatchError('No active computer selected.', null, active);
      assertAllowed(target);
      const env: MachineCommandEnvelope<T> = {
        id: cmd.id,
        kind: cmd.kind,
        target,
        payload: cmd.payload,
        enqueuedAt: cmd.nowMs ?? Date.now(),
        status: 'in_flight',
      };
      pending.push(env);
      const ctl = new AbortController();
      controllers.set(cmd.id, ctl);
      try {
        const result = await run({
          signal: ctl.signal,
          headers: machineIdentityHeaders(target),
          target,
        });
        // Re-check after completion in case a reconnect raced the response.
        if (ctl.signal.aborted || env.status === 'aborted_mismatch' || !sameMachineIdentity(target, active)) {
          throw ctl.signal.reason instanceof Error
            ? ctl.signal.reason
            : new MachineIdentityMismatchError(
                mismatchWarning ?? `Connection switched away from ${describeIdentity(target)} while action was in flight.`,
                target,
                active,
              );
        }
        env.status = 'completed';
        return result;
      } finally {
        controllers.delete(cmd.id);
        const idx = pending.indexOf(env);
        if (idx >= 0) pending.splice(idx, 1);
      }
    },

    onReconnect(nextIdentity: MachineIdentity): { switched: boolean; abortedCount: number; warning: string | null } {
      if (!active) {
        active = nextIdentity;
        return { switched: false, abortedCount: 0, warning: null };
      }
      if (sameMachineIdentity(active, nextIdentity)) {
        return { switched: false, abortedCount: 0, warning: null };
      }
      const previous = active;
      const sameLabelNote = previous.label && nextIdentity.label && previous.label.trim() === nextIdentity.label.trim()
        ? ` Both computers use the label “${previous.label.trim()}”, but their verified identities differ.`
        : '';
      const warning = `Reconnected to ${describeIdentity(nextIdentity)} instead of ${describeIdentity(previous)}.${sameLabelNote} Pending commands stay bound to the original computer — reselect a computer before continuing.`;

      active = nextIdentity;
      requiresReselection = true;
      mismatchWarning = warning;

      let abortedCount = 0;
      const err = new MachineIdentityMismatchError(warning, previous, nextIdentity);
      for (const env of pending.splice(0, pending.length)) {
        env.status = 'aborted_mismatch';
        env.mismatchWarning = warning;
        blocked.push(env);
        const ctl = controllers.get(env.id);
        if (ctl && !ctl.signal.aborted) ctl.abort(err);
        abortedCount++;
      }
      return { switched: true, abortedCount, warning };
    },

    markUnverifiedReconnect(reason?: string): { abortedCount: number; warning: string } {
      const warning = reason?.trim()
        || (active
          ? `Couldn’t verify target computer identity after reconnect (last bound to ${describeIdentity(active)}). Sensitive commands are paused until identity is verified or reselected.`
          : 'Couldn’t verify target computer identity after reconnect. Sensitive commands are paused until verified.');
      requiresReselection = true;
      mismatchWarning = warning;
      let abortedCount = 0;
      const err = new MachineIdentityMismatchError(warning, active, null);
      for (const env of pending.splice(0, pending.length)) {
        env.status = 'aborted_mismatch';
        env.mismatchWarning = warning;
        blocked.push(env);
        const ctl = controllers.get(env.id);
        if (ctl && !ctl.signal.aborted) ctl.abort(err);
        abortedCount++;
      }
      return { abortedCount, warning };
    },

    reselectMachine(confirmedIdentity: MachineIdentity): void {
      active = confirmedIdentity;
      requiresReselection = false;
      mismatchWarning = null;
    },

    clearBlocked(): void {
      blocked.length = 0;
    },
  };
}

/** Shared remote transport layer enforcing machine-identity headers on REST
 *  mutations, `_target_machine` tags on WS sends, and reconnect reselection (OT-36.02). */
export interface RemoteTransport {
  readonly guard: RemoteActionGuard;
  headersForMutation(target?: MachineIdentity): Record<string, string>;
  dispatchMutation<T, R>(
    cmd: { id: string; target?: MachineIdentity; payload: T; nowMs?: number },
    run: (ctx: { signal: AbortSignal; headers: Record<string, string>; target: MachineIdentity }) => Promise<R>,
  ): Promise<R>;
  prepareWsSend<T extends Record<string, unknown>>(command: T, target?: MachineIdentity): T & { _target_machine: { machine_id: string; origin: string; fingerprint: string | null } };
  onReconnect(verifiedMachine: MachineIdentity): { switched: boolean; abortedCount: number; warning: string | null };
  markUnverifiedReconnect(reason?: string): { abortedCount: number; warning: string };
  reselect(confirmedMachine: MachineIdentity): void;
}

const isRemoteActionGuard = (v: unknown): v is RemoteActionGuard =>
  !!v && typeof v === 'object' && typeof (v as RemoteActionGuard).dispatch === 'function' && typeof (v as RemoteActionGuard).onReconnect === 'function';

export function createRemoteTransport(guardOrTarget: RemoteActionGuard | MachineIdentity | null = null): RemoteTransport {
  const guard = isRemoteActionGuard(guardOrTarget) ? guardOrTarget : createRemoteActionGuard(guardOrTarget);
  function resolveAllowedTarget(target?: MachineIdentity): MachineIdentity {
    const active = guard.activeIdentity;
    const resolved = target ?? active;
    if (guard.requiresReselection) {
      throw new MachineIdentityMismatchError(guard.mismatchWarning ?? 'Target computer changed after reconnect. Reselect the intended computer before sending commands.', resolved ?? null, active);
    }
    if (!resolved || !active || !sameMachineIdentity(resolved, active)) {
      throw new MachineIdentityMismatchError(
        resolved && active ? `Command bound to ${describeIdentity(resolved)} cannot run on ${describeIdentity(active)}. Reselect the intended computer first.` : 'No verified target computer selected.',
        resolved ?? null, active,
      );
    }
    return resolved;
  }
  return {
    guard,
    headersForMutation: (target?: MachineIdentity) => machineIdentityHeaders(resolveAllowedTarget(target)),
    dispatchMutation: (cmd, run) => guard.dispatch({ ...cmd, kind: 'api' }, run),
    prepareWsSend: (command, target) => tagWsCommand(resolveAllowedTarget(target), command),
    onReconnect: (verifiedMachine) => guard.onReconnect(verifiedMachine),
    markUnverifiedReconnect: (reason) => guard.markUnverifiedReconnect(reason),
    reselect: (confirmedMachine) => guard.reselectMachine(confirmedMachine),
  };
}

/** Verify reconnect identity against a guard; fails closed on verification error
 *  instead of falling back to the previous machine (OT-36.02). */
export async function verifyReconnectIdentity(
  guard: RemoteActionGuard,
  fetchIdentity: () => Promise<MachineIdentity>,
): Promise<MachineIdentity> {
  try {
    const verified = await fetchIdentity();
    const res = guard.onReconnect(verified);
    if (res.switched || guard.requiresReselection) {
      throw new MachineIdentityMismatchError(
        res.warning ?? guard.mismatchWarning ?? 'Target computer changed after reconnect. Reselect the intended computer first.',
        guard.activeIdentity,
        verified,
      );
    }
    return verified;
  } catch (err) {
    if (err instanceof MachineIdentityMismatchError) throw err;
    const msg = err instanceof Error ? err.message : String(err);
    const paused = guard.markUnverifiedReconnect(`Machine identity verification failed: ${msg}`);
    throw new MachineIdentityMismatchError(paused.warning, guard.activeIdentity, null);
  }
}

let sharedGuard: RemoteActionGuard = createRemoteActionGuard();
let sharedTransport: RemoteTransport = createRemoteTransport(sharedGuard);
bindRemoteTransport(sharedTransport);
export const getSharedRemoteActionGuard = (): RemoteActionGuard => sharedGuard;
export const getSharedRemoteTransport = (): RemoteTransport => sharedTransport;
export function resetSharedRemoteActionGuard(initialTarget: MachineIdentity | null = null): RemoteActionGuard {
  sharedGuard = createRemoteActionGuard(initialTarget);
  sharedTransport = createRemoteTransport(sharedGuard);
  bindRemoteTransport(sharedTransport);
  return sharedGuard;
}

// ---- Audience-first routing preview (OT-36.26) ----------------------------

export {
  REMOTE_AUDIENCES,
  audienceRoutePreview,
  type AudienceEnv,
  type AudienceRoutePreview,
  type RemoteAudience,
} from './remoteAudience.ts';

// ---- Pass 5 remote identity, hostname migration & isolated diagnostics ----

export function formatMachineActionBadge(identity: Pick<MachineIdentity, 'machineId' | 'origin' | 'fingerprint' | 'label'>): {
  machineName: string;
  shortFp: string | null;
  ariaLabel: string;
} {
  let host = identity.machineId;
  try {
    const p = new URL(identity.origin);
    if (p.hostname && p.hostname !== '127.0.0.1' && p.hostname !== 'localhost') host = p.hostname.split('.')[0] || p.hostname;
  } catch { /* fallback */ }
  const machineName = identity.label?.trim() || host;
  const shortFp = shortFingerprint(identity.fingerprint);
  return { machineName, shortFp, ariaLabel: shortFp ? `Target machine: ${machineName} (SHA-256 ${shortFp})` : `Target machine: ${machineName}` };
}

export interface HostnameChangeGuide {
  changed: boolean;
  previousOrigin: string;
  currentOrigin: string;
  previousHost: string;
  currentHost: string;
  steps: readonly string[];
}

function hostOfOrigin(origin: string): string {
  try { return new URL(origin).hostname.toLowerCase(); } catch { return origin.trim().replace(/^https?:\/\//i, '').split(/[/:]/)[0]?.toLowerCase() ?? ''; }
}

export function detectTailscaleHostnameChange(previousOrigin: string | null | undefined, currentOrigin: string | null | undefined): HostnameChangeGuide {
  const prev = (previousOrigin ?? '').trim().replace(/\/+$/, '');
  const curr = (currentOrigin ?? '').trim().replace(/\/+$/, '');
  const previousHost = hostOfOrigin(prev);
  const currentHost = hostOfOrigin(curr);
  const changed = Boolean(previousHost && currentHost && previousHost !== currentHost);
  return {
    changed, previousOrigin: prev, currentOrigin: curr, previousHost, currentHost,
    steps: changed ? [
      `Confirm Tailscale now serves ${curr} on your Mac in Settings → Phone access.`,
      'Scan a new Pair phone QR code and match the 6-digit code on both screens.',
      `Remove or forget ${previousHost} so pending commands cannot target the old hostname.`,
    ] : [],
  };
}

export interface ComputerDiagnosticEntry {
  origin: string;
  status: 'idle' | 'ok' | 'warn' | 'error';
  latencyMs: number | null;
  lastError: string | null;
  reconnectCount: number;
  lastCheckedAt: string | null;
  note: string;
}
export type DiagnosticsStorage = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>;
export interface PerComputerDiagnosticsStore {
  get(origin: string): ComputerDiagnosticEntry;
  record(origin: string, update: Partial<Omit<ComputerDiagnosticEntry, 'origin'>>): ComputerDiagnosticEntry;
  clear(origin: string): void;
  all(origins?: readonly string[]): Record<string, ComputerDiagnosticEntry>;
}

const emptyDiagnostic = (origin: string): ComputerDiagnosticEntry =>
  ({ origin, status: 'idle', latencyMs: null, lastError: null, reconnectCount: 0, lastCheckedAt: null, note: 'No diagnostics recorded for this computer yet.' });

export function createPerComputerDiagnosticsStore(storageKey: string, storage?: DiagnosticsStorage | null): PerComputerDiagnosticsStore {
  const st = storage !== undefined ? storage : (typeof localStorage !== 'undefined' ? localStorage : null);
  let cache: Record<string, ComputerDiagnosticEntry> = {};
  const readFresh = (): Record<string, ComputerDiagnosticEntry> => {
    if (!st) return { ...cache };
    const fresh: Record<string, ComputerDiagnosticEntry> = {};
    try {
      const raw = st.getItem(storageKey) ?? null;
      if (raw) {
        const parsed = safeJsonParseObject<Record<string, Partial<ComputerDiagnosticEntry>>>(raw, {});
        for (const [k, v] of Object.entries(parsed)) {
          const norm = normalizedOrigin(k);
          if (!norm || !v || typeof v !== 'object') continue;
          fresh[norm] = {
            origin: norm, status: v.status === 'ok' || v.status === 'warn' || v.status === 'error' ? v.status : 'idle',
            latencyMs: typeof v.latencyMs === 'number' && Number.isFinite(v.latencyMs) ? v.latencyMs : null,
            lastError: typeof v.lastError === 'string' && v.lastError.trim() ? v.lastError.trim() : null,
            reconnectCount: typeof v.reconnectCount === 'number' && v.reconnectCount >= 0 ? Math.floor(v.reconnectCount) : 0,
            lastCheckedAt: typeof v.lastCheckedAt === 'string' ? v.lastCheckedAt : null, note: typeof v.note === 'string' ? v.note : '',
          };
        }
      }
      cache = fresh;
    } catch { /* keep last in-memory cache */ }
    return { ...cache };
  };
  readFresh();
  const persist = () => { try { st?.setItem(storageKey, JSON.stringify(cache)); } catch { /* ignore */ } };
  return {
    get(origin: string) { const norm = normalizedOrigin(origin), fresh = readFresh(); return fresh[norm] ? { ...fresh[norm] } : emptyDiagnostic(norm); },
    record(origin: string, update: Partial<Omit<ComputerDiagnosticEntry, 'origin'>>) {
      const norm = normalizedOrigin(origin), fresh = readFresh();
      const next: ComputerDiagnosticEntry = { ...(fresh[norm] ?? emptyDiagnostic(norm)), ...update, origin: norm };
      cache = { ...fresh, [norm]: next }; persist(); return { ...next };
    },
    clear(origin: string) {
      const norm = normalizedOrigin(origin), fresh = readFresh();
      if (!(norm in fresh)) return;
      const copy = { ...fresh }; delete copy[norm]; cache = copy; persist();
    },
    all(origins?: readonly string[]) {
      const fresh = readFresh();
      if (!origins) return Object.fromEntries(Object.entries(fresh).map(([k, v]) => [k, { ...v }]));
      const out: Record<string, ComputerDiagnosticEntry> = {};
      for (const raw of origins) { const norm = normalizedOrigin(raw); if (fresh[norm]) out[norm] = { ...fresh[norm] }; }
      return out;
    },
  };
}
