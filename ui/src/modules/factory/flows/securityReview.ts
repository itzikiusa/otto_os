import { safeJsonParse } from '../../../lib/safeJson.ts';
// Security Review set-up (the `security-audit` preset with live targets): the
// wizard's drafts and what they send, the start gate (every picked target
// confirmed, every picked account able to log in), the outward summary the
// person confirms and the verdict badges.
// Secrets are write-only: a draft built from a GET never carries one.
import type {
  SecurityAuthProfile,
  SecurityCheckKey,
  SecurityEnvironment,
  SecurityExpected,
  SecurityLane,
  SecurityProfileKind,
  SecurityProfileRole,
  SecurityRunConfig,
  SecurityTarget,
  SecurityVerdict,
  UpsertAuthProfile,
  UpsertSecurityTarget,
} from '../../../lib/api/types';
import { plural } from '../../../lib/plural';
import { lsGet, lsSet } from '../../../lib/storage';
import type { StatusMeta } from './flowModel';

export const CHECKS: { key: SecurityCheckKey; label: string; live?: true }[] = [
  { key: 'sast', label: 'Source analysis' },
  { key: 'deps', label: 'Dependencies' },
  { key: 'secrets', label: 'Secrets' },
  { key: 'iac', label: 'Infrastructure as code' },
  { key: 'dast', label: 'Live checks (route, auth and account matrix)', live: true },
  { key: 'nuclei', label: 'Nuclei templates', live: true },
  { key: 'zap', label: 'ZAP baseline', live: true },
];
const LIVE = new Set(CHECKS.filter((c) => c.live).map((c) => c.key));

export const LANES: { key: SecurityLane; label: string; off?: true }[] = [
  { key: 'access_control', label: 'Access control (IDOR, roles, tenants)' },
  { key: 'auth_session', label: 'Authentication & session' },
  { key: 'injection', label: 'Injection' },
  { key: 'server_side', label: 'Server-side & files' },
  { key: 'exposure', label: 'Exposure & configuration' },
  { key: 'business_logic', label: 'Business logic & races', off: true },
];

export const VERDICT: Record<SecurityVerdict, StatusMeta> = {
  confirmed: { label: 'Confirmed', tone: 'danger' },
  questionable: { label: 'Questionable', tone: 'warning' },
  dismissed: { label: 'Dismissed', tone: 'muted' },
};

export const DEFAULT_EXCLUDES = ['*/logout*', '*/delete*', '*/password*', '*/reset*'];
const SAFE_METHODS = ['GET', 'HEAD', 'OPTIONS'];

/** A fresh set-up: the source checks, the live checks and lanes L1–L5 (they run only with targets), report only. */
export function defaultRunConfig(): SecurityRunConfig {
  return {
    checks: ['sast', 'deps', 'secrets', 'iac', 'dast'],
    lanes: LANES.filter((l) => !l.off).map((l) => l.key),
    targets: [],
    repos: [],
    fix: false,
  };
}

/** Confirmed and not yet expired. */
export function isConfirmed(t: SecurityTarget, now = Date.now()): boolean {
  return !!t.confirmation && Date.parse(t.confirmation.expires_at) > now;
}

export function targetState(t: SecurityTarget, now = Date.now()): StatusMeta {
  if (isConfirmed(t, now)) return { label: 'Confirmed', tone: 'success' };
  return { label: t.confirmation ? 'Confirmation expired' : 'Not confirmed', tone: 'warning' };
}

export function profileState(p: SecurityAuthProfile): StatusMeta {
  if (!p.has_secret) return { label: 'No secret', tone: 'warning' };
  if (!p.last_login) return { label: 'Not tested', tone: 'neutral' };
  return p.last_login.ok ? { label: 'Login works', tone: 'success' } : { label: 'Login failed', tone: 'danger' };
}

