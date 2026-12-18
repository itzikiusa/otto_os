import { getCollator } from '../intlCache.ts';
// Pure zero-Svelte CodeVision analysis and String Manipulation helpers for the Otto IDE
// (`R✎ Rename usages`, `R✎ Implement interface`). Extract, inline, introduce and
// generate come from the language server (cm-ide-lsp-actions.ts), never from text guesses.

export type IdeInlineRefactorHint =
  | { kind: 'rename-usages'; line: number; column: number; oldName: string; newName: string }
  | { kind: 'implement-interface'; line: number; column: number; symbol: string };

export type StringManipKind =
  | 'upper' | 'lower' | 'camel' | 'pascal' | 'snake' | 'kebab'
  | 'screaming_snake' | 'sort_lines' | 'unique_lines';

export const MAX_CODEVISION_LINES = 4_000;

const CONTROL_WORDS = new Set([
  'if', 'else', 'for', 'while', 'switch', 'case', 'default', 'select', 'return',
  'break', 'continue', 'goto', 'defer', 'go', 'package', 'import', 'range',
  'throw', 'try', 'catch', 'finally', 'yield', 'await', 'do',
]);

interface ParsedDeclLine {
  kind: 'kw' | 'field' | 'member';
  indent: string;
  prefixKey: string;
  ident: string;
  identCol: number;
  suffixKey: string;
}

