import { formatNumber, getDateTimeFormat } from '../../lib/intlCache.ts';
// Wording for the Usage page's "Remaining" section (GET /usage/limits): one
// row per provider login, one bar per window. Pure (no Svelte imports), so
// `node --test` can load it.
//
// The rule this file keeps: a percent is only ever shown next to its age.
// A fresh snapshot reads "87% left"; a stale one "was 87% left 3 h ago" (never
// as the state now); a window that reset after the snapshot shows no percent.
import type { AccountLimits, ClaudeCheck, WindowLimit } from '../../lib/api/types/usage-limits';
import { usageProviderLabel } from './providerCoverage.ts';
import { pluralNoun } from '../../lib/plural.ts';

const MIN = 60_000;
const HOUR = 60 * MIN;
const DAY = 24 * HOUR;

/** "3 d 4 h", "2 h 5 min", "12 min", "<1 min" for a positive span. */
export function formatSpan(ms: number): string {
  if (!Number.isFinite(ms) || ms < MIN) return '<1 min';
  const d = Math.floor(ms / DAY);
  const h = Math.floor((ms % DAY) / HOUR);
  const m = Math.floor((ms % HOUR) / MIN);
  if (d > 0) return h > 0 ? `${d} d ${h} h` : `${d} d`;
  if (h > 0) return m > 0 ? `${h} h ${m} min` : `${h} h`;
  return `${m} min`;
}

function ms(iso: string | null | undefined): number | null {
  if (!iso) return null;
  const t = Date.parse(iso);
  return Number.isNaN(t) ? null : t;
}

/** "resets in 3 d 4 h" / "reset 2 h ago" / "" when the CLI gave no time. */
export function resetText(w: Pick<WindowLimit, 'resets_at'>, now: number): string {
  const at = ms(w.resets_at);
  if (at === null) return '';
  return at > now ? `resets in ${formatSpan(at - now)}` : `reset ${formatSpan(now - at)} ago`;
}

/** "just now" / "5 min ago" / "3 h ago" for the snapshot's age. */
export function ageText(takenAt: string | null | undefined, now: number): string {
  const at = ms(takenAt);
  if (at === null) return '';
  const span = now - at;
  return span < MIN ? 'just now' : `${formatSpan(span)} ago`;
}

/** The snapshot is old: by the server's verdict, or by the clock since the
 *  page loaded (a tab left open must not keep calling an old reading fresh). */
export function isStale(a: Pick<AccountLimits, 'status' | 'taken_at'>, staleAfterSecs: number, now: number): boolean {
  if (a.status === 'stale') return true;
  if (a.status !== 'ok') return false;
  const at = ms(a.taken_at);
  return at !== null && now - at > staleAfterSecs * 1000;
}

/** A secondary model bucket may come from an older snapshot than its login. */
export function windowStale(w: WindowLimit, staleAfterSecs: number, now: number): boolean {
  const t = ms(w.observed_at);
  return t !== null && now - t >= staleAfterSecs * 1000;
}

/** A window's reset passed (on the server or since the page loaded). */
export function windowReset(w: WindowLimit, now: number): boolean {
  if (w.reset_since_snapshot) return true;
  const at = ms(w.resets_at);
  return at !== null && at <= now;
}

/** Show "Limit reached": while an exhausted window has not passed its reset
 *  (even on an older reading), or as a fallback on a fresh reading for
 *  providers that do not report exhausted windows / reset times. Once every
 *  exhausted window has reset, stop claiming new turns are blocked even if the
 *  snapshot itself is still fresh. */
export function limitReachedShown(a: Pick<AccountLimits, 'limit_reached' | 'windows'>, stale: boolean, now: number): boolean {
  if (!a.limit_reached) return false;
  const exhausted = a.windows.filter((w) => w.left_percent === 0 || w.used_percent === 100);
  if (exhausted.some((w) => !windowReset(w, now) && (!stale || ms(w.resets_at) !== null))) {
    return true;
  }
  if (exhausted.length > 0 && exhausted.every((w) => windowReset(w, now))) {
    return false;
  }
  if (stale) return false;
  if (a.windows.length > 0 && a.windows.every((w) => windowReset(w, now))) {
    return false;
  }
  return true;
}

