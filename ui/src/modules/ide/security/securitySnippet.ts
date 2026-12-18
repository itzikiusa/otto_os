import { api } from '../../../lib/api/client';
import { compileSafeRegExp } from '../../../lib/regexCache.ts';
import type { SecurityFinding } from '../../../lib/api/types';

export interface IdeSnippetFileResp {
  content: string;
  binary?: boolean;
  truncated?: boolean;
}

export interface SnippetLine {
  lineNumber: number;
  text: string;
  highlighted: boolean;
  redacted: boolean;
}

export interface ExtractedSnippet {
  lines: SnippetLine[];
  highlightStart: number | null;
  highlightEnd: number | null;
  inferredLine: boolean;
  isSecret: boolean;
  binary: boolean;
  truncated: boolean;
}

const MAX_CACHED_FILES = 60;
const fileCache = new Map<string, { lines: string[]; binary: boolean; truncated: boolean }>();

export function clearSnippetCache(): void {
  fileCache.clear();
}

export function buildSnippetFileUrl(finding: Pick<SecurityFinding, 'root' | 'path'>): string {
  const cleanRoot = finding.root.replace(/\/+$/, '');
  const cleanPath = finding.path.replace(/^\/+/, '');
  const fullPath = cleanRoot ? `${cleanRoot}/${cleanPath}` : finding.path;
  const params = new URLSearchParams({
    kind: 'local',
    root: cleanRoot || finding.root,
    path: fullPath,
  });
  return `/ide/fs/file?${params.toString()}`;
}

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
}

function isCommentLine(trimmed: string): boolean {
  return trimmed.startsWith('//') || trimmed.startsWith('#') || trimmed.startsWith('/*') || trimmed.startsWith('*');
}

/** Locate the 1-based manifest line declaring `packageName` when Trivy omits a line number. */
export function findManifestLine(lines: readonly string[], packageName?: string | null): number | null {
  const pkg = packageName?.trim();
  if (!pkg || lines.length === 0) return null;

  const candidates = [pkg];
  const colonIdx = pkg.lastIndexOf(':');
  if (colonIdx > 0 && colonIdx < pkg.length - 1) {
    candidates.push(pkg.slice(colonIdx + 1));
  }

  for (const candidate of candidates) {
    const boundary = compileSafeRegExp(`(^|[\\s"'<>/=:@(])${escapeRegExp(candidate)}($|[\\s"'<>/=:@),;])`, 'i');
    if (!boundary) continue;
    for (let i = 0; i < lines.length; i += 1) {
      const trimmed = lines[i].trim();
      if (!trimmed || isCommentLine(trimmed)) continue;
      if (boundary.test(lines[i])) return i + 1;
    }
  }

  const lower = pkg.toLowerCase();
  for (let i = 0; i < lines.length; i += 1) {
    if (lines[i].toLowerCase().includes(lower)) return i + 1;
  }
  return null;
}

