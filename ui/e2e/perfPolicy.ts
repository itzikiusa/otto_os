import { ROUTE, type Stop } from './perfNavigation.ts';

export interface PerformanceException {
  component: Stop;
  profile: string;
  opened: string;
  expires: string;
  issue: string;
  evidence: string;
  reason: string;
}

const DAY = 86_400_000;
function day(value: string): number {
  const at = Date.parse(value);
  if (!Number.isFinite(at) || new Date(at).toISOString().slice(0, 10) !== value) {
    throw new Error('Performance exceptions require a UTC date (YYYY-MM-DD)');
  }
  return at;
}

/** Only the repeat navigation budget has exceptions. Never skip a sample,
 *  an existing test, a missing element, a request or DOM count assertion. */
export function navigationExceptions(input: unknown, profile: string, now = Date.now()): Map<Stop, PerformanceException> {
  if (!Array.isArray(input)) throw new Error('Expected an array of navigation exceptions');
  const matches = new Map<Stop, PerformanceException>();
  const seen = new Set<string>();
  for (const item of input as PerformanceException[]) {
    if (!item || !ROUTE.includes(item.component) ||
        !/^(darwin|linux)-(arm64|x64)-(webkit|chromium)-(dev|preview)-(debug|release)$/.test(item.profile) ||
        typeof item.reason !== 'string' || item.reason.trim().length < 12 ||
        !/^https:\/\/github\.com\/[\w.-]+\/[\w.-]+\/issues\/[1-9]\d*$/.test(item.issue) ||
        !/^https:\/\/github\.com\/[\w.-]+\/[\w.-]+\/actions\/runs\/[1-9]\d*\/artifacts\/[1-9]\d*$/.test(item.evidence)) {
      throw new Error('A timing exception needs one component, exact profile, reason, issue and run artifact');
    }
    const opened = day(item.opened);
    const expires = day(item.expires);
    if (opened > now || expires <= now || expires - opened > 14 * DAY) {
      throw new Error('Invalid or expired performance exception for ' + item.component);
    }
    const key = item.component + '-' + item.profile;
    if (seen.has(key)) throw new Error('Duplicate performance exception for ' + key);
    seen.add(key);
    if (item.profile === profile) matches.set(item.component, item);
  }
  return matches;
}

export function distribution(values: number[]) {
  if (!values.length || values.some(ms => !Number.isFinite(ms) || ms < 0)) throw new Error('Invalid or missing timing');
  const sorted = values.slice().sort((a, b) => a - b);
  const rank = (p: number) => sorted[Math.ceil(p * sorted.length) - 1];
  return { n: values.length, p50: rank(0.5), p95: rank(0.95), max: rank(1) };
}

export function assessNavigation(component: Stop, samples: number[], limit: number, exceptions: Map<Stop, PerformanceException>) {
  if (!Number.isFinite(limit) || limit <= 0 || samples.length !== 30) throw new Error('Incomplete navigation budget or sample set');
  const stats = distribution(samples);
  const slow = samples.flatMap((ms, i) => ms > limit ? [{ trial: i + 1, ms }] : []);
  const exception = slow.length ? exceptions.get(component) : undefined;
  return { component, metric: 'warm-header-ms', limit, stats, slow, exception,
    status: !slow.length ? 'passed' : exception ? 'excepted' : 'failed' };
}
