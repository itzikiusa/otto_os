// Production environment & origin detection + mutation classification for the
// API Client. Pure (no Svelte/store imports) so node unit tests cover it directly.

const NON_PROD_RE = /\b(?:pre[-_\s]?prod|non[-_\s]?prod|staging|stage|stg|uat|dev|local|localhost|test|sandbox)\b/i;
const PROD_TOKEN_RE = /(?:^|[\s\-_/.:])(prod|production|prd|live)(?:$|[\s\-_/.:])/i;
const SAFE_HTTP_METHODS = new Set(['GET', 'HEAD', 'OPTIONS']);
const SCRIPT_MUTATES_REQ_RE = /\b(?:pm\.request|request\.(?:url|method|setUrl|setMethod|headers)|setMethod|setUrl)\b/;

/** Explicit sentinel sent to the daemon to mean "run with no environment"
 *  rather than falling back to the workspace's currently active environment. */
export const NO_ENV_SENTINEL = '__none__';

/** True when an API environment name denotes a production target (e.g.
 *  "Production", "prod", "API Prod", "payments-prod"), while excluding
 *  "preprod" / "non-prod" / "staging". */
export function isProdApiEnv(name: string | null | undefined): boolean {
  const s = (name ?? '').trim();
  if (!s) return false;
  if (NON_PROD_RE.test(s)) return false;
  return PROD_TOKEN_RE.test(s);
}

/** Substitute `{{var}}` placeholders using plain environment & runtime vars. */
export function resolveTemplateUrl(
  rawUrl: string,
  vars?: Record<string, string | undefined> | null,
): string {
  const s = rawUrl.trim();
  if (!s || !vars) return s;
  return s.replace(/\{\{\s*([^{}]+?)\s*\}\}/g, (m, k: string) => {
    const v = vars[k];
    return typeof v === 'string' && v.length > 0 ? v : m;
  });
}

/** Extract the hostname from an HTTP(S)/WS(S)/gRPC URL or host[:port]/path string. */
export function extractUrlHost(url: string | null | undefined): string {
  const s = (url ?? '').trim();
  if (!s) return '';
  try {
    const withScheme = /^[a-zA-Z][a-zA-Z\d+.-]*:\/\//.test(s) ? s : `https://${s}`;
    return new URL(withScheme).hostname.toLowerCase();
  } catch {
    return '';
  }
}

/** True when a resolved URL targets a production hostname (e.g. `api.prod.example.com`,
 *  `prod-api.company.io`, `live.payments.com`), excluding loopback/private and
 *  non-prod tokens (`staging`, `preprod`, `dev`, `uat`, `sandbox`, `local`). */
export function isProdApiUrl(url: string | null | undefined): boolean {
  const host = extractUrlHost(url);
  if (!host) return false;
  if (
    host === 'localhost' ||
    host === '127.0.0.1' ||
    host === '::1' ||
    host.endsWith('.local') ||
    host.endsWith('.localhost')
  ) {
    return false;
  }
  if (NON_PROD_RE.test(host)) return false;
  return PROD_TOKEN_RE.test(host);
}

/** True when a pre-request script references request mutation APIs (could alter
 *  the effective method or URL after the draft-time check). */
export function scriptMayAlterRequest(script: string | null | undefined): boolean {
  const s = (script ?? '').trim();
  if (!s) return false;
  return SCRIPT_MUTATES_REQ_RE.test(s);
}

/** True when sending this API request can mutate remote state: any non-safe
 *  HTTP / SSE verb (`POST`, `PUT`, `PATCH`, `DELETE`, …) or any gRPC call. */
export function isMutatingApiCall(draft: { kind: string; method?: string | null }): boolean {
  if (draft.kind === 'grpc') return true;
  if (draft.kind === 'websocket') return false;
  const method = (draft.method ?? 'GET').trim().toUpperCase();
  return !SAFE_HTTP_METHODS.has(method);
}

export interface ProdTargetClassification {
  isProd: boolean;
  mayMutate: boolean;
  resolvedUrl: string;
  host: string;
  scriptCanAlterRequest: boolean;
  /** Human-readable description of why production was matched. */
  reason: string;
}

/** Classify the effective send target using both the active environment name
 *  AND the variable-resolved URL origin, plus whether a pre-request script can
 *  change the effective method or URL. */
export function classifyProdTarget(opts: {
  envName?: string | null;
  url: string;
  vars?: Record<string, string | undefined> | null;
  kind: string;
  method?: string | null;
  preRequestScript?: string | null;
  /** Its language, when that isn't JavaScript: any such script may change the request. */
  preRequestLang?: string | null;
}): ProdTargetClassification {
  const resolvedUrl = resolveTemplateUrl(opts.url, opts.vars);
  const host = extractUrlHost(resolvedUrl);
  const envProd = isProdApiEnv(opts.envName);
  const urlProd = isProdApiUrl(resolvedUrl);
  const isProd = envProd || urlProd;
  const scriptCanAlterRequest = opts.kind === 'http' && (scriptMayAlterRequest(opts.preRequestScript) || !!(opts.preRequestLang && opts.preRequestScript?.trim()));
  const mayMutate = isMutatingApiCall(opts) || scriptCanAlterRequest;
  const reason = envProd && urlProd
    ? `Environment “${opts.envName}” and host ${host}`
    : envProd
      ? `Environment “${opts.envName}”`
      : urlProd
        ? `Production host ${host}`
        : '';
  return { isProd, mayMutate, resolvedUrl, host, scriptCanAlterRequest, reason };
}
