// Vault Pass 5 — Paragraph provenance, deleted config key audit, API doc field
// diff, repeated runbook extraction suggestions, and relative export asset
// validation (OT-31.09, OT-31.10, OT-31.11, OT-31.12, OT-31.13).

import { safeJsonParse } from '../../lib/safeJson.ts';
import { okfMetadata } from './okfMetadata.ts';
import { extractLinksFromMarkdown, normalizeVaultPath, resolveVaultLink } from './p5LinksGraph.ts';
import { extractMarkdownSegments } from './p5Search.ts';

export type AttributionLevel = 'inline' | 'section' | 'document' | 'unattributed';

export interface ParagraphProvenance {
  paragraphIndex: number;
  heading: string | null;
  startLine: number;
  endLine: number;
  excerpt: string;
  sourceResource: string | null;
  sourceRevision: string | null;
  generatedBy: string | null;
  generatedAt: string | null;
  level: AttributionLevel;
}

export interface DeletedConfigFinding {
  path: string;
  heading: string | null;
  line: number;
  key: string;
  replacement: string | null;
  excerpt: string;
  inCodeBlock: boolean;
}

export type ApiFieldChangeKind =
  | 'added'
  | 'removed'
  | 'type_changed'
  | 'required_changed'
  | 'description_changed';

export interface ApiFieldChange {
  scope: string;
  field: string;
  kind: ApiFieldChangeKind;
  breaking: boolean;
  beforeType?: string;
  afterType?: string;
  beforeRequired?: boolean;
  afterRequired?: boolean;
  beforeDescription?: string;
  afterDescription?: string;
}

export interface ApiDocDiffReport {
  breakingCount: number;
  nonBreakingCount: number;
  changes: ApiFieldChange[];
}

export interface SharedExtractionSuggestion {
  fingerprint: string;
  heading: string;
  suggestedSharedPath: string;
  suggestedEmbed: string;
  occurrences: Array<{ path: string; heading: string; startLine: number; endLine: number }>;
  savedLines: number;
  preview: string;
}

export interface AssetLinkCheck {
  sourcePath: string;
  line: number;
  rawLink: string;
  resolvedPath: string | null;
  exists: boolean;
  error: string | null;
}

export interface ExportAssetValidationReport {
  exportReady: boolean;
  checkedNotes: number;
  resolvedAssets: AssetLinkCheck[];
  brokenAssets: AssetLinkCheck[];
}

function parseInlineSourceComment(text: string): { resource: string | null; revision: string | null } | null {
  const comment = /<!--([\s\S]*?)-->/.exec(text);
  if (comment) {
    let resource: string | null = null;
    let revision: string | null = null;
    for (const tok of comment[1].trim().split(/\s+/)) {
      const eq = tok.indexOf('=');
      if (eq > 0) {
        const k = tok.slice(0, eq).toLowerCase();
        const v = tok.slice(eq + 1).replace(/^["']|["']$/g, '');
        if (k === 'path' || k === 'resource' || k === 'source' || k === 'file') {
          const at = v.indexOf('@');
          if (at > 0) {
            resource = v.slice(0, at);
            revision = v.slice(at + 1);
          } else {
            resource = v;
          }
        } else if (k === 'rev' || k === 'revision' || k === 'commit' || k === 'sha') {
          revision = v;
        }
      } else if (tok.includes('@') && (tok.includes('/') || tok.includes('.'))) {
        const [p, r] = tok.split('@');
        if (p && r) {
          resource = p;
          revision = r;
        }
      }
    }
    if (resource || revision) return { resource, revision };
  }
  const bracket = /\[source:\s*([^\]@]+?)(?:@([^\]]+))?\]/i.exec(text);
  if (bracket) {
    return {
      resource: bracket[1]?.trim() || null,
      revision: bracket[2]?.trim() || null,
    };
  }
  return null;
}

