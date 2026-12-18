// Helpers for LearningsView tags and reference chips.
// `refHref` enforces http(s) schemes (stripping control/whitespace chars first)
// so AI-suggested or imported learning refs can never produce javascript:/data: links.

import { safeJsonParseResult } from '../../lib/safeJson.ts';

export interface LearningRef {
  type: string;
  ref: string;
  label?: string;
}

export function parseLearningTags(tags: string): string[] {
  return tags
    ? tags
        .split(',')
        .map((t) => t.trim())
        .filter(Boolean)
    : [];
}

export function parseLearningRefs(refsJson: string): LearningRef[] {
  return checkLearningRefs(refsJson).rows;
}

export function learningRefHref(r: LearningRef): string | null {
  if (r.type !== 'url' && r.type !== 'jira' && r.type !== 'confluence') return null;
  const raw = (r.ref ?? '').trim();
  // eslint-disable-next-line no-control-regex
  const probe = raw.replace(/[\u0000-\u0020\u007f-\u00a0\s]/g, '').toLowerCase();
  return /^https?:\/\//.test(probe) ? raw : null;
}

export function learningRefClass(type: string): string {
  switch (type) {
    case 'jira': return 'ref-jira';
    case 'confluence': return 'ref-confluence';
    case 'url': return 'ref-url';
    default: return 'ref-other';
  }
}

/** Keep invalid advanced input editable. Never turn malformed JSON into [] on save. */
export function checkLearningRefs(value: string): { rows: LearningRef[]; error: string } {
  const parsed = safeJsonParseResult<unknown>(value.trim() || '[]');
  if (!parsed.ok) return { rows: [], error: 'Check the JSON syntax or clear the field.' };
  const rows = parsed.value;
  if (!Array.isArray(rows) || rows.some(r => !r || typeof r !== 'object' || Array.isArray(r) ||
    typeof r.type !== 'string' || typeof r.ref !== 'string' || (r.label != null && typeof r.label !== 'string'))) {
    return { rows: [], error: 'Use an array of objects with type, ref and an optional label.' };
  }
  const invalid = rows.findIndex(r => !r.type.trim() || !r.ref.trim() || (r.type === 'url' && !learningRefHref(r)));
  return { rows, error: invalid < 0 ? '' : `Check reference ${invalid + 1}. Enter a type and reference. URLs must start with http:// or https://.` };
}