const KW_DECL_RE = /^(\s*)((?:export\s+)?(?:default\s+)?(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?(?:func(?:\s*\([^)]*\))?|fn|function|def|type|struct|class|interface|enum|trait|const|var|let)\s+)([A-Za-z_]\w*)(\b.*)$/;
export const GO_FIELD_RE = /^(\s+)([A-Za-z_]\w*)(\s+)((?:\*|\[\]|map\[|chan\b|func\(|interface\{|[A-Za-z_]\w*(?:\.[A-Za-z_]\w*)?)(?:\s+`[^`]*`)?\s*(?:\/\/.*)?)$/;
const TYPED_MEMBER_RE = /^(\s*)((?:(?:public|private|protected|internal|static|final|readonly|abstract|override)\s+)+(?:[A-Za-z_][\w<>,.?[\]]*\s+)?)([A-Za-z_]\w*)(\s*[=(;:].*)$/;
// "Implement interface" only means something when the file declares one to implement.
const DECLARES_INTERFACE_RE = /^\s*(?:export\s+)?(?:type\s+[A-Za-z_]\w*\s+interface\b|(?:pub(?:\([^)]*\))?\s+)?(?:(?:public|abstract|sealed|fun)\s+)*(?:interface|trait)\s+[A-Za-z_])/m;
const IMPL_STRUCT_RE = /^(\s*)(?:type\s+([A-Za-z_]\w*)\s+struct\b|(?:pub(?:\([^)]*\))?\s+)?struct\s+([A-Za-z_]\w*)\b|(?:export\s+)?(?:(?:public|abstract|final)\s+)*class\s+([A-Za-z_]\w*)\b)/;

function parseDeclLine(lineText: string): ParsedDeclLine | null {
  if (!lineText || lineText.length > 260) return null;
  const trimmed = lineText.trimStart();
  if (!trimmed || trimmed.startsWith('//') || trimmed.startsWith('#') || trimmed.startsWith('/*') || trimmed.startsWith('*')) {
    return null;
  }
  const kw = KW_DECL_RE.exec(lineText);
  if (kw && !CONTROL_WORDS.has(kw[3])) {
    return {
      kind: 'kw',
      indent: kw[1],
      prefixKey: kw[2].replace(/\s+/g, ' ').trim(),
      ident: kw[3],
      identCol: kw[1].length + kw[2].length + 1,
      suffixKey: kw[4].replace(/\s+/g, ' ').trim(),
    };
  }
  const tm = TYPED_MEMBER_RE.exec(lineText);
  if (tm && !CONTROL_WORDS.has(tm[3])) {
    return {
      kind: 'member',
      indent: tm[1],
      prefixKey: tm[2].replace(/\s+/g, ' ').trim(),
      ident: tm[3],
      identCol: tm[1].length + tm[2].length + 1,
      suffixKey: tm[4].replace(/\s+/g, ' ').trim(),
    };
  }
  const gf = GO_FIELD_RE.exec(lineText);
  if (gf && !CONTROL_WORDS.has(gf[2]) && !CONTROL_WORDS.has(gf[4].split(/\W/)[0] ?? '')) {
    return {
      kind: 'field',
      indent: gf[1],
      prefixKey: `field:${gf[1].length}`,
      ident: gf[2],
      identCol: gf[1].length + 1,
      suffixKey: gf[4].replace(/\s+/g, ' ').trim(),
    };
  }
  return null;
}

const IMPL_STRUCT_GLOBAL_RE = /^([ \t]*)(?:type\s+([A-Za-z_]\w*)\s+struct\b|(?:pub(?:\([^)]*\))?\s+)?struct\s+([A-Za-z_]\w*)\b|(?:export\s+)?(?:(?:public|abstract|final)\s+)*class\s+([A-Za-z_]\w*)\b)[^\n]*/gm;

export function detectInlineRefactorHints(
  docText: string,
  baselineText: string | null | undefined,
  language?: string,
  visibleLineRange?: { fromLine: number; toLine: number },
): IdeInlineRefactorHint[] {
  if (!docText) return [];
  const hasDiff = baselineText != null && baselineText !== docText;
  const langLower = (language ?? '').toLowerCase();
  const supportsImplHint = (!langLower || ['go', 'rust', 'typescript', 'java', 'kotlin'].includes(langLower))
    && DECLARES_INTERFACE_RE.test(docText);

  // Clean file with no declared interface: zero line-splitting, zero regex scans.
  if (!hasDiff && !supportsImplHint) return [];

  // Clean file WITH declared interface: scan struct/class declarations via single global regex (no 4,000-line split).
  if (!hasDiff) {
    const hints: IdeInlineRefactorHint[] = [];
    let implCount = 0;
    let lineNo = 1;
    let lastPos = 0;
    IMPL_STRUCT_GLOBAL_RE.lastIndex = 0;
    for (let m: RegExpExecArray | null; (m = IMPL_STRUCT_GLOBAL_RE.exec(docText)) !== null && implCount < 24; ) {
      for (let p = lastPos; p < m.index; p++) {
        if (docText.charCodeAt(p) === 10) lineNo++;
      }
      lastPos = m.index;
      if (lineNo > MAX_CODEVISION_LINES) break;
      if (visibleLineRange && (lineNo < visibleLineRange.fromLine || lineNo > visibleLineRange.toLine)) continue;
      const sym = m[2] || m[3] || m[4];
      if (sym && !/\bimplements\b/.test(m[0])) {
        implCount += 1;
        hints.push({
          kind: 'implement-interface',
          line: lineNo,
          column: (m[1]?.length ?? 0) + 1,
          symbol: sym,
        });
      }
    }
    return hints;
  }

  const docLines = docText.split(/\r\n?|\n/);
  if (docLines.length === 0 || docLines.length > MAX_CODEVISION_LINES) return [];
  const baseLines = baselineText.split(/\r\n?|\n/);
  const hints: IdeInlineRefactorHint[] = [];
  let implCount = 0;

  for (let i = 0; i < docLines.length; i++) {
    const lineText = docLines[i];
    const lineNo = i + 1;
    if (i < baseLines.length + 4 && lineText !== baseLines[i]) {
      const curDecl = parseDeclLine(lineText);
      if (curDecl) {
        let matchedBase: ParsedDeclLine | null = null;
        for (const delta of [0, -1, 1, -2, 2, -3, 3]) {
          const bi = i + delta;
          if (bi < 0 || bi >= baseLines.length) continue;
          const cand = parseDeclLine(baseLines[bi]);
          if (
            cand &&
            cand.kind === curDecl.kind &&
            cand.prefixKey === curDecl.prefixKey &&
            cand.suffixKey === curDecl.suffixKey
          ) {
            matchedBase = cand;
            break;
          }
        }
        if (matchedBase && matchedBase.ident !== curDecl.ident) {
          hints.push({
            kind: 'rename-usages',
            line: lineNo,
            column: curDecl.identCol,
            oldName: matchedBase.ident,
            newName: curDecl.ident,
          });
        }
      }
    }

    if (supportsImplHint && implCount < 24 && (!visibleLineRange || (lineNo >= visibleLineRange.fromLine && lineNo <= visibleLineRange.toLine))) {
      const m = IMPL_STRUCT_RE.exec(lineText);
      const sym = m?.[2] || m?.[3] || m?.[4];
      if (sym && !/\bimplements\b/.test(lineText)) {
        implCount += 1;
        hints.push({
          kind: 'implement-interface',
          line: lineNo,
          column: (m?.[1]?.length ?? 0) + 1,
          symbol: sym,
        });
      }
    }
  }
  return hints;
}

function splitWords(input: string): string[] {
  return input
    .replace(/([a-z0-9])([A-Z])/g, '$1 $2')
    .replace(/([A-Z]+)([A-Z][a-z])/g, '$1 $2')
    .split(/[^A-Za-z0-9]+/)
    .filter(Boolean);
}

const LINE_COLLATOR = getCollator();

export function transformStringManipulation(text: string, kind: StringManipKind): string {
  if (!text) return text;
  if (kind === 'upper') return text.toUpperCase();
  if (kind === 'lower') return text.toLowerCase();
  if (kind === 'sort_lines') return text.split('\n').sort((a, b) => LINE_COLLATOR.compare(a, b)).join('\n');
  if (kind === 'unique_lines') return [...new Set(text.split('\n'))].join('\n');
  return text.split('\n').map((line) => {
    const words = splitWords(line);
    if (!words.length) return line;
    const lower = words.map((w) => w.toLowerCase());
    if (kind === 'snake') return lower.join('_');
    if (kind === 'kebab') return lower.join('-');
    if (kind === 'screaming_snake') return lower.join('_').toUpperCase();
    if (kind === 'pascal') return lower.map((w) => w[0].toUpperCase() + w.slice(1)).join('');
    return lower.map((w, idx) => (idx === 0 ? w : w[0].toUpperCase() + w.slice(1))).join('');
  }).join('\n');
}