/** Mask secret values on a matched line so expanding a secret finding doesn't shoulder-surf credentials. */
export function maskSecretLine(line: string): string {
  const kvMatch = /^(\s*["']?[A-Za-z0-9_.-]{2,}["']?\s*[:=]\s*)(.+)$/.exec(line);
  if (kvMatch) {
    const prefix = kvMatch[1];
    const rest = kvMatch[2].trim();
    if (rest.startsWith('"') && rest.endsWith('"')) return `${prefix}"••••••••"`;
    if (rest.startsWith("'") && rest.endsWith("'")) return `${prefix}'••••••••'`;
    return `${prefix}••••••••`;
  }
  // Mask bearer/API tokens or long base64/hex/alphanumeric runs.
  const maskedTokens = line.replace(/[A-Za-z0-9_/+=-]{12,}/g, '••••••••');
  if (maskedTokens !== line) return maskedTokens;
  return line.trim() ? `${line.slice(0, line.length - line.trimStart().length)}[REDACTED SECRET]` : line;
}

export function extractFindingSnippet(
  lines: readonly string[],
  finding: Pick<SecurityFinding, 'line' | 'end_line' | 'package_name' | 'check'>,
  opts: { contextRadius?: number; revealSecret?: boolean; binary?: boolean; truncated?: boolean } = {},
): ExtractedSnippet {
  const isSecret = finding.check === 'secret';
  const revealSecret = Boolean(opts.revealSecret);
  const contextRadius = opts.contextRadius ?? 5;

  if (opts.binary) {
    return {
      lines: [],
      highlightStart: null,
      highlightEnd: null,
      inferredLine: false,
      isSecret,
      binary: true,
      truncated: Boolean(opts.truncated),
    };
  }

  const explicitLine = finding.line && finding.line > 0 ? finding.line : null;
  const inferred = explicitLine === null ? findManifestLine(lines, finding.package_name) : null;
  const targetStart = explicitLine ?? inferred;
  const inferredLine = explicitLine === null && inferred !== null;

  if (targetStart === null || lines.length === 0) {
    const end = Math.min(lines.length, 10);
    const slice: SnippetLine[] = [];
    for (let ln = 1; ln <= end; ln += 1) {
      const raw = lines[ln - 1] ?? '';
      slice.push({
        lineNumber: ln,
        text: isSecret && !revealSecret ? maskSecretLine(raw) : raw,
        highlighted: false,
        redacted: isSecret && !revealSecret,
      });
    }
    return {
      lines: slice,
      highlightStart: null,
      highlightEnd: null,
      inferredLine: false,
      isSecret,
      binary: false,
      truncated: Boolean(opts.truncated),
    };
  }

  const clampedStart = Math.min(Math.max(1, targetStart), lines.length);
  const rawEnd = finding.end_line && finding.end_line >= clampedStart
    ? Math.min(finding.end_line, clampedStart + 20)
    : clampedStart;
  const clampedEnd = Math.min(lines.length, rawEnd);

  const windowStart = Math.max(1, clampedStart - contextRadius);
  const windowEnd = Math.min(lines.length, clampedEnd + contextRadius);
  const slice: SnippetLine[] = [];

  for (let ln = windowStart; ln <= windowEnd; ln += 1) {
    const raw = lines[ln - 1] ?? '';
    const highlighted = ln >= clampedStart && ln <= clampedEnd;
    const shouldMask = isSecret && highlighted && !revealSecret;
    slice.push({
      lineNumber: ln,
      text: shouldMask ? maskSecretLine(raw) : raw,
      highlighted,
      redacted: shouldMask,
    });
  }

  return {
    lines: slice,
    highlightStart: clampedStart,
    highlightEnd: clampedEnd,
    inferredLine,
    isSecret,
    binary: false,
    truncated: Boolean(opts.truncated),
  };
}

export async function loadFindingSnippet(
  finding: Pick<SecurityFinding, 'root' | 'path' | 'line' | 'end_line' | 'package_name' | 'check'>,
  opts: {
    contextRadius?: number;
    revealSecret?: boolean;
    fetcher?: (url: string) => Promise<IdeSnippetFileResp>;
  } = {},
): Promise<ExtractedSnippet> {
  const url = buildSnippetFileUrl(finding);
  let cached = fileCache.get(url);
  if (!cached) {
    const fetcher = opts.fetcher ?? ((u: string) => api.get<IdeSnippetFileResp>(u));
    const resp = await fetcher(url);
    const normalized = (resp.content ?? '').replace(/\r\n?/g, '\n');
    const lines = normalized.length ? normalized.split('\n') : [];
    cached = { lines, binary: Boolean(resp.binary), truncated: Boolean(resp.truncated) };
    if (fileCache.size >= MAX_CACHED_FILES) {
      const oldest = fileCache.keys().next().value;
      if (oldest !== undefined) fileCache.delete(oldest);
    }
    fileCache.set(url, cached);
  }
  return extractFindingSnippet(cached.lines, finding, {
    contextRadius: opts.contextRadius,
    revealSecret: opts.revealSecret,
    binary: cached.binary,
    truncated: cached.truncated,
  });
}