/** The percent line for one window. */
export function windowText(w: WindowLimit, stale: boolean, takenAt: string | null, now: number): string {
  if (windowReset(w, now)) {
    const reset = ms(w.resets_at);
    const observed = ms(w.observed_at ?? takenAt);
    const clock = getDateTimeFormat(undefined, {
      month: 'short', day: 'numeric', hour: 'numeric', minute: '2-digit', timeZoneName: 'short',
    });
    return [
      'Reset since the last reading · awaiting refresh',
      reset === null ? 'Reset time unavailable' : 'Reported reset ' + clock.format(reset),
      observed === null ? 'Observation time unavailable' : 'Last observed ' + clock.format(observed),
    ].join(' · ');
  }
  if (w.left_percent === null) return 'Allowance not reported';
  const line = percentLine(w, stale, takenAt, now);
  if (w.active === false) return `${line} · not in effect now`;
  const pace = w.pace;
  const reset = ms(w.resets_at);
  const observed = ms(w.observed_at ?? takenAt);
  const start = ms(pace?.since);
  if (stale || !pace || observed === null || observed > now || start === null || observed <= start || reset === null) return line;
  const hours = (reset - observed) / HOUR;
  const left = w.left_percent;
  const estimate = (rate: number) => Math.max(0, left - rate * hours);
  const n = (x: number) => formatNumber(x, { maximumFractionDigits: 1 });
  const low = n(estimate(pace.fast)), high = n(estimate(pace.slow));
  const range = low === high ? low : `${low}–${high}`;
  const risk = estimate(pace.fast) === 0 && left > 0 ? ' · May run out before reset' : '';
  return `${line} · ${n(pace.points_per_hour)} points/h over ${formatSpan(observed - start)} · Est. ${range}% left at reset${risk}`;
}

function leftText(n: number): string {
  return n > 0 && n < 1 ? '<1%' : `${Math.round(n)}%`;
}

function percentLine(w: WindowLimit, stale: boolean, takenAt: string | null, now: number): string {
  if (w.left_percent === null) return '';
  const left = `${leftText(w.left_percent)} left`;
  const reset = resetText(w, now);
  if (stale) {
    const age = ageText(takenAt, now);
    return [age ? `was ${left} ${age}` : `was ${left} (old reading)`, reset].filter(Boolean).join(' · ');
  }
  return [left, reset].filter(Boolean).join(' · ');
}

/** Bar tone by what is left: under 10% danger, under 25% warning. */
export function barTone(leftPercent: number | null): 'danger' | 'warning' | 'ok' {
  if (leftPercent === null) return 'ok';
  if (leftPercent < 10) return 'danger';
  if (leftPercent < 25) return 'warning';
  return 'ok';
}

const PROVIDERS: Record<string, string> = { codex: 'Codex', claude: 'Claude', agy: 'Antigravity', grok: 'Grok', muse: 'Muse' };

/** A login's short name; any other provider gets the shared registry's. */
export function providerName(p: string): string {
  return PROVIDERS[p] ?? usageProviderLabel(p);
}

/** "Pro", "Plus", "Max 20x" — the CLI's plan id, capitalised. */
export function planLabel(plan: string | null): string {
  if (!plan) return '';
  return plan.charAt(0).toUpperCase() + plan.slice(1).replace(/_/g, ' ');
}

/** "Credits: 62,500" / "Credits: unlimited" / "" when none. */
export function creditsText(c: AccountLimits['credits']): string {
  if (!c) return '';
  if (c.unlimited) return 'Credits: unlimited';
  if (!c.has_credits) return '';
  const n = Number(c.balance);
  if (c.balance === null || !Number.isFinite(n)) return 'Credits available';
  return `Credits: ${formatNumber(n, { maximumFractionDigits: 2 }, 'en-US')}`;
}

/** The login's main allowance (the windows every model shares) is used up but
 *  it has credits, so turns go on and draw on them (Codex). */
export function usingCredits(a: Pick<AccountLimits, 'windows' | 'credits'>, now: number): boolean {
  const c = a.credits;
  const balance = c?.balance == null ? NaN : Number(c.balance);
  if (!c || !(c.unlimited || (c.has_credits && !(balance <= 0)))) return false;
  return a.windows.some((w) => windowGroup(w) === '' && isExhausted(w, now));
}

/** The credits line: "Weekly limit reached — now using credits · Credits:
 *  62,166.99 (read 2 min ago)" while they are being spent, else the balance,
 *  with its age once the reading is old. '' when the login has none. */
export function creditsLine(a: Pick<AccountLimits, 'windows' | 'credits' | 'taken_at'>, stale: boolean, now: number): string {
  const credits = creditsText(a.credits);
  if (!credits) return '';
  const age = ageText(a.taken_at, now);
  if (!stale && usingCredits(a, now)) {
    const hit = a.windows.filter((w) => windowGroup(w) === '' && isExhausted(w, now)).map((w) => w.name);
    const what = `${hit.join(' and ')} ${pluralNoun(hit.length, 'limit')} reached`;
    return `${what} — now using credits · ${credits}${age ? ` (read ${age})` : ''}`;
  }
  return stale && age ? `${credits} (read ${age})` : credits;
}

