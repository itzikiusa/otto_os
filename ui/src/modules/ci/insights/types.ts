// Shared Pass 5 CI attempt & revision provenance binding types.
// Every Pass 5 insight report carries an explicit `AttemptRevisionBinding` so
// callers switching between builds of different commits (or failed vs retried
// attempts) can always confirm the displayed evidence belongs to the selected
// attempt and revision.

export interface AttemptRevisionBinding {
  readonly buildId: string;
  readonly revision: string;
  readonly attempt: number;
  readonly provider?: 'github_actions' | 'jenkins';
}

export function shortRev(revision?: string | null): string {
  const s = revision?.trim();
  if (!s) return 'unknown';
  return s.slice(0, 8);
}

export function matchesBinding(
  binding: AttemptRevisionBinding,
  revision: string,
  attempt: number,
): boolean {
  return binding.revision === revision && binding.attempt === attempt;
}

export function medianNumber(values: readonly number[]): number {
  if (values.length === 0) return 0;
  const sorted = [...values].sort((a, b) => a - b);
  const mid = Math.floor(sorted.length / 2);
  return sorted.length % 2 === 1
    ? sorted[mid]
    : Math.round((sorted[mid - 1] + sorted[mid]) / 2);
}

const SECRET_KEY_RE = /(?:token|secret|password|passwd|api[_-]?key|private[_-]?key|credential|auth|cookie|bearer)/i;
const SECRET_VALUE_RE = /\b(?:gh[pousr]_[A-Za-z0-9_]{20,}|github_pat_[A-Za-z0-9_]{20,}|sk-[A-Za-z0-9_-]{20,}|AKIA[0-9A-Z]{16}|Bearer\s+\S+)\b/gi;

export function isSecretKeyName(key: string): boolean {
  return SECRET_KEY_RE.test(key);
}

export function sanitizeSecretValue(key: string, value: string): { value: string; redacted: boolean } {
  if (isSecretKeyName(key) && value.length > 0 && value !== '[redacted]') {
    return { value: '[redacted]', redacted: true };
  }
  const hits = value.match(SECRET_VALUE_RE);
  if (hits && hits.length > 0) {
    return { value: value.replace(SECRET_VALUE_RE, '[redacted]'), redacted: true };
  }
  return { value, redacted: false };
}

export function stripAnsiSequences(raw: string): { text: string; removedCount: number } {
  const ansiRe = /\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\)|[@-Z\\-_])/g;
  let removedCount = 0;
  const text = raw.replace(ansiRe, () => {
    removedCount++;
    return '';
  });
  return { text: text.replace(/\r/g, ''), removedCount };
}
