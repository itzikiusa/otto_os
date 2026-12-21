// This document's write-origin token (`X-Otto-Origin`, ws.md §
// `resource_changed`). Every non-GET daemon call carries it and the daemon
// echoes it as the event's `origin`, so a store that already applied its own
// write can skip the refetch its own echo would cause. Opaque and random per
// window: it names no user and is never stored.
function randomToken(): string {
  const bytes = new Uint8Array(12);
  try {
    globalThis.crypto.getRandomValues(bytes);
  } catch {
    for (let i = 0; i < bytes.length; i++) bytes[i] = Math.floor(Math.random() * 256);
  }
  return Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('');
}

export const CLIENT_ORIGIN: string = randomToken();
export const ORIGIN_HEADER = 'X-Otto-Origin';

/** Stamp `init.headers` with the origin token (writes only). */
export function withOrigin(init: RequestInit): RequestInit {
  if (/^(get|head)$/i.test(init.method ?? 'GET')) return init;
  const h = init.headers;
  if (h instanceof Headers) h.set(ORIGIN_HEADER, CLIENT_ORIGIN);
  else if (Array.isArray(h)) h.push([ORIGIN_HEADER, CLIENT_ORIGIN]);
  else init.headers = { ...(h ?? {}), [ORIGIN_HEADER]: CLIENT_ORIGIN };
  return init;
}