function sourceResourceMatches(a: string, b: string): boolean {
  const norm = (s: string) =>
    s.trim().replace(/\\/g, '/').replace(/^(?:\.\/|\/)+/, '').split('#')[0]?.toLowerCase() ?? '';
  const na = norm(a);
  const nb = norm(b);
  if (!na || !nb) return false;
  return na === nb || na.endsWith(`/${nb}`) || nb.endsWith(`/${na}`);
}

/** OT-31.09 — Trace every paragraph in a note to the source revision used. */
export function traceParagraphRevisions(raw: string, frontmatter: unknown): ParagraphProvenance[] {
  const meta = okfMetadata(frontmatter);
  const fmObj = frontmatter && typeof frontmatter === 'object' && !Array.isArray(frontmatter)
    ? (frontmatter as Record<string, unknown>)
    : {};
  const genObj = fmObj.generated && typeof fmObj.generated === 'object' && !Array.isArray(fmObj.generated)
    ? (fmObj.generated as Record<string, unknown>)
    : {};
  const docRev = [genObj.revision, genObj.commit, genObj.sha, fmObj.source_revision]
    .find((v): v is string => typeof v === 'string' && v.trim().length > 0)?.trim() ?? null;

  const fmMatch = /^---\r?\n[\s\S]*?\r?\n(?:\.\.\.|---)\r?\n?/.exec(raw);
  const fmLines = fmMatch ? fmMatch[0].split(/\r?\n/).length - 1 : 0;
  const body = fmMatch ? raw.slice(fmMatch[0].length) : raw;
  const lines = body.split(/\r?\n/);

  const paragraphs: Array<{ heading: string | null; startLine: number; endLine: number; text: string }> = [];
  let heading: string | null = null;
  let inFence = false;
  let buf: string[] = [];
  let startLine = fmLines + 1;

  const flush = (endLine: number) => {
    const joined = buf.join('\n').trim();
    buf = [];
    if (!joined) return;
    paragraphs.push({ heading, startLine, endLine, text: joined });
  };

  for (let i = 0; i < lines.length; i++) {
    const lineNo = fmLines + i + 1;
    const line = lines[i];
    const trimmed = line.trimStart();
    if (/^(?:```|~~~)/.test(trimmed)) {
      inFence = !inFence;
      if (buf.length === 0) startLine = lineNo;
      buf.push(line);
      continue;
    }
    if (!inFence) {
      const hm = /^#{1,6}\s+(.+)$/.exec(trimmed);
      if (hm) {
        flush(lineNo - 1);
        heading = hm[1].trim();
        continue;
      }
      if (!trimmed) {
        flush(lineNo - 1);
        continue;
      }
    }
    if (buf.length === 0) startLine = lineNo;
    buf.push(line);
  }
  flush(fmLines + lines.length);

  return paragraphs.map((p, idx) => {
    let sourceResource: string | null = null;
    let sourceRevision: string | null = null;
    let level: AttributionLevel = 'unattributed';

    const inline = parseInlineSourceComment(p.text);
    if (inline) {
      sourceResource = inline.resource;
      sourceRevision = inline.revision;
      level = 'inline';
    }
    if (level === 'inline') {
      if (!sourceRevision) {
        if (sourceResource) {
          const secMatch = p.heading
            ? meta.sources.find(
                (s) =>
                  s.section &&
                  s.section.toLowerCase() === p.heading!.toLowerCase() &&
                  sourceResourceMatches(s.resource, sourceResource!),
              )
            : undefined;
          const anyMatch = secMatch ?? meta.sources.find((s) => sourceResourceMatches(s.resource, sourceResource!));
          sourceRevision = anyMatch?.revision || null;
        } else {
          const secMatch = p.heading
            ? meta.sources.find((s) => s.section && s.section.toLowerCase() === p.heading!.toLowerCase())
            : undefined;
          if (secMatch) {
            sourceResource = secMatch.resource;
            sourceRevision = secMatch.revision || docRev;
          } else {
            sourceRevision = docRev;
          }
        }
      }
    } else {
      if (p.heading) {
        const secMatch = meta.sources.find(
          (s) => s.section && s.section.toLowerCase() === p.heading!.toLowerCase(),
        );
        if (secMatch) {
          sourceResource = secMatch.resource;
          sourceRevision = secMatch.revision || docRev;
          level = 'section';
        }
      }
      if (level === 'unattributed') {
        const docSrc = meta.sources.find((s) => !s.section);
        if (docSrc) {
          sourceResource = docSrc.resource;
          sourceRevision = docSrc.revision || docRev;
          level = 'document';
        } else if (docRev || meta.generatedBy) {
          sourceRevision = docRev;
          level = 'document';
        }
      }
    }
    return {
      paragraphIndex: idx,
      heading: p.heading,
      startLine: p.startLine,
      endLine: p.endLine,
      excerpt: p.text.replace(/\s+/g, ' ').slice(0, 180),
      sourceResource,
      sourceRevision,
      generatedBy: meta.generatedBy || null,
      generatedAt: meta.generatedAt || null,
      level,
    };
  });
}

function escapeRegExp(s: string): string {
  return s.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

/** OT-31.10 — Flag code blocks & example sections referring to deleted config keys. */
export function flagDeletedConfigKeyExamples(
  notes: ReadonlyArray<{ path: string; content: string }>,
  deletedKeys: readonly string[],
  replacements: Readonly<Record<string, string>> = {},
): DeletedConfigFinding[] {
  const keyRegexes = deletedKeys
    .filter(Boolean)
    .map((key) => ({
      key,
      re: new RegExp(`(?<![A-Za-z0-9_.-])${escapeRegExp(key)}(?![A-Za-z0-9_.-])`),
    }));
  const findings: DeletedConfigFinding[] = [];
  for (const n of notes) {
    for (const seg of extractMarkdownSegments(n.content)) {
      const inCodeBlock = seg.scope === 'code';
      const inExampleHeading = Boolean(seg.heading?.toLowerCase().includes('example'));
      if (!inCodeBlock && !inExampleHeading) continue;
      const lines = seg.text.split(/\r?\n/);
      for (let i = 0; i < lines.length; i++) {
        const line = lines[i];
        const lineNo = inCodeBlock ? seg.line + 1 + i : seg.line + i;
        for (const { key, re } of keyRegexes) {
          if (re.test(line)) {
            findings.push({
              path: n.path,
              heading: seg.heading,
              line: lineNo,
              key,
              replacement: replacements[key] ?? null,
              excerpt: line.trim().slice(0, 160),
              inCodeBlock,
            });
          }
        }
      }
    }
  }
  return findings;
}

interface FieldSpec {
  type: string;
  required: boolean;
  description: string;
}

function collectJsonFields(
  scope: string,
  prefix: string,
  val: unknown,
  out: Map<string, FieldSpec>,
): void {
  if (!val || typeof val !== 'object' || Array.isArray(val)) return;
  const obj = val as Record<string, unknown>;
  if (obj.properties && typeof obj.properties === 'object' && !Array.isArray(obj.properties)) {
    const reqSet = new Set(Array.isArray(obj.required) ? obj.required.map(String) : []);
    for (const [k, rawProp] of Object.entries(obj.properties as Record<string, unknown>)) {
      const full = prefix ? `${prefix}.${k}` : k;
      const prop = rawProp && typeof rawProp === 'object' ? (rawProp as Record<string, unknown>) : {};
      out.set(`${scope}\0${full}`, {
        type: typeof prop.type === 'string' ? prop.type : typeof rawProp,
        required: reqSet.has(k),
        description: typeof prop.description === 'string' ? prop.description : '',
      });
      if (prop.properties) collectJsonFields(scope, full, prop, out);
    }
    return;
  }
  for (const [k, v] of Object.entries(obj)) {
    const full = prefix ? `${prefix}.${k}` : k;
    const ty =
      v === null
        ? 'null'
        : Array.isArray(v)
          ? 'array'
          : typeof v === 'number'
            ? Number.isInteger(v)
              ? 'integer'
              : 'number'
            : typeof v;
    if (!out.has(`${scope}\0${full}`)) {
      out.set(`${scope}\0${full}`, { type: ty, required: true, description: '' });
    }
    if (v && typeof v === 'object' && !Array.isArray(v)) collectJsonFields(scope, full, v, out);
  }
}

function extractApiFields(raw: string): Map<string, FieldSpec> {
  const fields = new Map<string, FieldSpec>();
  const body = raw.replace(/^---\r?\n[\s\S]*?\r?\n(?:\.\.\.|---)\r?\n?/, '');
  const headingStack: Array<{ level: number; text: string }> = [];
  const scopeCounts = new Map<string, number>();
  let scope = 'root';
  let openFence: { ch: string; len: number } | null = null;
  let lang = '';
  let buf: string[] = [];
  let headers: string[] | null = null;

  for (const line of body.split(/\r?\n/)) {
    const trimmed = line.trim();
    if (!openFence) {
      const open = /^(`{3,}|~{3,})(.*)$/.exec(trimmed);
      if (open) {
        openFence = { ch: open[1][0], len: open[1].length };
        lang = open[2].trim().toLowerCase();
        buf = [];
        headers = null;
        continue;
      }
      const hm = /^(#{1,6})\s+(.+)$/.exec(trimmed);
      if (hm) {
        const level = hm[1].length;
        const text = hm[2].trim();
        while (headingStack.length > 0 && headingStack[headingStack.length - 1].level >= level) {
          headingStack.pop();
        }
        headingStack.push({ level, text });
        const baseScope = headingStack.map((h) => h.text).join(' > ');
        const occ = (scopeCounts.get(baseScope) ?? 0) + 1;
        scopeCounts.set(baseScope, occ);
        scope = occ > 1 ? `${baseScope} (#${occ})` : baseScope;
        headers = null;
        continue;
      }
      if (trimmed.startsWith('|') && trimmed.endsWith('|')) {
        const cells = trimmed
          .slice(1, -1)
          .split('|')
          .map((c) => c.trim().replace(/^`|`$/g, ''));
        if (cells.every((c) => /^[-:\s]+$/.test(c))) continue;
        if (!headers) {
          const lc = cells.map((c) => c.toLowerCase());
          if (lc.some((c) => ['field', 'name', 'property', 'parameter', 'key'].includes(c))) {
            headers = lc;
          }
          continue;
        }
        const getCol = (names: string[]) => {
          const idx = headers!.findIndex((h) => names.some((n) => h.includes(n)));
          return idx >= 0 ? (cells[idx] ?? '') : '';
        };
        const name = getCol(['field', 'name', 'property', 'parameter', 'key']);
        if (name) {
          const reqVal = getCol(['required', 'req']).toLowerCase();
          fields.set(`${scope}\0${name}`, {
            type: getCol(['type']) || 'any',
            required: ['yes', 'true', 'required', '✓', 'y', '1'].includes(reqVal),
            description: getCol(['description', 'desc', 'notes', 'details']),
          });
        }
      } else {
        headers = null;
      }
    } else {
      const closeRe = openFence.ch === '`' ? /^(`{3,})\s*$/ : /^(~{3,})\s*$/;
      const close = closeRe.exec(trimmed);
      if (close && close[1].length >= openFence.len) {
        if (lang === 'json') {
          const parsed = safeJsonParse<unknown>(buf.join('\n'), null);
          if (parsed) collectJsonFields(scope, '', parsed, fields);
        }
        openFence = null;
        buf = [];
      } else {
        buf.push(line);
      }
    }
  }
  return fields;
}

/** OT-31.11 — Compare two API documentation versions by changed fields. */
export function compareApiDocVersions(beforeMd: string, afterMd: string): ApiDocDiffReport {
  const before = extractApiFields(beforeMd);
  const after = extractApiFields(afterMd);
  const changes: ApiFieldChange[] = [];

  for (const [k, b] of before.entries()) {
    const [scope, field] = k.split('\0');
    const a = after.get(k);
    if (!a) {
      changes.push({
        scope,
        field,
        kind: 'removed',
        breaking: true,
        beforeType: b.type,
        beforeRequired: b.required,
        beforeDescription: b.description,
      });
    } else {
      if (b.type.toLowerCase() !== a.type.toLowerCase()) {
        changes.push({
          scope,
          field,
          kind: 'type_changed',
          breaking: true,
          beforeType: b.type,
          afterType: a.type,
        });
      }
      if (b.required !== a.required) {
        changes.push({
          scope,
          field,
          kind: 'required_changed',
          breaking: a.required && !b.required,
          beforeRequired: b.required,
          afterRequired: a.required,
        });
      }
      if (b.description !== a.description && a.description) {
        changes.push({
          scope,
          field,
          kind: 'description_changed',
          breaking: false,
          beforeDescription: b.description,
          afterDescription: a.description,
        });
      }
    }
  }
  for (const [k, a] of after.entries()) {
    if (!before.has(k)) {
      const [scope, field] = k.split('\0');
      changes.push({
        scope,
        field,
        kind: 'added',
        breaking: false,
        afterType: a.type,
        afterRequired: a.required,
        afterDescription: a.description,
      });
    }
  }
  const breakingCount = changes.filter((c) => c.breaking).length;
  return {
    breakingCount,
    nonBreakingCount: changes.length - breakingCount,
    changes,
  };
}

function fnv1aHex(input: string): string {
  let h = 0x811c9dc5;
  for (let i = 0; i < input.length; i++) {
    h ^= input.charCodeAt(i);
    h = Math.imul(h, 0x01000193) >>> 0;
  }
  return h.toString(16).padStart(8, '0');
}

function slugify(s: string): string {
  return s
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '');
}

/** OT-31.12 — Suggest shared extraction for repeated runbook sections. */
export function suggestSharedRunbookExtractions(
  notes: ReadonlyArray<{ path: string; content: string }>,
  minChars = 40,
): SharedExtractionSuggestion[] {
  const buckets = new Map<
    string,
    { heading: string; body: string; occurrences: Array<{ path: string; heading: string; startLine: number; endLine: number }> }
  >();

  for (const n of notes) {
    const fmMatch = /^---\r?\n[\s\S]*?\r?\n(?:\.\.\.|---)\r?\n?/.exec(n.content);
    const baseLine = fmMatch ? fmMatch[0].split(/\r?\n/).length - 1 : 0;
    const body = fmMatch ? n.content.slice(fmMatch[0].length) : n.content;
    const lines = body.split(/\r?\n/);

    let curHeading: string | null = null;
    let curStart = 0;
    let buf: string[] = [];
    let inFence = false;

    const flush = (endLine: number) => {
      if (!curHeading) return;
      const rawBody = buf.join('\n').trim();
      const norm = rawBody
        .split(/\r?\n/)
        .map((l) => l.trim().replace(/\s+/g, ' ').toLowerCase())
        .filter(Boolean)
        .join('\n');
      if (norm.length >= minChars) {
        const fp = fnv1aHex(norm);
        const existing = buckets.get(fp) ?? { heading: curHeading, body: rawBody, occurrences: [] };
        existing.occurrences.push({
          path: n.path,
          heading: curHeading,
          startLine: curStart,
          endLine,
        });
        buckets.set(fp, existing);
      }
      buf = [];
    };

    for (let i = 0; i < lines.length; i++) {
      const lineNo = baseLine + i + 1;
      const trimmed = lines[i].trimStart();
      if (/^(?:```|~~~)/.test(trimmed)) inFence = !inFence;
      if (!inFence && /^#{2,3}\s+(.+)$/.test(trimmed)) {
        flush(lineNo - 1);
        curHeading = trimmed.replace(/^#{2,3}\s+/, '').trim();
        curStart = lineNo;
        continue;
      }
      if (curHeading) buf.push(lines[i]);
    }
    flush(baseLine + lines.length);
  }

  const out: SharedExtractionSuggestion[] = [];
  for (const [fp, b] of buckets.entries()) {
    const distinctNotes = new Set(b.occurrences.map((o) => o.path));
    if (distinctNotes.size < 2) continue;
    const slug = slugify(b.heading) || fp;
    const sharedPath = `runbooks/shared/${slug}.md`;
    const linesCount = Math.max(1, b.body.split(/\r?\n/).length);
    out.push({
      fingerprint: fp,
      heading: b.heading,
      suggestedSharedPath: sharedPath,
      suggestedEmbed: `![[runbooks/shared/${slug}]]`,
      occurrences: b.occurrences,
      savedLines: linesCount * (b.occurrences.length - 1),
      preview: b.body.slice(0, 200),
    });
  }
  out.sort((a, b) => b.savedLines - a.savedLines || a.suggestedSharedPath.localeCompare(b.suggestedSharedPath));
  return out;
}

/** OT-31.13 — Validate relative asset links across notes before export. */
export function validateRelativeAssetLinks(
  notes: ReadonlyArray<{ path: string; content: string }>,
  existingVaultFiles: readonly string[],
): ExportAssetValidationReport {
  const fileSet = new Set(existingVaultFiles.map((f) => f.toLowerCase()));
  const resolvedAssets: AssetLinkCheck[] = [];
  const brokenAssets: AssetLinkCheck[] = [];

  for (const n of notes) {
    const dir = n.path.includes('/') ? n.path.slice(0, n.path.lastIndexOf('/')) : '';
    for (const link of extractLinksFromMarkdown(n.content)) {
      const clean = link.rawTarget.split('#')[0]?.split('?')[0]?.trim() ?? '';
      const base = clean.split('/').pop() ?? clean;
      const isAsset = link.kind === 'embed' || (base.includes('.') && !/\.md$/i.test(base));
      if (!isAsset) continue;

      if ((clean.startsWith('../') || clean.includes('/../') || clean === '..') && normalizeVaultPath(dir, clean) === null) {
        brokenAssets.push({
          sourcePath: n.path,
          line: link.line,
          rawLink: link.rawTarget,
          resolvedPath: null,
          exists: false,
          error: 'relative asset path escapes vault root',
        });
        continue;
      }

      // Strict source-dir resolution for Markdown links (`kind === 'md'`),
      // keeping wiki embed lookup rules separate (OT-31.13).
      const resolved =
        link.kind === 'md'
          ? clean.startsWith('/')
            ? fileSet.has(clean.slice(1).toLowerCase())
              ? clean.slice(1)
              : null
            : (() => {
                const joined = normalizeVaultPath(dir, clean);
                return joined && fileSet.has(joined.toLowerCase()) ? joined : null;
              })()
          : (resolveVaultLink(n.path, clean, existingVaultFiles) ??
            (clean.startsWith('/')
              ? fileSet.has(clean.slice(1).toLowerCase())
                ? clean.slice(1)
                : null
              : (() => {
                  const joined = normalizeVaultPath(dir, clean);
                  return joined && fileSet.has(joined.toLowerCase()) ? joined : null;
                })()));

      if (resolved) {
        resolvedAssets.push({
          sourcePath: n.path,
          line: link.line,
          rawLink: link.rawTarget,
          resolvedPath: resolved,
          exists: true,
          error: null,
        });
      } else {
        brokenAssets.push({
          sourcePath: n.path,
          line: link.line,
          rawLink: link.rawTarget,
          resolvedPath: normalizeVaultPath(dir, clean),
          exists: false,
          error: `missing asset target: ${clean}`,
        });
      }
    }
  }

  return {
    exportReady: brokenAssets.length === 0,
    checkedNotes: notes.length,
    resolvedAssets,
    brokenAssets,
  };
}