/** Why the review cannot start yet, or null. The daemon refuses the same cases; this says it before. */
export function startBlock(cfg: SecurityRunConfig, targets: SecurityTarget[], now = Date.now()): string | null {
  if (!cfg.checks.length && !cfg.targets.length) return 'Pick at least one check.';
  if (!cfg.targets.length && cfg.checks.some((c) => LIVE.has(c))) return 'Live checks need a target: add one, or turn live checks off.';
  const targetById = new Map(targets.map((x) => [x.id, x]));
  for (const rt of cfg.targets) {
    const t = targetById.get(rt.target_id);
    if (!t) return 'A picked target was deleted: pick it again.';
    if (!isConfirmed(t, now)) {
      return t.confirmation ? `The confirmation of ${t.name} expired: confirm it again.` : `${t.name} is not confirmed: review and confirm its addresses.`;
    }
    if (rt.secondary && !rt.primary) return `${t.name}: pick a main account before a second one.`;
    if (rt.primary && rt.primary === rt.secondary) return `${t.name}: the second account must be a different one.`;
    const profileById = new Map(t.profiles.map((x) => [x.id, x]));
    for (const id of [rt.primary, rt.secondary]) {
      if (!id) continue;
      const p = profileById.get(id);
      if (!p) return `${t.name}: a picked account was deleted.`;
      if (!p.has_secret) return `${p.name} on ${t.name} has no secret: enter it.`;
      if (p.last_login && !p.last_login.ok) return `Login failed for ${p.name} on ${t.name}: fix the account and test it again.`;
    }
  }
  return null;
}

/** What the run will send where: one line per target, for the outward-facing confirmation. */
export function outwardLines(cfg: SecurityRunConfig, targets: SecurityTarget[]): string[] {
  const targetById = new Map(targets.map((x) => [x.id, x]));
  return cfg.targets.flatMap((rt) => {
    const t = targetById.get(rt.target_id);
    if (!t) return [];
    const profileById = new Map(t.profiles.map((p) => [p.id, p]));
    const accounts = [rt.primary, rt.secondary].map((id) => (id ? profileById.get(id)?.name : undefined)).filter(Boolean);
    return [
      [
        `${t.name}: ${t.base_url}`,
        t.confirmation ? `→ ${t.confirmation.addresses.join(', ')}` : '',
        t.allowed_methods.join('/'),
        `${t.rate_rps} req/s, ≤ ${t.request_budget} requests`,
        accounts.length ? `as ${accounts.join(', ')}` : 'no account',
      ].filter(Boolean).join(' · '),
    ];
  });
}

/** The config the flow starts with: the targets' repositories when asked, live checks dropped without targets. */
export function runConfig(cfg: SecurityRunConfig, targets: SecurityTarget[], reposFromTargets: boolean): SecurityRunConfig {
  const picked = cfg.targets.map((rt) => targets.find((t) => t.id === rt.target_id)).filter((t): t is SecurityTarget => !!t);
  return {
    ...cfg,
    checks: picked.length ? cfg.checks : cfg.checks.filter((c) => !LIVE.has(c)),
    lanes: picked.length ? cfg.lanes : [],
    repos: reposFromTargets ? [...new Set(picked.map((t) => t.repo_path))] : [],
  };
}

/** The quick strip's one-line summary. */
export function setupSummary(cfg: SecurityRunConfig | null | undefined): string {
  if (!cfg) return 'Static source review: no live targets';
  const n = cfg.targets.length;
  return [n ? plural(n, 'target') : 'No live targets', `${cfg.checks.length} checks`, cfg.fix ? 'fixes confirmed findings' : 'report only'].join(' · ');
}

// ── Targets ───────────────────────────────────────────────────────────────

export interface TargetDraft {
  id: string | null;
  name: string;
  base_url: string;
  repo_path: string;
  environment: SecurityEnvironment;
  unsafe_methods_ok: boolean;
  /** One glob per line. */
  path_excludes: string;
  /** One per line: `HEAD 405 why`. */
  expected: string;
  rate_rps: number;
}

export function targetDraft(t?: SecurityTarget | null): TargetDraft {
  return {
    id: t?.id ?? null,
    name: t?.name ?? '',
    base_url: t?.base_url ?? 'https://',
    repo_path: t?.repo_path ?? '',
    environment: t?.environment ?? 'staging',
    unsafe_methods_ok: t?.unsafe_methods_ok ?? false,
    path_excludes: (t?.path_excludes ?? DEFAULT_EXCLUDES).join('\n'),
    expected: (t?.expected ?? []).map((e) => [e.method, e.status, e.note ?? ''].join(' ').trim()).join('\n'),
    rate_rps: t?.rate_rps ?? 3,
  };
}

/** `HEAD 405 SessionGuard` → `{method, status, note}`; other lines are dropped. */
export function parseExpected(raw: string): SecurityExpected[] {
  return raw.split('\n').flatMap((line) => {
    const m = /^\s*([A-Za-z]+)\s+(\d{3})\b\s*(.*)$/.exec(line);
    return m ? [{ method: m[1].toUpperCase(), status: Number(m[2]), ...(m[3].trim() ? { note: m[3].trim() } : {}) }] : [];
  });
}

