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
