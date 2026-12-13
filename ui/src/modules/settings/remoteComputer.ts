// Browser bookmarks and pinned desktop destinations share one list. Never
// persist credentials, deep links or a change to the launching API base.
import type { PhoneAccessStatus } from '../../lib/api/types';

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
export type SavedComputer = { origin: string; fingerprint: string | null };

export function savedComputers(raw: string | null, currentOrigin: string): SavedComputer[] {
  if (!raw) return [];
  try {
    const entries: unknown = JSON.parse(raw);
    if (!Array.isArray(entries)) return [];
    const valid = new Map<string, SavedComputer>();
    for (const entry of entries) {
      const paired = typeof entry !== 'string';
      const address = paired ? entry?.origin : entry;
      if (typeof address !== 'string') continue;
      const { origin } = parseRemote(address, currentOrigin);
      if (!origin) continue;
      const fingerprint = paired ? remoteFingerprint(entry.fingerprint) : null;
      if (paired && (!fingerprint || address !== origin)) continue;
      if (!valid.get(origin)?.fingerprint) valid.set(origin, { origin, fingerprint });
    }
    return [...valid.values()];
  } catch {
    return [];
  }
}

export function serializeComputers(entries: SavedComputer[]): string {
  return JSON.stringify(entries.map(({ origin, fingerprint }) => fingerprint ? { origin, fingerprint } : origin));
}

/** These are possible addresses, not evidence of an Otto installation.
 *  Only suggest online Macs in the same MagicDNS domain. Never probe them. */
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

// Keep labels local, per account, separate from the validated URL list so
// older clients can still open saved computers.
export function remoteLabels(raw: string | null, origins: string[]): Record<string, string> {
  try {
    const values = JSON.parse(raw || '{}');
    return Object.fromEntries(origins.flatMap((origin) => {
      const name = values?.[origin];
      return typeof name === 'string' && name.trim() ? [[origin, name.trim().slice(0, 64)]] : [];
    }));
  } catch {
    return {};
  }
}