const lines = (raw: string): string[] => raw.split('\n').map((s) => s.trim()).filter(Boolean);

export function targetProblem(d: TargetDraft): string | null {
  if (!d.name.trim()) return 'Name the target.';
  if (!d.repo_path.trim()) return 'Pick the repository this target runs.';
  let u: URL;
  try {
    u = new URL(d.base_url.trim());
  } catch {
    return 'Enter the base URL, e.g. https://api.example.com.';
  }
  if (u.username || u.password) return 'The base URL cannot carry credentials: add an account instead.';
  if (u.search || u.hash) return 'The base URL takes no query or fragment.';
  if (u.protocol !== 'https:' && !(u.protocol === 'http:' && d.environment === 'local')) return 'Use https (plain http only for a local target).';
  return null;
}

/** The repository field's suggestions: this workspace's folder first, then the person's other workspaces' (a target may run in any of them). */
export function repoFolders(current: string, workspaces: { root_path: string; archived: boolean }[]): string[] {
  return [...new Set([current, ...workspaces.filter((w) => !w.archived).map((w) => w.root_path)])].filter(Boolean);
}

/** Production: safe methods and 1 req/s, whatever the draft says. */
export function targetUpsert(d: TargetDraft): UpsertSecurityTarget {
  const prod = d.environment === 'production';
  return {
    name: d.name.trim(),
    base_url: d.base_url.trim().replace(/\/+$/, ''),
    repo_path: d.repo_path.trim(),
    environment: d.environment,
    unsafe_methods_ok: prod ? false : d.unsafe_methods_ok,
    path_excludes: lines(d.path_excludes),
    expected: parseExpected(d.expected),
    rate_rps: prod ? 1 : Math.min(20, Math.max(1, Math.round(d.rate_rps) || 3)),
  };
}

/** The host name without a port: what the daemon compares a typed production host with. */
export const hostOf = (baseUrl: string): string => {
  try {
    return new URL(baseUrl).hostname;
  } catch {
    return baseUrl;
  }
};

/** A production host is confirmed only by typing its name. */
export function typedHostOk(t: Pick<SecurityTarget, 'base_url' | 'environment'>, typed: string): boolean {
  return t.environment !== 'production' || typed.trim().toLowerCase() === hostOf(t.base_url).toLowerCase();
}

export const methodsLabel = (t: Pick<SecurityTarget, 'unsafe_methods_ok'>): string =>
  t.unsafe_methods_ok ? 'All methods' : SAFE_METHODS.join(', ');

// ── Accounts ──────────────────────────────────────────────────────────────

export interface ProfileDraft {
  id: string | null;
  name: string;
  role: SecurityProfileRole;
  kind: SecurityProfileKind;
  method: string;
  path: string;
  content_type: 'application/json' | 'application/x-www-form-urlencoded';
  body_template: string;
  /** One per line: `name=value` (not secret). */
  vars: string;
  extract_from: 'json' | 'header' | 'cookie';
  extract_name: string;
  inject_as: 'bearer' | 'header' | 'cookie';
  inject_name: string;
  /** Write-only: always empty in a draft built from the server. */
  username: string;
  password: string;
  value: string;
  has_secret: boolean;
  username_hint: string | null;
}

/** A draft from a GET (or a new one). The secret fields start EMPTY: the
 *  server never returns them, and nothing here copies the hint into a field. */
export function profileDraft(p?: SecurityAuthProfile | null, role: SecurityProfileRole = 'primary'): ProfileDraft {
  const l = p?.login;
  return {
    id: p?.id ?? null,
    name: p?.name ?? '',
    role: p?.role ?? role,
    kind: p?.kind ?? 'login',
    method: l?.method ?? 'POST',
    path: l?.path ?? '/',
    content_type: l?.content_type ?? 'application/json',
    body_template: l?.body_template ?? '{"username":"{{username}}","password":"{{password}}"}',
    vars: Object.entries(l?.vars ?? {}).map(([k, v]) => `${k}=${v}`).join('\n'),
    extract_from: l?.extract.from ?? 'json',
    extract_name: l?.extract.name ?? '$.token',
    inject_as: p?.inject.as ?? 'bearer',
    inject_name: p?.inject.name ?? '',
    username: '',
    password: '',
    value: '',
    has_secret: p?.has_secret ?? false,
    username_hint: p?.username_hint || null,
  };
}

