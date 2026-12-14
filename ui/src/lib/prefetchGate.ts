/** Hosts whose daemon is on this machine (prefetch costs no network there). */
export function isLoopbackHost(host: string): boolean {
  const h = host.replace(/^\[|\]$/g, '').toLowerCase();
  return h === 'localhost' || h === '::1' || /^127(?:\.\d{1,3}){3}$/.test(h) || h.endsWith('.localhost');
}

/** Whether idle prefetch should run at all. */
export function shouldPrefetch(env: {
  isPhone: boolean;
  saveData?: boolean;
  /** The daemon's base URL (`baseUrl()`), '' = same origin. */
  base: string;
  /** `location.href`, to resolve a same-origin / relative base. */
  href: string;
}): boolean {
  if (env.isPhone || env.saveData) return false;
  try {
    return isLoopbackHost(new URL(env.base || env.href, env.href).hostname);
  } catch {
    return false;
  }
}