/** Screen-reader name for one bar. */
export function meterLabel(a: Pick<AccountLimits, 'label' | 'provider'>, w: WindowLimit, text: string): string {
  return `${providerName(a.provider)} ${a.label}, ${w.name}: ${text}`;
}

/** "5h" / "7d" / "30d" for a window's length, else its own name. */
export function windowShort(w: Pick<WindowLimit, 'name' | 'window_minutes'>): string {
  const m = w.window_minutes;
  if (!m) return w.name;
  if (m % 1440 === 0) return `${m / 1440}d`;
  if (m % 60 === 0) return `${m / 60}h`;
  return `${m}m`;
}

/** The status meter for one provider: its tightest window (most used) on a
 *  fresh reading — "5h 62%" — the tone (warning at ≥ 80 % used, danger at
 *  ≥ 95 %), and one tooltip line per window with its reset. When only some
 *  model groups are at their limit (`partial`), the meter shows the tightest
 *  window that can still run, never at less than a warning, and `atLimit`
 *  names the groups that wait. The login is the named Otto account the
 *  session runs on (`accountId`, its `meta.account_id`), else the CLI's
 *  default login — never another login of the same provider. Null when that
 *  login has no fresh numbers. */
export function providerMeter(
  accounts: readonly AccountLimits[],
  provider: string,
  staleAfterSecs: number,
  now: number,
  accountId: string | null = null,
): { short: string; used: number; tone: 'danger' | 'warning' | 'ok'; lines: string[]; partial: boolean; atLimit: string[] } | null {
  const a = accounts.find((x) => x.provider === provider && (accountId ? x.account_id === accountId : x.source === 'default'));
  if (a?.status !== 'ok' || isStale(a, staleAfterSecs, now)) return null;
  const fresh = { ...a, windows: a.windows.filter((w) => !windowStale(w, staleAfterSecs, now)) };
  const summary = limitSummary(fresh, false, now);
  const partial = summary.kind === 'partial';
  const pool = partial ? summary.available.flatMap((g) => g.windows) : fresh.windows;
  const live = pool.filter((w) => w.active !== false && !windowReset(w, now) && w.used_percent !== null);
  if (live.length === 0) return null;
  const top = live.reduce((x, y) => ((y.used_percent ?? 0) > (x.used_percent ?? 0) ? y : x));
  const raw = top.used_percent ?? 0;
  const used = raw >= 99.5 && raw < 100 ? Math.min(99.9, Math.round(raw * 10) / 10) : Math.round(raw);
  const tone = used >= 95 ? 'danger' : used >= 80 || partial ? 'warning' : 'ok';
  const lines = [`${providerName(a.provider)} · ${a.label}`, ...(summary.text ? [summary.text] : []), ...(usingCredits(fresh, now) ? [creditsLine(fresh, false, now)] : []),
    ...a.windows.map((w) => `${w.name}: ${windowText(w, windowStale(w, staleAfterSecs, now), w.observed_at ?? a.taken_at, now)}`)];
  return { short: windowShort(top), used, tone, lines, partial, atLimit: summary.blocked.map((g) => g.name) };
}

// ── Model groups: partial vs full limit ─────────────────────────────────────
// A login's windows come in model groups: Antigravity's "Gemini Models · 5-hour"
// / "Claude and GPT models · Weekly", Codex's "Codex Spark · 5-hour", Claude's
// "Weekly · Opus". A window with no " · " belongs to the login's main group,
// whose limits apply to every model. One exhausted group must not read as
// "everything is blocked" while another group still has quota.

const WINDOW_WORDS = new Set(['5-hour', 'Weekly', 'Monthly', 'Daily', 'Hourly']);

/** The model group a window belongs to; '' for the login's main group. */
export function windowGroup(w: Pick<WindowLimit, 'name'>): string {
  const i = w.name.indexOf(' · ');
  if (i < 0) return '';
  const head = w.name.slice(0, i);
  return WINDOW_WORDS.has(head) ? w.name.slice(i + 3) : head;
}

/** "Gemini Models"; the main group reads "All models". */
export function groupName(group: string): string {
  return group || 'All models';
}

