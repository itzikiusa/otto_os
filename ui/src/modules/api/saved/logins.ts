// The kinds of login: their names, an empty one of each, and what is wrong
// with one before it is sent. Pure.
import { safeJsonParseResult } from '../../../lib/safeJson.ts';
import type { ApiAuth, ApiSecretable } from '../../../lib/api/types';

export type JwtAuth = Extract<ApiAuth, { type: 'jwt' }>;

export const AUTH_TYPES: { id: ApiAuth['type']; label: string; help: string }[] = [
  { id: 'none', label: 'No auth', help: 'Nothing is added. You can still set an Authorization header yourself.' },
  { id: 'bearer', label: 'Bearer token', help: 'Adds “Authorization: Bearer <token>”. Common for API tokens and JWTs.' },
  { id: 'basic', label: 'Basic auth', help: 'Adds “Authorization: Basic …” from a username and password.' },
  { id: 'api_key', label: 'API key', help: 'Sends a key/value pair as a header or a query parameter.' },
  { id: 'jwt', label: 'Signed token (JWT)', help: 'Otto signs a new token with your key for every send. Neither the key nor the token appears in history or copied code.' },
  { id: 'oauth2', label: 'OAuth 2.0', help: 'Gets an access token from a token endpoint (or your browser) and sends it as a bearer token.' },
];
export const typeLabel = (auth: ApiAuth): string => AUTH_TYPES.find((t) => t.id === auth.type)?.label ?? auth.type;

export function blankAuth(type: ApiAuth['type']): ApiAuth {
  switch (type) {
    case 'bearer': return { type, token: '' };
    case 'basic': return { type, username: '', password: '' };
    case 'api_key': return { type, key: '', value: '', in: 'header' };
    case 'jwt': return { type, algorithm: 'HS256', signing_key: '', key_encoding: 'text', subject: '', expires_in_minutes: 5, claims: '', header: 'Authorization', prefix: 'Bearer' };
    case 'oauth2': return { type, grant: 'client_credentials', token_url: '', client_id: '', client_secret: '', scope: '', username: '', password: '', refresh_token: '', access_token: '', token_type: 'Bearer' };
    default: return { type: 'none' };
  }
}

const has = (v: ApiSecretable | undefined): boolean => (typeof v === 'string' ? v.trim() !== '' : !!v);
/** Something to save: an empty form is no login. */
export function loginFilled(a: ApiAuth): boolean {
  switch (a.type) {
    case 'bearer': return has(a.token);
    case 'basic': return has(a.username) || has(a.password);
    case 'api_key': return has(a.key) && has(a.value);
    case 'jwt': return has(a.signing_key);
    case 'oauth2': return has(a.token_url) || has(a.access_token);
    default: return false;
  }
}

/** Why these claims can't be signed; '' when they can. A `{{variable}}` stands
 *  for a value that is known when the request is sent. */
export function claimsProblem(text: string): string {
  if (!text.trim()) return '';
  const got = safeJsonParseResult<unknown>(text.replace(/\{\{[^{}]*\}\}/g, '0'));
  if (got.ok && typeof got.value === 'object' && got.value !== null && !Array.isArray(got.value)) return '';
  return 'Write the claims as a JSON object, such as {"role": "admin"}.';
}
