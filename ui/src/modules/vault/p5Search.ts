// Vault Pass 5 — Verification-status search filtering & headings-vs-code-blocks
// scoped Markdown search (OT-31.07, OT-31.08).

import { okfMetadata } from './okfMetadata.ts';

export type VerificationStatus =
  | 'human_verified'
  | 'machine_verified'
  | 'changed_since_verified'
  | 'stale'
  | 'unverified';

export type SearchScope = 'all' | 'headings' | 'code' | 'prose';

export interface MarkdownSegment {
  scope: Exclude<SearchScope, 'all'>;
  line: number;
  heading: string | null;
  codeLang: string | null;
  text: string;
}

export interface ScopedSearchHit {
  path: string;
  title: string;
  scope: Exclude<SearchScope, 'all'>;
  line: number;
  heading: string | null;
  codeLang: string | null;
  snippet: string;
  verification: VerificationStatus;
}

/** OT-31.07 — Classify a note's verification status from its OKF frontmatter. */
export function classifyVerificationStatus(
  frontmatter: unknown,
  nowMs = Date.now(),
): VerificationStatus {
  const meta = okfMetadata(frontmatter, nowMs);
  if (meta.stale) return 'stale';
  if (meta.verified.length === 0) return 'unverified';
  if (meta.changedSinceVerification) return 'changed_since_verified';
  if (meta.verified.some((v) => v.by.startsWith('human:') && v.by.length > 6)) {
    return 'human_verified';
  }
  return 'machine_verified';
}

/** OT-31.07 — Match a VerificationStatus against a filter keyword (`human`, `machine`, `unverified`, `stale`, `changed`, `verified`). */
export function matchesVerificationFilter(status: VerificationStatus, filter: string): boolean {
  switch (filter.trim().toLowerCase()) {
    case '':
    case 'all':
      return true;
    case 'human':
    case 'human_verified':
      return status === 'human_verified';
    case 'machine':
    case 'machine_verified':
    case 'auto':
      return status === 'machine_verified';
    case 'verified':
    case 'any':
    case 'true':
      return status === 'human_verified' || status === 'machine_verified';
    case 'changed':
    case 'changed_since_verified':
    case 'outdated':
      return status === 'changed_since_verified';
    case 'stale':
      return status === 'stale';
    case 'unverified':
    case 'none':
    case 'false':
      return status === 'unverified';
    default:
      return false;
  }
}

/** OT-31.07 — Filter a list of notes by document verification status. */
export function filterNotesByVerification<T extends { frontmatter: unknown }>(
  notes: readonly T[],
  filter: string,
  nowMs = Date.now(),
): Array<T & { verification: VerificationStatus }> {
  return notes
    .map((n) => ({ ...n, verification: classifyVerificationStatus(n.frontmatter, nowMs) }))
    .filter((n) => matchesVerificationFilter(n.verification, filter));
}

/** OT-31.08 — Partition Markdown into distinct `headings`, `code`, and `prose` segments. */
export function extractMarkdownSegments(raw: string): MarkdownSegment[] {
  const fmMatch = /^---\r?\n[\s\S]*?\r?\n(?:\.\.\.|---)\r?\n?/.exec(raw);
  const fmLines = fmMatch ? fmMatch[0].split(/\r?\n/).length - 1 : 0;
  const body = fmMatch ? raw.slice(fmMatch[0].length) : raw;
  const lines = body.split(/\r?\n/);

  const segments: MarkdownSegment[] = [];
  let currentHeading: string | null = null;
  let inFence = false;
  let fenceChar = '`';
  let fenceLen = 0;
  let fenceLang: string | null = null;
  let codeStartLine = 0;
  let codeBuf: string[] = [];

  for (let i = 0; i < lines.length; i++) {
    const lineNo = fmLines + i + 1;
    const line = lines[i];
    const trimmed = line.trimStart();
    if (!inFence) {
      const open = /^(`{3,}|~{3,})(.*)$/.exec(trimmed);
      if (open && !(open[1][0] === '`' && open[2].includes('`'))) {
        inFence = true;
        fenceChar = open[1][0];
        fenceLen = open[1].length;
        const lang = open[2].trim().split(/\s+/)[0] ?? '';
        fenceLang = lang || null;
        codeStartLine = lineNo;
        codeBuf = [];
        continue;
      }
      const hm = /^(#{1,6})\s+(.+?)\s*#*$/.exec(trimmed);
      if (hm) {
        currentHeading = hm[2].trim();
        segments.push({
          scope: 'headings',
          line: lineNo,
          heading: currentHeading,
          codeLang: null,
          text: currentHeading,
        });
        continue;
      }
      if (trimmed) {
        segments.push({
          scope: 'prose',
          line: lineNo,
          heading: currentHeading,
          codeLang: null,
          text: line,
        });
      }
    } else {
      const closeRe = fenceChar === '`' ? /^`{3,}\s*$/ : /^~{3,}\s*$/;
      if (closeRe.test(trimmed) && trimmed.trim().length >= fenceLen) {
        segments.push({
          scope: 'code',
          line: codeStartLine,
          heading: currentHeading,
          codeLang: fenceLang,
          text: codeBuf.join('\n'),
        });
        codeBuf = [];
        inFence = false;
      } else {
        codeBuf.push(line);
      }
    }
  }
  if (inFence && codeBuf.length > 0) {
    segments.push({
      scope: 'code',
      line: codeStartLine,
      heading: currentHeading,
      codeLang: fenceLang,
      text: codeBuf.join('\n'),
    });
  }
  return segments;
}

/** OT-31.08 — Search notes restricted to headings, code blocks, prose, or all. */
export function searchNotesByScope(
  notes: ReadonlyArray<{ path: string; title: string; content: string; frontmatter?: unknown }>,
  query: string,
  scope: SearchScope,
  verificationFilter = '',
  nowMs = Date.now(),
): ScopedSearchHit[] {
  const terms = query
    .trim()
    .split(/\s+/)
    .map((t) => t.replace(/^"|"$/g, '').toLowerCase())
    .filter(Boolean);
  const hits: ScopedSearchHit[] = [];

  for (const n of notes) {
    const verification = classifyVerificationStatus(n.frontmatter ?? {}, nowMs);
    if (verificationFilter && !matchesVerificationFilter(verification, verificationFilter)) {
      continue;
    }
    for (const seg of extractMarkdownSegments(n.content)) {
      if (scope !== 'all' && seg.scope !== scope) continue;
      const hay = seg.text.toLowerCase();
      if (terms.length > 0 && !terms.every((t) => hay.includes(t))) continue;
      const needle = terms[0] ?? '';
      let snippet = seg.text.replace(/\s+/g, ' ').slice(0, 180);
      if (needle) {
        const idx = hay.indexOf(needle);
        if (idx >= 0) {
          const start = Math.max(0, idx - 40);
          const end = Math.min(seg.text.length, idx + needle.length + 60);
          snippet = `${seg.text.slice(start, idx)}‹${seg.text.slice(idx, idx + needle.length)}›${seg.text.slice(idx + needle.length, end)}`.replace(/\s+/g, ' ');
        }
      }
      hits.push({
        path: n.path,
        title: n.title,
        scope: seg.scope,
        line: seg.line,
        heading: seg.heading,
        codeLang: seg.codeLang,
        snippet,
        verification,
      });
    }
  }
  return hits;
}
