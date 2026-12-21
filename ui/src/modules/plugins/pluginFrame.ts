// The plugin frame's trust rules, out of PluginFrame.svelte so they are tested
// by behaviour (ui/unit/frameMessages.test.ts), not by matching its source.
//
//   - A slug is a plain identifier (= plugins.rs `valid_slug`). Anything else
//     (`..`, `/`, `%2e`) is never framed: `/plugins/../ui/` resolves to Otto's
//     own SPA (served 200), which would then load inside the frame and receive
//     `otto:init` with the viewer's token — so an invalid slug gets NO init.
//   - Messages are honoured only from the plugin's own frame window.

import type { ScopedPluginTokenResp } from '../../lib/api/types/plugin-operations.ts';
import { pluginSlugOk } from '../../lib/pluginNavigation.ts';
export { pluginSlugOk };
export type { ScopedPluginTokenResp };

export interface PluginInitDeps {
  /** Daemon base URL (no trailing slash). */
  baseUrl: string;
  /** The bearer token supplied to the frame (prefer a scoped `otto_pf_*` token). */
  token: string | null;
  providers: unknown;
}

export const SCOPED_PLUGIN_TOKEN_PREFIX = 'otto_pf_';

/** Only tokens minted with the dedicated plugin-iframe prefix are accepted by
 *  isolated plugin frames — a viewer's master Otto bearer token is refused. */
export function isScopedPluginToken(token: string | null | undefined): token is string {
  return typeof token === 'string' && token.startsWith(SCOPED_PLUGIN_TOKEN_PREFIX) && token.length > SCOPED_PLUGIN_TOKEN_PREFIX.length;
}

/** Mint a short-lived, single-plugin iframe token without touching the viewer's
 *  master bearer token. Falls back from POST to GET on 403 for view-only users. */
export async function fetchScopedPluginToken(
  slug: string,
  client: {
    post: <T>(path: string, body?: unknown) => Promise<T>;
    get: <T>(path: string) => Promise<T>;
  },
): Promise<ScopedPluginTokenResp> {
  if (!pluginSlugOk(slug)) {
    throw new Error('Invalid plugin slug');
  }
  const path = `/plugins/${encodeURIComponent(slug)}/iframe-token`;
  let resp: ScopedPluginTokenResp;
  try {
    resp = await client.post<ScopedPluginTokenResp>(path, {});
  } catch (err) {
    const status = (err as { status?: number } | null)?.status;
    if (status === 403 || status === 405) {
      resp = await client.get<ScopedPluginTokenResp>(path);
    } else {
      throw err;
    }
  }
  if (!resp || resp.slug !== slug || !isScopedPluginToken(resp.token)) {
    throw new Error('Daemon did not issue a valid plugin-scoped session token');
  }
  const expectedBase = `/plugins/${encodeURIComponent(slug)}/api`;
  if (resp.api_base !== expectedBase && resp.api_base !== `/plugins/${slug}/api`) {
    throw new Error('Daemon returned an unexpected plugin API base');
  }
  return resp;
}

/** Hand the frame its `otto:init` extras using ONLY a validated, single-plugin
 *  scoped token (`otto_pf_*`). Never forwards a master Otto bearer token. */
export function postScopedPluginInit(
  slug: string,
  origin: string,
  post: (extra: Record<string, unknown>) => void,
  session: ScopedPluginTokenResp,
  providers: unknown,
): boolean {
  if (!pluginSlugOk(slug) || session.slug !== slug || !isScopedPluginToken(session.token)) {
    return false;
  }
  const cleanOrigin = origin.replace(/\/+$/, '');
  const apiBase = `${cleanOrigin}/plugins/${encodeURIComponent(slug)}/api`;
  post({
    slug,
    apiBase,
    token: session.token,
    tokenScope: session.scope,
    tokenExpiresAt: session.expires_at,
    providers,
  });
  return true;
}

/** The desktop serves the host and the plugin from different origins.
 *  WebKit returns null for that document, while some browsers throw.
 *  A legacy plugin can still be ready after load without otto:ready.
 *  When the document is readable, keep detecting an empty page. */
export function pluginContentMounted(
  frame: Pick<HTMLIFrameElement, 'contentDocument'> | undefined,
  crossOrigin: boolean,
): boolean {
  if (!frame) return false;
  try {
    const doc = frame.contentDocument;
    if (!doc) return crossOrigin;
    const body = doc.body;
    return !!body && (body.childElementCount > 0 || !!body.textContent?.trim());
  } catch {
    return crossOrigin;
  }
}

/** Hand the frame its `otto:init` extras (API base + token) through `post` —
 *  only for a valid slug. Returns whether it posted. */
export function postPluginInit(
  slug: string,
  post: (extra: Record<string, unknown>) => void,
  deps: PluginInitDeps,
): boolean {
  if (!pluginSlugOk(slug)) return false;
  post({
    slug,
    apiBase: `${deps.baseUrl}/api/v1/plugins/${encodeURIComponent(slug)}`,
    token: deps.token,
    providers: deps.providers,
  });
  return true;
}

/** What a frame message asks the shell to do. */
export type PluginFrameAction =
  | { kind: 'ready' }
  | { kind: 'focus-leave' }
  | { kind: 'keydown'; init: KeyboardEventInit }
  | null;

/** Decode a `message` event for the plugin frame whose window is
 *  `frameWindow`; anything from another source (or another origin when
 *  `expectedOrigin` is given) is ignored. */
export function pluginFrameAction(
  ev: { source: unknown; origin?: unknown; data: unknown },
  frameWindow: unknown,
  expectedOrigin?: string,
): PluginFrameAction {
  if (frameWindow == null || ev.source == null || ev.source !== frameWindow) return null;
  if (expectedOrigin !== undefined && ev.origin !== expectedOrigin) return null;
  const m = ev.data as ({ type?: unknown; key?: unknown } & KeyboardEventInit) | null;
  if (!m) return null;
  if (m.type === 'otto:ready') return { kind: 'ready' };
  if (m.type === 'otto:focus-leave') return { kind: 'focus-leave' };
  if (m.type === 'otto:keydown' && typeof m.key === 'string') return { kind: 'keydown', init: m };
  return null;
}