export function profileProblem(d: ProfileDraft): string | null {
  if (!d.name.trim()) return 'Name the account, e.g. alice.';
  if (d.inject_as !== 'bearer' && !d.inject_name.trim()) return `Name the ${d.inject_as} the credential goes in.`;
  if (d.kind === 'login') {
    if (!d.path.startsWith('/') || d.path.startsWith('//')) return 'The login path starts with one / (a path on the target).';
    if (!d.body_template.includes('{{password}}')) return 'The login body needs {{password}}.';
    if (!d.extract_name.trim()) return 'Say where the token comes back.';
    const typed = d.username || d.password;
    if ((!d.has_secret || typed) && !(d.username && d.password)) return 'Enter the username and the password.';
  } else if (!d.has_secret && !d.value) return 'Enter the token or header value.';
  return null;
}

/** The request body; `secret` only when the person typed one (omitted = keep the stored one). */
export function profileUpsert(d: ProfileDraft): UpsertAuthProfile {
  const login = d.kind === 'login';
  const out: UpsertAuthProfile = {
    name: d.name.trim(),
    role: d.role,
    kind: d.kind,
    login: login
      ? {
          method: d.method.trim().toUpperCase() || 'POST',
          path: d.path.trim(),
          content_type: d.content_type,
          body_template: d.body_template,
          vars: Object.fromEntries(lines(d.vars).flatMap((l) => {
            const i = l.indexOf('=');
            return i > 0 ? [[l.slice(0, i).trim(), l.slice(i + 1).trim()]] : [];
          })),
          extract: { from: d.extract_from, name: d.extract_name.trim() },
        }
      : null,
    inject: { as: d.inject_as, name: d.inject_as === 'bearer' ? '' : d.inject_name.trim() },
  };
  if (login && d.username && d.password) out.secret = { username: d.username, password: d.password };
  if (!login && d.value) out.secret = { value: d.value };
  return out;
}

// ── A form while its object changes elsewhere ─────────────────────────────

/** What an open form says: its target or account was changed or deleted in another window. */
export type FormNote = 'changed' | 'deleted' | null;

/** An open form after its object was read again (`before` / `after`: the drafts
 *  of the two saved versions). An untouched form takes the new version; typed
 *  text stays with a note; a deleted object's form makes it again. */
export function followDraft<D extends { id: string | null }>(draft: D, note: FormNote, before: D | null, after: D | null): { draft: D; note: FormNote } {
  if (!draft.id) return { draft, note };
  if (!after) return { draft: { ...draft, id: null }, note: 'deleted' };
  const is = (d: D): string => JSON.stringify(d);
  if (before && is(before) === is(after)) return { draft, note };
  if (is(draft) === is(after)) return { draft, note: null };
  return before && is(draft) === is(before) ? { draft: after, note: null } : { draft, note: 'changed' };
}

// ── Kept set-up ───────────────────────────────────────────────────────────

/** The wizard as the person left it, per workspace: step, set-up and
 *  half-filled forms survive closing it, another page, a reload and a restart.
 *  Storage never holds a secret: an account form's secret fields live in
 *  memory only (this page load). */
export interface KeptSetup {
  step: number;
  cfg: SecurityRunConfig;
  reposFromTargets: boolean;
  targetForm: TargetDraft | null;
  profileForm: { targetId: string; draft: ProfileDraft } | null;
}

const keptKey = (workspaceId: string): string => `otto.securityReview.setup.${workspaceId}`;
const keptInMemory = new Map<string, KeptSetup>();

export function keptSetup(workspaceId: string): KeptSetup | null {
  const live = keptInMemory.get(workspaceId);
  if (live) return structuredClone(live);
  try {
    const s = safeJsonParse<Partial<KeptSetup> | null>(lsGet(keptKey(workspaceId)), null);
    if (!s) return null;
    return { step: s.step ?? 0, cfg: { ...defaultRunConfig(), ...s.cfg }, reposFromTargets: !!s.reposFromTargets, targetForm: s.targetForm ?? null, profileForm: s.profileForm ?? null };
  } catch {
    return null;
  }
}

export function keepSetup(workspaceId: string, s: KeptSetup): void {
  keptInMemory.set(workspaceId, structuredClone(s));
  const profileForm = s.profileForm && { ...s.profileForm, draft: { ...s.profileForm.draft, username: '', password: '', value: '' } };
  lsSet(keptKey(workspaceId), JSON.stringify({ ...s, profileForm }));
}