export interface LimitGroup {
  name: string;
  /** An enforced window of this group is at 0 % and has not reset. */
  exhausted: boolean;
  /** When all exhausted windows in this group have reset, if known. */
  resetAt: number | null;
  /** "resets in 2 h 34 min" ('' when unknown). */
  reset: string;
  /** "5h at limit (resets in 2 h 34 min) · 50% weekly" — which window hit 0% plus any remaining window. */
  blockedDetail: string;
  /** "98% 5h, 18% weekly" — what is left in the group's live windows. */
  left: string;
  windows: WindowLimit[];
}

const isExhausted = (w: WindowLimit, now: number): boolean =>
  w.active !== false && !windowReset(w, now) && (w.left_percent === 0 || w.used_percent === 100);

const shortLen = (w: WindowLimit): string => (w.window_minutes === 7 * 1440 ? 'weekly' : windowShort(w));

/** The login's windows by model group, in first-seen order. */
export function limitGroups(a: Pick<AccountLimits, 'windows'>, now: number): LimitGroup[] {
  const by = new Map<string, WindowLimit[]>();
  for (const w of a.windows) {
    const g = windowGroup(w);
    let bucket = by.get(g);
    if (!bucket) { bucket = []; by.set(g, bucket); }
    bucket.push(w);
  }
  return [...by].map(([g, windows]) => {
    const hit = windows.filter((w) => isExhausted(w, now));
    // Resetting the 5-hour window does not lift an exhausted weekly cap.
    const resetAt = hit.reduce<number | null>((latest, w) => {
      const at = ms(w.resets_at);
      return latest === null || at === null ? null : Math.max(latest, at);
    }, hit.length ? now : null);
    const live = windows.filter((w) => w.active !== false && !windowReset(w, now) && w.left_percent !== null);
    const reset = resetAt === null ? '' : `resets in ${formatSpan(resetAt - now)}`;
    const hitNames = hit.map((w) => shortLen(w)).join(', ');
    const remaining = live.filter((w) => !isExhausted(w, now)).map((w) => `${leftText(w.left_percent ?? 0)} ${shortLen(w)}`).join(', ');
    const head = hitNames ? `${hitNames} at limit${reset ? ` (${reset})` : ''}` : reset || 'waiting for the reset';
    return {
      name: groupName(g),
      exhausted: hit.length > 0,
      resetAt,
      reset,
      blockedDetail: remaining ? `${head} · ${remaining}` : head,
      left: live.map((w) => `${leftText(w.left_percent ?? 0)} ${shortLen(w)}`).join(', '),
      windows,
    };
  });
}

export interface LimitSummary {
  /** none: nothing blocked; full: new turns wait; partial: some model groups wait. */
  kind: 'none' | 'full' | 'partial';
  blocked: LimitGroup[];
  available: LimitGroup[];
  /** The banner line for the card ('' for none). */
  text: string;
}

/** Whether the login is fully blocked, partly (some model groups), or not:
 *  full only when the main group or every group is exhausted. Not blocked
 *  while it runs on credits (`creditsLine` says so). */
export function limitSummary(
  a: Pick<AccountLimits, 'limit_reached' | 'windows'> & Partial<Pick<AccountLimits, 'credits'>>,
  stale: boolean,
  now: number,
): LimitSummary {
  if (!limitReachedShown(a, stale, now) || usingCredits({ windows: a.windows, credits: a.credits ?? null }, now)) {
    return { kind: 'none', blocked: [], available: [], text: '' };
  }
  const groups = limitGroups(a, now);
  const blocked = groups.filter((g) => g.exhausted);
  const available = groups.filter((g) => !g.exhausted && !!g.left);
  const mainHit = blocked.find((g) => g.name === groupName(''));
  if (blocked.length === 0 || blocked.length === groups.length || mainHit) {
    // Independent model groups can resume separately, in any order. A
    // shared limit always has to clear before any model can run.
    const first = mainHit ?? blocked.reduce<LimitGroup | undefined>((best, g) =>
      g.resetAt !== null && g.resetAt < (best?.resetAt ?? Infinity) ? g : best, undefined);
    const reset = first?.reset;
    return {
      kind: 'full',
      blocked: blocked.length ? blocked : groups,
      available: [],
      text: `Limit reached — new turns wait for the reset${reset ? ` (${reset})` : ''}.`,
    };
  }
  const who = blocked.map((g) => (g.reset ? `${g.name} (${g.reset})` : g.name)).join(', ');
  if (stale) return { kind: 'partial', blocked, available, text: `Last reading showed a limit for ${who}.` };
  if (!available.length) return { kind: 'partial', blocked, available, text: `Limit reached for ${who}.` };
  const still = available.map((g) => (g.left ? `${g.name} (${g.left})` : g.name)).join(', ');
  return { kind: 'partial', blocked, available, text: `Limit reached for ${who} — ${still} still available.` };
}

