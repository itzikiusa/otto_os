// The dim line under a note's title: what it is, its tags, its status and
// owner, whether anyone checked it, when it was last updated and what it still
// lacks — and which of those stay when the line is too narrow for all. Pure.
import { formatDate } from '../../lib/intlCache';
import { sentenceCase } from '../../lib/labels';
import { pluralNoun } from '../../lib/plural';
import type { VaultNoteMeta } from '../../lib/api/types';
import { okfMetadata } from './okfMetadata';
import { declaredFacts, type StructuredModel } from './structuredNote';

export interface NoteFacts {
  /** The note kind ("Service"); null for a plain note. */
  kind: string | null;
  tags: string[];
  /** The note's own status ("Active"); null when it names none. */
  status: string | null;
  owners: string[];
  /** The declared verification of a typed note ("Unverified"). */
  tier: string | null;
  /** "Jul 10", or '' when the note does not say. */
  updated: string;
  /** Expected sections the note lacks. */
  missing: number;
}

/** A front-matter date as a short local day; the year only when it isn't this one. */
export function shortDay(value: string, now = Date.now()): string {
  // A date without a time is that calendar day here, not midnight UTC.
  const at = new Date(/^\d{4}-\d{2}-\d{2}$/.test(value) ? `${value}T00:00:00` : value);
  if (!value || Number.isNaN(at.getTime())) return '';
  const sameYear = at.getFullYear() === new Date(now).getFullYear();
  return formatDate(at, { month: 'short', day: 'numeric', ...(sameYear ? {} : { year: 'numeric' }) });
}

export function noteFacts(
  meta: Pick<VaultNoteMeta, 'tags' | 'frontmatter'>,
  model: Pick<StructuredModel, 'label' | 'sections'> | null,
  now = Date.now(),
): NoteFacts {
  const okf = okfMetadata(meta.frontmatter, now);
  return {
    kind: model?.label ?? null,
    // An older daemon kept repeated front-matter tags.
    tags: [...new Set(meta.tags)],
    ...declaredFacts(meta.frontmatter),
    tier: model ? okf.tier : null,
    updated: shortDay(okf.generatedAt, now),
    missing: model ? model.sections.filter((s) => !s.present).length : 0,
  };
}

export function hasFacts(f: NoteFacts): boolean {
  return f.kind !== null || f.tags.length > 0 || f.status !== null || f.owners.length > 0 || f.updated !== '';
}

export interface FactPart {
  key: 'status' | 'owner' | 'tier' | 'updated' | 'missing';
  text: string;
  /** The whole of it, when `text` is shortened. */
  title?: string;
}

/** What follows the kind and the tags, in reading order. */
export function factParts(f: NoteFacts): FactPart[] {
  const out: FactPart[] = [];
  if (f.status) out.push({ key: 'status', text: sentenceCase(f.status) });
  if (f.owners.length > 2) out.push({ key: 'owner', text: `Owned by ${f.owners[0]} and ${f.owners.length - 1} more`, title: `Owned by ${f.owners.join(', ')}` });
  else if (f.owners.length) out.push({ key: 'owner', text: `Owned by ${f.owners.join(' and ')}` });
  if (f.tier) out.push({ key: 'tier', text: f.tier });
  if (f.updated) out.push({ key: 'updated', text: `Updated ${f.updated}` });
  if (f.missing) out.push({ key: 'missing', text: `${f.missing} ${pluralNoun(f.missing, 'section')} missing` });
  return out;
}

/** Highest first out of a line that is too narrow. The kind (0) never leaves:
 *  it opens the full card, which has all the others. */
const RANK = { kind: 0, status: 1, owner: 2, missing: 3, tier: 4, updated: 5, tag: 6 } as const;

/** The ranks of the line, left to right: the kind, each tag, the parts. */
export function factRanks(f: NoteFacts, parts: readonly FactPart[]): number[] {
  return [...(f.kind === null ? [] : [RANK.kind]), ...f.tags.map(() => RANK.tag), ...parts.map((p) => RANK[p.key])];
}

/** Which facts stay on one line of `room` px; of equal ones, the last goes
 *  first. A phone fits its two lines one by one. */
export function fitFacts(widths: readonly number[], ranks: readonly number[], room: number): boolean[] {
  const keep = widths.map(() => true);
  let used = widths.reduce((sum, w) => sum + w, 0);
  const leaving = widths.map((_, i) => i).filter((i) => ranks[i] > 0).sort((a, b) => ranks[b] - ranks[a] || b - a);
  for (const i of leaving) {
    // Half a pixel of rounding is not an overflow.
    if (used <= room + 0.5) break;
    keep[i] = false;
    used -= widths[i];
  }
  return keep;
}

/** Words only: "**Auth**  `API`" and "auth api" are the same title. */
const words = (s: string): string => s.replace(/[*_`~[\]#]/g, '').replace(/\s+/g, ' ').trim().toLowerCase();

/** Whether the note's first heading already says its title. */
export function headingIsTitle(meta: Pick<VaultNoteMeta, 'title' | 'headings'>): boolean {
  const first = meta.headings[0];
  return !!first && words(first.text) === words(meta.title);
}

/** The rendered note cut after its title, so the facts line can sit between.
 *  A note that does not start with a heading comes back whole as `rest`. */
export function splitAfterTitle(html: string): { title: string; rest: string } {
  const m = /^\s*<h1\b[^>]*>[\s\S]*?<\/h1>/i.exec(html);
  return m ? { title: m[0], rest: html.slice(m[0].length) } : { title: '', rest: html };
}

/** The title to draw above the text; '' when the first heading says the same.
 *  A new note's text starts with "Overview", which is not its title. */
export function drawnTitle(meta: Pick<VaultNoteMeta, 'title' | 'headings'>): string {
  return headingIsTitle(meta) ? '' : meta.title;
}
