// What a sign-in's state means on screen: its word and tone, what the person can
// do next, and the checks the form makes before the daemon does. Pure, so every
// state is unit-tested (unit/signinModel.test.ts).
import type { Signin, SigninConsumerKind } from './api/types';
import type { BadgeTone } from './status';

/** Where Entra ID asks for the password. */
export const ENTRA_HOST = 'login.microsoftonline.com';
const MAX_HOSTS = 8;

export interface SigninWord {
  label: string;
  tone: BadgeTone;
  live: boolean;
}

export function signinWord(s: Pick<Signin, 'state'> & Partial<Pick<Signin, 'renewing'>>): SigninWord {
  switch (s.state) {
    case 'signed_in':
      return { label: 'Signed in', tone: 'ok', live: false };
    case 'signing_in':
      return { label: 'Signing in…', tone: 'info', live: true };
    case 'waiting_2fa':
      return { label: 'Waiting for you', tone: 'warn', live: true };
    case 'needs_you':
      return { label: 'Needs you', tone: 'warn', live: false };
    case 'failed':
      return { label: 'Failed', tone: 'bad', live: false };
    default:
      return s.renewing ? { label: 'Renewing…', tone: 'info', live: true } : { label: 'Signed out', tone: 'neutral', live: false };
  }
}

/** A run is under way: Cancel makes sense, Sign in doesn't. */
export const isRunning = (s: Pick<Signin, 'state'>): boolean => s.state === 'signing_in' || s.state === 'waiting_2fa';

/** Only the person can move it on. */
export const waitsForPerson = (s: Pick<Signin, 'state'>): boolean => s.state === 'waiting_2fa' || s.state === 'needs_you';

/** Those that wait for the person first, then by name. */
export function sortSignins(list: readonly Signin[]): Signin[] {
  const rank = (s: Signin): number => (waitsForPerson(s) ? 0 : isRunning(s) ? 1 : 2);
  return [...list].sort((a, b) => rank(a) - rank(b) || a.name.localeCompare(b.name));
}

/** What the person can do next. The first one is the way forward. */
export type SigninStep =
  | 'code' | 'open_page' | 'choose_provider' | 'allow_host' | 'update_password' | 'edit' | 'browser_settings' | 'sign_in' | 'cancel';

export function nextSteps(s: Signin): SigninStep[] {
  const page: SigninStep[] = s.page_id ? ['open_page'] : [];
  switch (s.state) {
    case 'signing_in':
      return ['cancel'];
    case 'waiting_2fa':
      return [...(s.two_factor?.kind === 'code' ? (['code'] as const) : []), ...page, 'cancel'];
    case 'needs_you': {
      const stop: SigninStep = s.page_id ? 'cancel' : 'sign_in';
      if (s.reason === 'choose_provider' && s.options.length) return ['choose_provider', ...page, stop];
      if (s.reason === 'host_not_allowed' && s.at_host) return ['allow_host', ...page, stop];
      if (s.reason === 'new_password') return [...page, 'update_password', stop];
      return [...page, stop];
    }
    case 'failed':
      if (s.reason === 'wrong_password') return ['update_password', 'sign_in'];
      if (s.reason === 'username_refused' || s.reason === 'credential_missing') return ['edit', 'sign_in'];
      if (s.reason === 'browser_unavailable') return ['browser_settings', 'sign_in'];
      return ['sign_in'];
    case 'signed_out':
      return s.reason === 'credential_missing' ? ['edit', 'sign_in'] : ['sign_in'];
    default:
      return [];
  }
}

/** The host names in `text` (commas, spaces or new lines between them). */
export function parseHosts(text: string): string[] {
  return [...new Set(text.split(/[\s,]+/).map((h) => h.trim().toLowerCase().replace(/\.$/, '')).filter(Boolean))];
}

const LABEL = /^(?!-)[a-z0-9-]{1,63}(?<!-)$/;

/** Why Otto must not type a password there, or '' when the host is fine. The
 *  daemon checks the same and has the last word. */
export function hostProblem(host: string): string {
  if (host.includes('*')) return `“${host}” is a pattern. Enter each host in full.`;
  if (/[/:@]/.test(host)) return `Enter only the host name, like ${ENTRA_HOST}, not “${host}”.`;
  if (/^[\d.]+$/.test(host)) return `“${host}” is an address. Enter a host name.`;
  if (host === 'cloudflareaccess.com' || host.endsWith('.cloudflareaccess.com')) {
    return 'Cloudflare Access never asks for your password. Enter the host of your identity provider.';
  }
  const labels = host.split('.');
  return labels.length > 1 && labels.every((l) => LABEL.test(l)) ? '' : `“${host}” is not a host name.`;
}

export function hostsProblem(hosts: readonly string[]): string {
  if (!hosts.length) return 'Enter the host where you type your password.';
  if (hosts.length > MAX_HOSTS) return `Enter at most ${MAX_HOSTS} hosts.`;
  return hosts.map(hostProblem).find(Boolean) ?? '';
}

/** Why the service's address can't be used, or ''. */
export function urlProblem(raw: string): string {
  if (!raw.trim()) return 'Enter the address of the service.';
  try {
    const u = new URL(raw.trim());
    if (u.protocol !== 'https:') return 'The address must start with https://.';
    if (u.username || u.password) return 'Leave the user name and password out of the address.';
    if (!u.hostname.includes('.') || /^[\d.]+$/.test(u.hostname)) return 'The address needs a host name, not an IP address.';
    return '';
  } catch {
    return 'Enter a full address, like https://jenkins.example.com/.';
  }
}

export function originOf(raw: string): string | null {
  try {
    return new URL(raw.trim()).origin;
  } catch {
    return null;
  }
}

/** A Jenkins or Argo CD connection may only use a sign-in for its own address:
 *  the session goes to that one and to no other. */
export function mismatch(kind: SigninConsumerKind, url: string, signin: Pick<Signin, 'url'> | null): string {
  if (!signin || (kind !== 'jenkins' && kind !== 'argocd')) return '';
  const [own, its] = [originOf(url), originOf(signin.url)];
  return own && its && own !== its ? `This sign-in is for ${its}. The connection is at ${own}.` : '';
}

export const CONSUMER_LABEL: Record<SigninConsumerKind, string> = {
  jenkins: 'Jenkins',
  argocd: 'Argo CD',
  k8s: 'Kubernetes',
  api_env: 'API client',
};
