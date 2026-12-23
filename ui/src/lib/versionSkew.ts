// UI ↔ daemon version skew (audit VS-01/VS-03). This window's bundle carries
// the Otto version it was built for (`__OTTO_UI_VERSION__`, vite.config.ts);
// the daemon reports its own in `/meta.version`, re-read on connect and on a
// new `boot_id`. When they differ the shell shows ONE banner (shell/
// VersionSkewBanner.svelte): first "Reload to update"; if a reload did not
// help, which side is older and what to do, dismissible for that pair only.
//
// Self-contained (no relative imports) so `node --test` can load it: storage
// and the build constants are injected.

/** -1 when `a` is older than `b`, 1 when newer, 0 when equal; `null` when
 *  either is not a `MAJOR.MINOR.PATCH[-pre]` version. Pre-release identifiers
 *  compare numerically when numeric (`rc.9` < `rc.10`), and a release sorts
 *  after its pre-releases (`0.8.6-rc.9` < `0.8.6`). */
export function compareVersions(a: string, b: string): -1 | 0 | 1 | null {
  const pa = parse(a);
  const pb = parse(b);
  if (!pa || !pb) return null;
  for (let i = 0; i < 3; i++) {
    if (pa.core[i] !== pb.core[i]) return pa.core[i] < pb.core[i] ? -1 : 1;
  }
  if (!pa.pre.length || !pb.pre.length) {
    if (pa.pre.length === pb.pre.length) return 0;
    return pa.pre.length ? -1 : 1;
  }
  const n = Math.max(pa.pre.length, pb.pre.length);
  for (let i = 0; i < n; i++) {
    const x = pa.pre[i];
    const y = pb.pre[i];
    if (x === undefined) return -1;
    if (y === undefined) return 1;
    if (x === y) continue;
    const nx = /^\d+$/.test(x);
    const ny = /^\d+$/.test(y);
    if (nx && ny) return Number(x) < Number(y) ? -1 : 1;
    if (nx !== ny) return nx ? -1 : 1;
    return x < y ? -1 : 1;
  }
  return 0;
}

function parse(v: string): { core: number[]; pre: string[] } | null {
  const m = /^v?(\d+)\.(\d+)\.(\d+)(?:-([0-9A-Za-z.-]+))?(?:\+[0-9A-Za-z.-]+)?$/.exec(v.trim());
  if (!m) return null;
  return { core: [Number(m[1]), Number(m[2]), Number(m[3])], pre: m[4] ? m[4].split('.') : [] };
}

/** Which side is older, when the two differ. `unknown`: they differ but at
 *  least one is not a comparable version. */
export type Skew = 'none' | 'ui-older' | 'daemon-older' | 'unknown';

export function skewOf(ui: string | null | undefined, daemon: string | null | undefined): Skew {
  // Nothing to compare yet (no /meta) or a build without a baked version (a
  // test harness): never warn on missing data.
  if (!ui || !daemon) return 'none';
  if (ui.trim() === daemon.trim()) return 'none';
  const c = compareVersions(ui, daemon);
  if (c === 0) return 'none';
  if (c === null) return 'unknown';
  return c < 0 ? 'ui-older' : 'daemon-older';
}

type Store = Pick<Storage, 'getItem' | 'setItem' | 'removeItem'>;

/** Set before the banner's hard reload (session-scoped: this tab only). */
export const RELOADED_KEY = 'otto.versionSkew.reloadedFor';
/** The pair the person dismissed (device-wide: a new pair shows again). */
export const DISMISSED_KEY = 'otto.versionSkew.dismissed';

export const pairKey = (ui: string, daemon: string): string => `${ui}|${daemon}`;

export interface BannerState {
  /** `reload`: first sighting, offer Reload. `stuck`: a reload for this exact
   *  pair already ran and they still differ. */
  mode: 'reload' | 'stuck';
  skew: Exclude<Skew, 'none'>;
  ui: string;
  daemon: string;
  /** The one-line message. */
  text: string;
  /** What to do next (`stuck` only). */
  advice: string | null;
  dismissible: boolean;
}

function read(store: Store | null, key: string): string | null {
  try {
    return store?.getItem(key) ?? null;
  } catch {
    return null;
  }
}

/** The banner to show for this pair, or `null` (equal, unknown data, or
 *  dismissed for exactly this pair). */
export function bannerState(
  ui: string | null | undefined,
  daemon: string | null | undefined,
  session: Store | null,
  local: Store | null,
): BannerState | null {
  const skew = skewOf(ui, daemon);
  if (skew === 'none' || !ui || !daemon) return null;
  const pair = pairKey(ui, daemon);
  const base = `This window is running Otto ${ui}; the daemon is ${daemon}.`;
  if (read(session, RELOADED_KEY) !== pair) {
    return { mode: 'reload', skew, ui, daemon, text: `${base} Reload to update.`, advice: null, dismissible: false };
  }
  if (read(local, DISMISSED_KEY) === pair) return null;
  const advice =
    skew === 'ui-older'
      ? 'This window is older than the daemon. Update Otto on this Mac.'
      : skew === 'daemon-older'
        ? 'The daemon is older than this window. Restart the daemon on the host.'
        : 'Restart the daemon on the host, or update Otto on this Mac.';
  return { mode: 'stuck', skew, ui, daemon, text: `${base} Reloading didn’t fix it.`, advice, dismissible: true };
}

/** Remember the pair the reload is for (so the next load knows a reload
 *  already ran). */
export function markReloaded(session: Store | null, ui: string, daemon: string): void {
  try {
    session?.setItem(RELOADED_KEY, pairKey(ui, daemon));
  } catch {
    /* storage blocked: the next load offers Reload again */
  }
}

export function dismissPair(local: Store | null, ui: string, daemon: string): void {
  try {
    local?.setItem(DISMISSED_KEY, pairKey(ui, daemon));
  } catch {
    /* storage blocked: dismiss holds for this document only */
  }
}

/** Reload bypassing caches: drop the service worker and its caches first so
 *  the next load fetches index.html (and its new chunk hashes) from the
 *  daemon, not an old cached shell. Never throws. */
export async function hardReload(reload: () => void = () => location.reload()): Promise<void> {
  try {
    const sw = globalThis.navigator?.serviceWorker;
    if (sw) {
      const regs = await sw.getRegistrations();
      await Promise.all(regs.map((r) => r.unregister()));
    }
    if (typeof caches !== 'undefined') {
      const keys = await caches.keys();
      await Promise.all(keys.map((k) => caches.delete(k)));
    }
  } catch {
    /* best effort: the reload itself still revalidates index.html (no-cache) */
  }
  reload();
}