export interface BreakdownEntry {
  /** "Antigravity · Gemini Models" (the login label when a provider has several). */
  who: string;
  /** "resets in 2 h 34 min" (at limit) / "98% 5h, 18% weekly" (available). */
  detail: string;
}

/** Every login's model groups, split into at-limit, available, and stale
 *  (older readings — always paired with their age) for the status meter's
 *  breakdown. A fully blocked fresh login lists only its exhausted groups
 *  (its other groups cannot run either). */
export function limitsBreakdown(
  accounts: readonly AccountLimits[],
  staleAfterSecs: number,
  now: number,
): { atLimit: BreakdownEntry[]; available: BreakdownEntry[]; stale: BreakdownEntry[] } {
  const atLimit: BreakdownEntry[] = [];
  const available: BreakdownEntry[] = [];
  const stale: BreakdownEntry[] = [];
  const withWins = accounts.filter((a) => a.status !== 'unknown' && a.windows.length > 0);
  const byProvider = new Map<string, number>();
  for (const a of withWins) byProvider.set(a.provider, (byProvider.get(a.provider) ?? 0) + 1);
  for (const a of withWins) {
    const base = (byProvider.get(a.provider) ?? 0) > 1 ? `${providerName(a.provider)} ${a.label}` : providerName(a.provider);
    const old = isStale(a, staleAfterSecs, now);
    const groups = limitGroups(a, now);
    const one = groups.length === 1;
    if (old) {
      const age = ageText(a.taken_at, now) || 'old reading';
      for (const g of groups) {
        if (g.left) stale.push({ who: one ? base : `${base} · ${g.name}`, detail: `${g.left} · ${age}` });
      }
      continue;
    }
    const s = limitSummary(a, false, now);
    for (const g of s.kind === 'none' ? [] : s.blocked) {
      atLimit.push({ who: one && s.kind === 'full' ? base : `${base} · ${g.name}`, detail: g.blockedDetail });
    }
    if (s.kind === 'full') continue;
    for (const g of s.kind === 'partial' ? s.available : groups) {
      if (!g.left) continue;
      const detail = g.name === groupName('') && usingCredits(a, now) ? 'Using credits' : g.left;
      available.push({ who: one ? base : `${base} · ${g.name}`, detail });
    }
  }
  return { atLimit, available, stale };
}

/** The daemon reuses a Claude check for 5 minutes (limits/cli.rs CHECK_TTL). */
export const CHECK_TTL_MS = 5 * MIN;

/** An opted-in Claude login whose last check is missing or older than the
 *  daemon's cache — the page asks for one on load. */
export function checkDue(c: ClaudeCheck | null | undefined, now: number): boolean {
  if (!c?.enabled || c.checking) return false;
  const at = ms(c.checked_at);
  return at === null || now - at >= CHECK_TTL_MS;
}

/** Whether the open page should start a check on its own now. Re-asked on
 *  every 60 s poll, so an opted-in row never goes Stale while the page is
 *  open: due by the daemon's clock (`checkDue`), the tab visible, and no
 *  automatic attempt of ours within the cache window — a run that failed
 *  before the daemon recorded it (offline, refused) is not retried every
 *  poll, so the promise in `CHECK_CONFIRM` holds either way. */
export function autoCheckDue(
  c: ClaudeCheck | null | undefined,
  now: number,
  lastAutoAt: number | null,
  hidden: boolean,
): boolean {
  if (hidden || !checkDue(c, now)) return false;
  return lastAutoAt === null || now - lastAutoAt >= CHECK_TTL_MS;
}

/** The line under a Claude row's switch. */
export function checkStatusText(c: ClaudeCheck | null | undefined, busy: boolean, now: number): string {
  if (!c?.enabled) return 'Off — Otto never asks Anthropic for this login.';
  if (busy || c.checking) return 'Checking with Anthropic…';
  if (c.error) return `Last check failed: ${c.error}`;
  const age = ageText(c.checked_at, now);
  return age ? `Checked ${age}` : 'Not checked yet';
}

/** What the switch's confirmation says: what runs, where it goes, what is read. */
export const CHECK_CONFIRM =
  'Otto will run this login’s own claude CLI and ask it for plan usage. The CLI sends that request to Anthropic with its own sign-in; Otto does not read the login. Otto checks at most once every 5 minutes, and only while the Usage page is open on screen. You can turn this off at any time.';
