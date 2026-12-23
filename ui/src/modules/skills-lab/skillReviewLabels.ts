// Wording and tones of a skill review's report (SkillReviewPanel).
import type { BadgeTone } from '../../lib/status';

/** "spec_compliance" → "Spec compliance" (scorecard areas are snake_case ids). */
export function areaLabel(a: string): string {
  const t = a.replace(/_/g, ' ').trim();
  return t.charAt(0).toUpperCase() + t.slice(1);
}

export function verdictClass(v: string): string {
  if (v === 'Ready') return 'verdict-ready';
  if (v === 'Ready with fixes') return 'verdict-fixes';
  return 'verdict-block';
}

// Review severity → the shared Badge tone + wording (lib/labels severityLabel).
const SEV_TONE: Record<string, BadgeTone> = { critical: 'bad', high: 'bad', medium: 'warn', low: 'info' };
export function sevTone(sev: string): BadgeTone {
  return SEV_TONE[sev.toLowerCase()] ?? 'neutral';
}
