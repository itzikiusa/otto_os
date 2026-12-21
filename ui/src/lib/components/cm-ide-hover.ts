// Compact JetBrains-style Quick-Doc Hover (`[data-testid="ide-quick-doc-hover"]`):
// Queries `POST /ide/lsp/hover` -> pooled LSP fallback -> clean local AST fallback,
// strips fenced backticks / `---` / domainless `pkg.go.dev` links / sibling block comments,
// syntax-colors signatures, caps summary <= 240 chars, and wires Definition (⌘B) & Usages (⌥F7).

import { forEachDiagnostic } from '@codemirror/lint';
import { compileSafeRegExp } from '../regexCache.ts';
import type { EditorState, Extension } from '@codemirror/state';
import { EditorView, hoverTooltip } from '@codemirror/view';
import { applyConcreteEditsToView, computeDeterministicQuickFixes } from './cm-ide-quickfix.ts';
import { isSecretIdePath } from './cm-ide-drafts.ts';
import { createLazyDocReader, isHoverStillCurrent, isSelectorTokenOnLine, resolveIdeHoverPipeline } from './cm-ide-hover-fast.ts';
import { applyClientQuickFix, classifySemanticTokens, detectSemanticLang, getIdeQuickFixesAtLine, type SemanticLangKind } from './cm-ide-semantic.ts';
import { CONTROL_KW, GENERAL_KW } from './cm-ide-semantic-model.ts';
import { readIdeEditorPreferences, type IdeEditorPreferences } from './cm-ide-theme.ts';

export interface ParsedQuickDoc {
  symbol: string; kind: string; packageName: string | null; signature: string; summary: string;
  moreParagraphs: string[]; externalLinks: Array<{ label: string; url: string }>; definedIn: { path: string; line: number } | null;
}

const FENCED_BLOCK_RE = /```([\w+-]*)\n([\s\S]*?)```/g;
const PKG_GO_DEV_LINK_RE = /\[([^\]]+)\]\((https?:\/\/pkg\.go\.dev\/([^)#\s]+)(?:#[^)\s]*)?)\)/g;

function isValidExternalPkgGoDevModule(modPath: string): boolean {
  const firstSeg = modPath.replace(/^\/+/, '').split('/')[0] ?? '';
  return firstSeg.includes('.');
}

function isolateSymbolFromGoGroupBlock(code: string, targetSymbol: string): { sig: string; attachedDoc: string } | null {
  if (!targetSymbol || !/^(?:var|const)\s*\(/m.test(code)) return null;
  const kwMatch = /^(var|const)\s*\(/m.exec(code);
  const kw = kwMatch ? kwMatch[1] : 'var';
  const lines = code.split(/\r?\n/);
  const esc = targetSymbol.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  const symRe = cachedHoverRe(`iso:${esc}`, `^\\s*${esc}\\b`);
  const idx = lines.findIndex((l) => !l.trim().startsWith('//') && symRe.test(l));
  if (idx < 0) return null;
  const docLines: string[] = [];
  for (let j = idx - 1; j >= 0; j--) {
    const t = lines[j].trim();
    if (t.startsWith('//')) docLines.unshift(t.replace(/^\/\/\s?/, ''));
    else break;
  }
  return { sig: `${kw} ${lines[idx].trim()}`, attachedDoc: docLines.join(' ').trim() };
}

export function sanitizeAndSplitHoverDoc(input: {
  symbol: string;
  kind?: string | null;
  packageName?: string | null;
  signature?: string | null;
  rawDoc?: string | null;
  fullDoc?: string | null;
  definedIn?: { path: string; line: number } | null;
  compact?: boolean;
}): ParsedQuickDoc | null {
  let sig = (input.signature ?? '').trim();
  const combinedRaw = [input.fullDoc ?? '', input.rawDoc ?? ''].find((s) => s.trim().length > 0) ?? '';
  let prose = combinedRaw;
  const externalLinks: Array<{ label: string; url: string }> = [];

  // 1. Extract fenced ```lang ... ``` code blocks so raw triple backticks NEVER render as text.
  const fencedBlocks: string[] = [];
  prose = prose.replace(FENCED_BLOCK_RE, (_all, _lang: string, body: string) => {
    const cleanBody = body.trim();
    if (cleanBody) fencedBlocks.push(cleanBody);
    return '\n\n';
  });
  if (!sig && fencedBlocks.length > 0) sig = fencedBlocks[0];
  sig = sig.replace(/^```[\w+-]*\s*|\s*```$/g, '').trim();

  // 2. If signature dumped an entire Go `var ( ... )` group, isolate ONLY the hovered symbol!
  let groupDoc = '';
  const isolated = isolateSymbolFromGoGroupBlock(sig, input.symbol);
  if (isolated) {
    sig = isolated.sig;
    groupDoc = isolated.attachedDoc;
  }

  // 3. Strip domainless local `pkg.go.dev/<local-mod>` links; keep valid external domain links.
  prose = prose.replace(PKG_GO_DEV_LINK_RE, (_all, label: string, url: string, modPath: string) => {
    if (isValidExternalPkgGoDevModule(modPath)) {
      const cleanLabel = label.replace(/`/g, '').trim();
      externalLinks.push({ label: cleanLabel, url });
    }
    return '';
  });

  // 4. Clean horizontal rules (`---`, `***`), HTML tags, and excessive blank lines.
  const cleanedLines = prose
    .split(/\r?\n/)
    .map((ln) => (/^\s*(?:---+|\*\*\*+|___+)\s*$/.test(ln) ? '' : ln.replace(/^\s*\*\s?/, (m) => m)))
    .join('\n');

  const rawParagraphs = (groupDoc && !cleanedLines.trim() ? [groupDoc] : cleanedLines.split(/\n\s*\n/))
    .map((p) => p.replace(/\s+/g, ' ').trim())
    .filter((p) => p.length > 0 && p !== sig);

  let summary = rawParagraphs[0] ?? '';
  const moreParagraphs = rawParagraphs.slice(1);

  // Cap summary to 2-3 concise sentences (<= 240 chars) in compact mode; push overflow to `moreParagraphs`.
  if (input.compact !== false && summary.length > 240) {
    const sentences = summary.match(/[^.!?]+[.!?]+(?:\s+|$)|[^.!?]+$/g) ?? [summary];
    let acc = '';
    let restStart = 0;
    for (let i = 0; i < sentences.length; i++) {
      if ((acc + sentences[i]).trim().length <= 240 && i < 3) {
        acc += sentences[i];
        restStart = i + 1;
      } else break;
    }
    if (acc.trim()) {
      const rest = sentences.slice(restStart).join('').trim();
      summary = acc.trim();
      if (rest) moreParagraphs.unshift(rest);
    } else {
      moreParagraphs.unshift(summary);
      summary = `${summary.slice(0, 237).trimEnd()}…`;
    }
  }

  if (!sig && !summary) return null;
  const inferredPkg = input.packageName ?? inferPackageNameFromSignature(sig, externalLinks);
  return {
    symbol: input.symbol,
    kind: input.kind || inferKindFromSignature(sig),
    packageName: inferredPkg,
    signature: sig || input.symbol,
    summary,
    moreParagraphs,
    externalLinks,
    definedIn: input.definedIn ?? null,
  };
}

function inferKindFromSignature(sig: string): string {
  if (/^func\s*\(/.test(sig)) return 'method';
  if (/(?:^|\b)(?:func|fn|def|function)\b/.test(sig)) return 'function';
  if (/(?:^|\b)(?:type|struct|class|interface|enum|record|trait)\b/.test(sig)) return 'type';
  if (/^const\b|\bstatic\s+final\b/.test(sig)) return 'constant';
  if (/^(?:export\s+)?(?:var|let)\b/.test(sig)) return 'variable';
  if (/^field\b/.test(sig)) return 'field';
  return 'symbol';
}

function inferPackageNameFromSignature(
  sig: string,
  externalLinks: ReadonlyArray<{ label: string; url: string }>,
): string | null {
  const mRecvPkg = /^func\s*\(\s*\*?([A-Za-z_]\w*)\.[A-Za-z_]\w*/.exec(sig);
  if (mRecvPkg) return mRecvPkg[1];
  const mQualSym = /^(?:func|type|var|const)\s+([A-Za-z_]\w*)\.[A-Za-z_]\w*/.exec(sig);
  if (mQualSym) return mQualSym[1];
  if (externalLinks.length > 0) {
    const cleanPath = externalLinks[0].url.replace(/^https?:\/\/pkg\.go\.dev\//, '').split('#')[0] ?? '';
    const segs = cleanPath.split('/').filter(Boolean);
    const last = segs[segs.length - 1] ?? '';
    const prev = segs[segs.length - 2] ?? '';
    if (/^v\d+$/.test(last) && prev) return prev;
    if (last && !last.includes('.')) return last;
  }
  return null;
}

export interface MemberAccessContext {
  isSelector: boolean;
  /** Full dotted/call chain immediately preceding `.Symbol` (e.g. `g.pool` for `g.pool.Submit`). */
  qualifierChain: string | null;
  enclosingReceiverIdent: string | null;
  enclosingReceiverType: string | null;
  enclosingFuncDeclLine: number | null;
  /** Inferred Go struct field / parameter / local receiver type when statically visible in `docText`. */
  inferredTargetType: string | null;
}

function cachedHoverRe(_key: string, pattern: string): RegExp {
  return compileSafeRegExp(pattern) ?? /(?!)/;
}

function inferGoQualifierTargetType(
  lines: readonly string[],
  qualifierChain: string | null,
  enclosingReceiverIdent: string | null,
  enclosingReceiverType: string | null,
  enclosingFuncDeclLine: number | null,
  identLine: number,
): string | null {
  if (!qualifierChain) return null;
  if (enclosingReceiverIdent && qualifierChain === enclosingReceiverIdent) return enclosingReceiverType;
  // Field access on enclosing receiver (`g.pool` inside `func (g *GoRoutineConcurrencyHelper) ...`)
  if (enclosingReceiverIdent && enclosingReceiverType && qualifierChain.startsWith(`${enclosingReceiverIdent}.`)) {
    const rest = qualifierChain.slice(enclosingReceiverIdent.length + 1);
    if (/^[A-Za-z_]\w*$/.test(rest)) {
      const structRe = cachedHoverRe(`gs:${enclosingReceiverType}`, `^\\s*type\\s+${enclosingReceiverType}\\s+struct\\s*\\{`);
      const sIdx = lines.findIndex((l) => structRe.test(l));
      if (sIdx >= 0) {
        const fieldRe = cachedHoverRe(`gfl:${rest}`, `^\\s*${rest}\\s+(?:\\*|\\[\\])*([A-Za-z_]\\w*(?:\\.[A-Za-z_]\\w*)?)\\b`);
        for (let i = sIdx + 1; i < lines.length; i++) {
          if (lines[i].trim().startsWith('}')) break;
          const mField = fieldRe.exec(lines[i]);
          if (mField) return mField[1];
        }
      }
    }
    return null;
  }
  // Simple identifier (`pool.Submit`): inspect enclosing function header & local `var x *Type` / `x := &Type{}` / `NewType(`
  if (/^[A-Za-z_]\w*$/.test(qualifierChain) && enclosingFuncDeclLine != null) {
    const startIdx = Math.max(0, enclosingFuncDeclLine - 1);
    const endIdx = Math.min(lines.length - 1, Math.max(startIdx, identLine - 1));
    const paramRe = cachedHoverRe(`gp:${qualifierChain}`, `\\b${qualifierChain}\\s+\\*?([A-Za-z_]\\w*(?:\\.[A-Za-z_]\\w*)?)\\b`);
    const mParam = paramRe.exec(lines[startIdx] ?? '');
    if (mParam && mParam[1] !== 'func' && mParam[1] !== 'interface' && mParam[1] !== 'struct') return mParam[1];
    const varRe = cachedHoverRe(`gv:${qualifierChain}`, `^\\s*var\\s+${qualifierChain}\\s+\\*?([A-Za-z_]\\w*(?:\\.[A-Za-z_]\\w*)?)\\b`);
    const litRe = cachedHoverRe(`gl:${qualifierChain}`, `\\b${qualifierChain}\\s*:=\\s*&?([A-Za-z_]\\w*(?:\\.[A-Za-z_]\\w*)?)\\s*\\{`);
    for (let i = startIdx + 1; i <= endIdx; i++) {
      const mv = varRe.exec(lines[i]);
      if (mv) return mv[1];
      const ml = litRe.exec(lines[i]);
      if (ml) return ml[1];
    }
  }
  return null;
}

export function inspectMemberAccessAtOffset(
  docText: string,
  identFrom: number,
  lang: SemanticLangKind,
  preSplitLines?: readonly string[],
): MemberAccessContext {
  let p = identFrom - 1;
  while (p >= 0 && (docText[p] === ' ' || docText[p] === '\t')) p--;
  const isDot = p >= 0 && docText[p] === '.' && (p === 0 || docText[p - 1] !== '.');
  let qualifierChain: string | null = null;
  if (isDot) {
    const chainEnd = p;
    let q = p - 1;
    while (q >= 0 && /[A-Za-z0-9_$.\]()]/.test(docText[q])) q--;
    qualifierChain = docText.slice(q + 1, chainEnd).trim() || null;
  }

  let enclosingReceiverIdent: string | null = null;
  let enclosingReceiverType: string | null = null;
  let enclosingFuncDeclLine: number | null = null;
  const prefix = docText.slice(0, Math.max(0, identFrom));
  const prefixLines = prefix.split(/\r?\n/);
  const identLine = prefixLines.length;
  if (lang === 'go') {
    for (let i = prefixLines.length - 1; i >= 0; i--) {
      const t = prefixLines[i].trim();
      const mRecv = /^func\s*\(\s*(?:([A-Za-z_]\w*)\s+)?\*?([A-Za-z_]\w*)(?:\[[^\]]*\])?\s*\)/.exec(t);
      if (mRecv) {
        enclosingReceiverIdent = mRecv[1] ?? null;
        enclosingReceiverType = mRecv[2] ?? null;
        enclosingFuncDeclLine = i + 1;
        break;
      }
      if (/^func\s+[A-Za-z_]\w*\s*(?:\[[^\]]*\])?\s*\(/.test(t)) {
        enclosingFuncDeclLine = i + 1;
        break;
      }
    }
  } else if (lang === 'java' || lang === 'ts' || lang === 'python' || lang === 'rust') {
    for (let i = prefixLines.length - 1; i >= 0; i--) {
      const t = prefixLines[i].trim();
      if (
        (lang === 'python' && /^(?:async\s+)?def\s+[A-Za-z_]\w*\s*\(/.test(t)) ||
        (lang === 'rust' && /^(?:pub(?:\([^)]*\))?\s+)?(?:async\s+)?fn\s+[A-Za-z_]\w*/.test(t)) ||
        (lang === 'ts' && /^(?:export\s+)?(?:public|private|protected|Async|async|static|\s)*(?:function\s+)?[A-Za-z_$][\w$]*\s*(?:<[^>]*>)?\s*\(/.test(t) && !/^(?:if|for|while|switch|catch)\b/.test(t)) ||
        (lang === 'java' && /^(?:public|protected|private|static|final|synchronized|default|abstract|\s)+(?:<[^>{};]+>\s+)?[\w.$?[\]<>]+\s+[A-Za-z_$][\w$]*\s*\(/.test(t))
      ) {
        enclosingFuncDeclLine = i + 1;
        break;
      }
    }
  }
  const inferredTargetType =
    lang === 'go' && isDot
      ? inferGoQualifierTargetType(preSplitLines ?? docText.split(/\r?\n/), qualifierChain, enclosingReceiverIdent, enclosingReceiverType, enclosingFuncDeclLine, identLine)
      : null;
  return {
    isSelector: isDot,
    qualifierChain,
    enclosingReceiverIdent,
    enclosingReceiverType,
    enclosingFuncDeclLine,
    inferredTargetType,
  };
}

function canSelectorMatchSameFileDecl(
  access: MemberAccessContext,
  lang: SemanticLangKind,
  candidateKind: string,
  candidateGoRecvType: string | null,
  candidateDeclLine?: number | null,
): boolean {
  if (!access.isSelector) return true;
  if (candidateKind !== 'method' && candidateKind !== 'field') return false;
  const q = access.qualifierChain ?? '';
  if (!q) return false;
  if (lang === 'go') {
    if (access.enclosingReceiverIdent && q === access.enclosingReceiverIdent) {
      return !candidateGoRecvType || !access.enclosingReceiverType || candidateGoRecvType === access.enclosingReceiverType;
    }
    if (access.inferredTargetType) {
      if (access.inferredTargetType.includes('.')) return false;
      return candidateGoRecvType === access.inferredTargetType;
    }
    if (
      candidateDeclLine != null &&
      access.enclosingFuncDeclLine != null &&
      candidateDeclLine === access.enclosingFuncDeclLine
    ) {
      return false;
    }
    // Chained or non-receiver call (`g.pool.Submit`, `pool.Submit`) inside `(g *GoRoutineConcurrencyHelper)`
    // NEVER resolves to `GoRoutineConcurrencyHelper.Submit`, while still allowing same-file `Pool.Submit`!
    if (access.enclosingReceiverType && candidateGoRecvType === access.enclosingReceiverType && q !== access.enclosingReceiverType) {
      return false;
    }
    return Boolean(candidateGoRecvType);
  }
  if (q === 'this' || q === 'self' || q === 'super' || q === 'cls') return true;
  if (
    candidateDeclLine != null &&
    access.enclosingFuncDeclLine != null &&
    candidateDeclLine === access.enclosingFuncDeclLine
  ) {
    return false;
  }
  return true;
}

export function extractCleanSymbolHoverFromSource(
  docText: string,
  symbol: string,
  lang: SemanticLangKind,
  compact = true,
  identFrom?: number,
): ParsedQuickDoc | null {
  if (!docText || !symbol) return null;
  const lines = docText.split(/\r?\n/);
  const access: MemberAccessContext = identFrom != null
    ? inspectMemberAccessAtOffset(docText, identFrom, lang, lines)
    : { isSelector: false, qualifierChain: null, enclosingReceiverIdent: null, enclosingReceiverType: null, enclosingFuncDeclLine: null, inferredTargetType: null };
  const esc = symbol.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
  // Cached per-(kind, symbol) RegExps: 0 compilations on repeated hovers and 0 inside the line scan.
  const goGroupRe = lang === 'go' && !access.isSelector ? cachedHoverRe(`gg:${esc}`, `^${esc}\\b`) : null;
  const goMethRe = lang === 'go' ? cachedHoverRe(`gm:${esc}`, `^func\\s*\\(\\s*(?:[A-Za-z_]\\w*\\s+)?\\*?([A-Za-z_]\\w*)(?:\\[[^\\]]*\\])?\\s*\\)\\s*${esc}\\s*(?:\\[[^\\]]*\\])?\\s*\\(`) : null;
  const goFnRe = lang === 'go' && !access.isSelector ? cachedHoverRe(`gf:${esc}`, `^func\\s+${esc}\\s*(?:\\[[^\\]]*\\])?\\s*\\(`) : null;
  const goTopRe = lang === 'go' && !access.isSelector ? cachedHoverRe(`gt:${esc}`, `^(var|const|type)\\s+${esc}\\b`) : null;
  const javaTypeRe = lang === 'java' && !access.isSelector ? cachedHoverRe(`jt:${esc}`, `\\b(?:class|interface|enum|record)\\s+${esc}\\b`) : null;
  const javaMethRe = lang === 'java' ? cachedHoverRe(`jm:${esc}`, `^(?:public|protected|private|static|final|synchronized|default|abstract|\\s)+(?:<[^>{};]+>\\s+)?(?:[\\w.$?[\\]]+(?:<[^>{};]+>)?(?:\\[\\])*)\\s+${esc}\\s*\\(`) : null;
  const javaFieldRe = lang === 'java' ? cachedHoverRe(`jf:${esc}`, `^(?:private|protected|public)\\s+(?:static\\s+|final\\s+)*(?:[\\w.$?[\\]]+(?:<[^>{};]+>)?(?:\\[\\])*)\\s+${esc}\\s*[;=]`) : null;
  const genDeclRe = lang !== 'go' && lang !== 'java' && !access.isSelector
    ? cachedHoverRe(`gd:${esc}`, `^(?:export\\s+)?(?:pub\\s+)?(?:async\\s+)?(?:function|fn|def|class|interface|type|struct|enum|trait|const|let)\\s+${esc}\\b`)
    : null;
  const memberRe = lang !== 'go' && lang !== 'java' && access.isSelector
    ? (lang === 'python' ? cachedHoverRe(`mp:${esc}`, `^(?:async\\s+)?def\\s+${esc}\\s*\\(`)
      : lang === 'rust' ? cachedHoverRe(`mr:${esc}`, `^(?:pub(?:\\([^)]*\\))?\\s+)?(?:async\\s+)?fn\\s+${esc}\\b`)
        : lang === 'ts' ? cachedHoverRe(`mt:${esc}`, `^(?:public|private|protected|readonly|static|async|\\s)*${esc}\\s*(?:<[^>]*>)?\\s*\\(`) : null)
    : null;
  let pkgName: string | null = null, inGoGroup: 'var' | 'const' | null = null, declIdx = -1, sig = '', kind = 'symbol';

  for (let i = 0; i < lines.length; i++) {
    const raw = lines[i];
    const trimmed = raw.trim();
    if (!pkgName) {
      const mPkg = /^(?:package\s+([\w.]+)\s*;?)/.exec(trimmed);
      if (mPkg) pkgName = mPkg[1];
    }
    if (trimmed.startsWith('//') || trimmed.startsWith('#') || trimmed.startsWith('/*') || trimmed.startsWith('*')) continue;

    if (lang === 'go') {
      const mGrp = /^(var|const)\s*\(\s*$/.exec(trimmed);
      if (mGrp) { inGoGroup = mGrp[1] as 'var' | 'const'; continue; }
      if (inGoGroup && trimmed.startsWith(')')) { inGoGroup = null; continue; }
      if (!raw.includes(symbol)) continue;
      if (inGoGroup) {
        if (goGroupRe?.test(trimmed)) {
          declIdx = i; sig = `${inGoGroup} ${trimmed.replace(/\s*\/\/.*$/, '')}`; kind = inGoGroup === 'const' ? 'constant' : 'variable'; break;
        }
        continue;
      }
      const mMeth = goMethRe!.exec(trimmed);
      if (mMeth) {
        if (canSelectorMatchSameFileDecl(access, lang, 'method', mMeth[1], i + 1)) {
          declIdx = i; sig = trimmed.replace(/\s*\{\s*$/, ''); kind = 'method'; break;
        }
        continue;
      }
      if (goFnRe?.test(trimmed)) { declIdx = i; sig = trimmed.replace(/\s*\{\s*$/, ''); kind = 'function'; break; }
      const mTop = goTopRe?.exec(trimmed);
      if (mTop) {
        declIdx = i; sig = trimmed.replace(/\s*\{\s*$/, '').replace(/\s*\/\/.*$/, '');
        kind = mTop[1] === 'type' ? 'type' : mTop[1] === 'const' ? 'constant' : 'variable'; break;
      }
    } else if (!raw.includes(symbol)) {
      continue;
    } else if (lang === 'java') {
      if (javaTypeRe?.test(trimmed)) { declIdx = i; sig = trimmed.replace(/\s*\{\s*$/, ''); kind = 'type'; break; }
      if (javaMethRe!.test(trimmed)) {
        if (canSelectorMatchSameFileDecl(access, lang, 'method', null, i + 1)) { declIdx = i; sig = trimmed.replace(/\s*\{\s*$/, ''); kind = 'method'; break; }
        continue;
      }
      if (javaFieldRe!.test(trimmed)) {
        if (canSelectorMatchSameFileDecl(access, lang, 'field', null, i + 1)) { declIdx = i; sig = trimmed.replace(/;\s*$/, ''); kind = 'field'; break; }
        continue;
      }
    } else if (genDeclRe) {
      if (genDeclRe.test(trimmed)) { declIdx = i; sig = trimmed.replace(/\s*[:{]\s*$/, ''); kind = inferKindFromSignature(sig); break; }
    } else if (memberRe && memberRe.test(trimmed) && !/^(?:if|for|while|switch|catch|return)\b/.test(trimmed)) {
      if (canSelectorMatchSameFileDecl(access, lang, 'method', null, i + 1)) { declIdx = i; sig = trimmed.replace(/\s*[:{]\s*$/, ''); kind = 'method'; break; }
    }
  }

  if (declIdx < 0) return null;

  // Strictly collect ONLY contiguous doc comments IMMEDIATELY above `declIdx`; stop at any blank or code line!
  const docLines: string[] = [];
  let j = declIdx - 1;
  // Skip annotations directly attached to Java/Python/TS/Rust declarations (@Override, #[derive]).
  while (j >= 0 && /^(?:@\w+|#\[)/.test(lines[j].trim())) j--;

  if (j >= 0 && lines[j].trim().endsWith('*/')) {
    while (j >= 0) {
      const t = lines[j].trim();
      docLines.unshift(t.replace(/^\/\*\*?/, '').replace(/\*\/$/, '').replace(/^\*\s?/, '').trim());
      if (t.startsWith('/*')) break;
      j--;
    }
  } else {
    while (j >= 0) {
      const t = lines[j].trim();
      if (!t) break; // Blank line boundary — NEVER scoop unrelated comments above!
      if (t.startsWith('//')) docLines.unshift(t.replace(/^\/\/\/?\s?/, ''));
      else if ((lang === 'python' || lang === 'shell') && t.startsWith('#') && !t.startsWith('#!')) docLines.unshift(t.replace(/^#\s?/, ''));
      else break;
      j--;
    }
  }

  return sanitizeAndSplitHoverDoc({
    symbol,
    kind,
    packageName: pkgName,
    signature: sig,
    rawDoc: docLines.filter(Boolean).join('\n'),
    compact,
  });
}

function appendInlineMarkdown(parent: HTMLElement, text: string): void {
  const tokenRe = /`([^`]+)`|\[([^\]]+)\]\((https?:\/\/[^)\s]+)\)/g;
  let last = 0;
  let m: RegExpExecArray | null;
  while ((m = tokenRe.exec(text)) !== null) {
    if (m.index > last) parent.appendChild(document.createTextNode(text.slice(last, m.index)));
    if (m[1] != null) {
      const code = document.createElement('code');
      code.className = 'cm-ide-qdoc-inline-code';
      code.textContent = m[1];
      parent.appendChild(code);
    } else if (m[2] && m[3]) {
      const a = document.createElement('a');
      a.className = 'cm-ide-qdoc-link';
      a.href = m[3];
      a.target = '_blank';
      a.rel = 'noopener noreferrer';
      a.textContent = m[2].replace(/`/g, '');
      parent.appendChild(a);
    }
    last = m.index + m[0].length;
  }
  if (last < text.length) parent.appendChild(document.createTextNode(text.slice(last)));
}

function renderColoredSignature(sig: string, lang: SemanticLangKind): HTMLElement {
  const pre = document.createElement('pre');
  pre.className = 'cm-ide-qdoc-sig';
  pre.dataset.testid = 'ide-quick-doc-signature';
  const spans = classifySemanticTokens(sig, lang === 'other' ? 'go' : lang);
  let cursor = 0;
  for (const sp of spans) {
    if (sp.from < cursor) continue;
    if (sp.from > cursor) pre.appendChild(document.createTextNode(sig.slice(cursor, sp.from)));
    const el = document.createElement('span');
    el.className = `cm-syn-${sp.role}`;
    el.textContent = sig.slice(sp.from, sp.to);
    pre.appendChild(el);
    cursor = sp.to;
  }
  if (cursor < sig.length) pre.appendChild(document.createTextNode(sig.slice(cursor)));
  return pre;
}

const quickDocTheme = EditorView.baseTheme({
  '.cm-tooltip.cm-ide-qdoc-wrap, .cm-ide-qdoc-card, .cm-ide-quick-doc': {
    maxWidth: 'min(520px, calc(100vw - 24px))', backgroundColor: 'var(--surface)', color: 'var(--text)',
    border: '1px solid var(--border-strong)', borderRadius: 'var(--radius-m)', boxShadow: 'var(--shadow-card)',
    padding: '0', fontFamily: 'var(--font-ui)', fontSize: 'var(--fs-xs)', lineHeight: '1.45', overflow: 'hidden',
  },
  '.cm-ide-qdoc-head': { display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 'var(--sp-3)', padding: 'var(--sp-2) var(--sp-3)', backgroundColor: 'var(--surface-2)', borderBlockEnd: '1px solid var(--separator)' },
  '.cm-ide-qdoc-pkg': { fontFamily: 'var(--font-mono)', color: 'var(--text-dim)', overflow: 'hidden', textOverflow: 'ellipsis', whiteSpace: 'nowrap' },
  '.cm-ide-qdoc-kind': { padding: '0 6px', borderRadius: 'var(--radius-s)', backgroundColor: 'var(--accent-soft)', color: 'var(--accent-text)', fontWeight: '600', flexShrink: '0' },
  '.cm-ide-qdoc-sig, .cm-ide-qd-sig': { margin: '0', padding: 'var(--sp-2) var(--sp-3)', backgroundColor: 'var(--syn-bg)', color: 'var(--syn-fg)', fontFamily: 'var(--font-mono)', fontSize: 'var(--fs-xs)', whiteSpace: 'pre-wrap', wordBreak: 'break-word', borderBlockEnd: '1px solid var(--separator)' },
  '.cm-ide-qdoc-body, .cm-ide-qd-body': { padding: 'var(--sp-2) var(--sp-3)', maxHeight: '160px', overflowY: 'auto', whiteSpace: 'pre-line' },
  '.cm-ide-qdoc-body.is-expanded': { maxHeight: '280px' },
  '.cm-ide-qdoc-p': { margin: '0 0 var(--sp-2) 0', color: 'var(--text)' },
  '.cm-ide-qdoc-p:last-child': { marginBlockEnd: '0' },
  '.cm-ide-qdoc-inline-code': { fontFamily: 'var(--font-mono)', padding: '0 4px', borderRadius: 'var(--radius-s)', backgroundColor: 'var(--surface-2)' },
  '.cm-ide-qdoc-link, .cm-ide-qdoc-act, .cm-ide-qd-btn': { appearance: 'none', background: 'transparent', border: 'none', padding: '0', color: 'var(--accent-text)', fontSize: 'var(--fs-xs)', fontFamily: 'var(--font-ui)', cursor: 'pointer', textDecoration: 'none' },
  '.cm-ide-qdoc-link:hover, .cm-ide-qdoc-act:hover, .cm-ide-qd-btn:hover': { textDecoration: 'underline' },
  '.cm-ide-qdoc-qf': { fontWeight: '600', color: 'var(--accent-text)' },
  '.cm-ide-qdoc-foot, .cm-ide-qd-footer': { display: 'flex', alignItems: 'center', gap: 'var(--sp-4)', flexWrap: 'wrap', padding: 'var(--sp-2) var(--sp-3)', backgroundColor: 'var(--surface-2)', borderBlockStart: '1px solid var(--separator)' },
});

export interface CreateIdeHoverOptions {
  filePath: string; language?: string; root?: string; connectionId?: string | null; projectFolders?: string[];
  getPreferences?: () => Pick<IdeEditorPreferences, 'compactHover'>;
  onDefinitionJump?: ((target: { path?: string; line: number; column: number; symbol?: string; originLine?: number; originColumn?: number }) => void) | null;
  onFindUsages?: ((ctx: { line: number; column: number; symbol?: string }) => void) | null;
  onQuickFix?: ((ctx: { line: number; column: number; symbol?: string }) => void) | null;
}

function isDepManifestPath(filePath: string): boolean {
  const b = filePath.split('?')[0].split('/').pop()?.toLowerCase() ?? '';
  return b === 'go.mod' || b === 'pom.xml' || b.startsWith('build.gradle') || b === 'package.json' || b === 'cargo.toml' || b === 'requirements.txt' || b === 'pyproject.toml';
}

export interface IdeHoverRequestPayload {
  target: {
    kind: 'local' | 'ssh';
    root: string;
    connection_id: string | null;
    additional_roots?: string[];
  };
  path: string;
  content: string;
  line: number;
  character: number;
  project_folders?: string[];
}

export function buildIdeHoverRequest(params: {
  root?: string;
  filePath?: string;
  content: string;
  line: number;
  character: number;
  connectionId?: string | null;
  projectFolders?: string[];
}): IdeHoverRequestPayload | null {
  const root = (params.root ?? '').trim();
  const filePath = (params.filePath ?? '').trim();
  if (!root || !filePath) return null;
  if (filePath.startsWith('untitled:') || isSecretIdePath(filePath)) return null;
  if (!Number.isFinite(params.line) || params.line < 1) return null;
  if (!Number.isFinite(params.character) || params.character < 0) return null;
  const folders = Array.isArray(params.projectFolders) && params.projectFolders.length > 0
    ? params.projectFolders
    : undefined;
  return {
    target: {
      kind: params.connectionId ? 'ssh' : 'local',
      root,
      connection_id: params.connectionId ?? null,
      ...(folders ? { additional_roots: folders } : {}),
    },
    path: filePath,
    content: params.content,
    line: Math.floor(params.line),
    character: Math.floor(params.character),
    ...(folders ? { project_folders: folders } : {}),
  };
}

export function hasLintDiagnosticAtPos(state: EditorState, pos: number): boolean {
  let covered = false;
  forEachDiagnostic(state, (_d, from, to) => {
    if (!covered && pos >= from && pos <= to) covered = true;
  });
  return covered;
}

function hasLintDiagnosticAtLine(state: EditorState, lineNo: number): boolean {
  if (lineNo < 1 || lineNo > state.doc.lines) return false;
  const ln = state.doc.line(lineNo);
  let covered = false;
  forEachDiagnostic(state, (_d, from, to) => {
    if (!covered && from <= ln.to && to >= ln.from) covered = true;
  });
  return covered;
}

export function shouldShowInspectionHoverFallback(params: {
  hasParsedDoc: boolean;
  hasPrimaryLineFix: boolean;
  hasLintAtPos: boolean;
}): boolean {
  return !params.hasParsedDoc && params.hasPrimaryLineFix && !params.hasLintAtPos;
}

export function createIdeHoverExtension(opts: CreateIdeHoverOptions): Extension {
  const lang = detectSemanticLang(opts.filePath, opts.language);
  const tip = hoverTooltip(async (view, pos) => {
    if (isDepManifestPath(opts.filePath)) return null;
    const initialDoc = view.state.doc;
    const isCurrent = () => isHoverStillCurrent(view, initialDoc);
    const isCompact = (opts.getPreferences ? opts.getPreferences() : readIdeEditorPreferences()).compactHover !== false;
    const [lspMod, { queryPooledLspCodeActions }] = await Promise.all([
      import('./cm-ide-lsp.ts'),
      import('./cm-ide-lsp-requests.ts'),
    ]);
    if (!isCurrent()) return null;
    const {
      hasWarmPooledLspClient, normalizeIdeLspLanguage, queryPooledLspDefinitionOnly,
      queryPooledLspHoverOnly, resolveIdeLspModuleRoot, toAbsoluteIdeFilePath, tokenSpanAtPos,
    } = lspMod;
    const ln = initialDoc.lineAt(pos), lineNo = ln.number, char0 = pos - ln.from;
    const docReader = createLazyDocReader(initialDoc);
    const span = tokenSpanAtPos(view.state, pos);
    const word = span && !span.isStringPath && span.word && !/^\d+$/.test(span.word) ? span.word : '';
    const isSelector = span ? isSelectorTokenOnLine(ln.text, span.from - ln.from) : false;
    const hoverWord = word && !isSelector && (CONTROL_KW.has(word) || GENERAL_KW.has(word)) ? '' : word;
    const serverLang = normalizeIdeLspLanguage(opts.language || lang) ?? (opts.language || lang);
    const resolvedLspRoot = opts.root ? resolveIdeLspModuleRoot(opts.root, opts.filePath, opts.projectFolders) : '';
    const warmLsp = Boolean(resolvedLspRoot && serverLang && hasWarmPooledLspClient(serverLang, resolvedLspRoot, opts.connectionId, toAbsoluteIdeFilePath(resolvedLspRoot, opts.filePath)));
    const lineFixes = getIdeQuickFixesAtLine(view.state, lineNo);
    const hasLineDiag = hasLintDiagnosticAtLine(view.state, lineNo);
    // Start hover, definition, and (only when diagnostics overlap the line) code actions concurrently without flattening the doc rope.
    const pooledHoverPromise = hoverWord ? queryPooledLspHoverOnly(view, pos) : null;
    const pooledDefPromise = hoverWord && warmLsp ? queryPooledLspDefinitionOnly(view, pos) : null;
    const lspFixesPromise = (hasLineDiag || lineFixes.length > 0) && warmLsp
      ? queryPooledLspCodeActions(view, lineNo)
        .then((r) => (r ?? []).filter((f) =>
          f.edits.length > 0 && !f.workspaceEdit?.error
          && (!f.workspaceEdit || f.workspaceEdit.operations.every((op) => op.kind === 'edit'))
          && f.edits.every((e) => e.path === f.edits[0].path)))
        .catch(() => [])
      : null;
    const primaryLineFix = lineFixes[0] ?? null;
    const primaryDetFix = !warmLsp ? (computeDeterministicQuickFixes(docReader.read(), opts.filePath, opts.language, lineNo, word || undefined).find((f) => f.isPreferred) ?? null) : null;

    const { parsed: resolvedDoc, stale } = await resolveIdeHoverPipeline<ParsedQuickDoc>({
      hoverWord, warmLsp, filePath: opts.filePath, isCurrent,
      queryPooledHover: () => pooledHoverPromise,
      queryPooledDef: () => pooledDefPromise,
      parsePooledMarkdown: (hoverMd) => sanitizeAndSplitHoverDoc({ symbol: hoverWord, rawDoc: hoverMd, definedIn: null, compact: isCompact }),
      getDocText: () => docReader.read(),
      queryColdHttpHover: async (docText) => {
        const hoverPayload = buildIdeHoverRequest({ root: opts.root, filePath: opts.filePath, content: docText, line: lineNo, character: char0, connectionId: opts.connectionId, projectFolders: opts.projectFolders });
        if (!hoverPayload) return null;
        try {
          const { api } = await import('../api/client.ts');
          const hoverStartMs = typeof performance !== 'undefined' ? performance.now() : 0;
          const sig = typeof AbortSignal !== 'undefined' && typeof AbortSignal.timeout === 'function' ? AbortSignal.timeout(5000) : undefined;
          const resp = await api.post<{ found?: boolean; symbol?: string; kind?: string; package_name?: string | null; signature?: string; summary?: string; full_doc?: string | null; defined_in?: { path: string; line: number } | null }>('/ide/lsp/hover', hoverPayload, sig);
          if (hoverStartMs > 0 && typeof performance !== 'undefined' && typeof window !== 'undefined') {
            window.dispatchEvent(new CustomEvent('otto:ide-analysis-sample', { detail: { op: 'hover', durationMs: Math.max(0, performance.now() - hoverStartMs), path: opts.filePath } }));
          }
          if (!isCurrent() || !resp?.found || !(resp.signature || resp.summary || resp.full_doc)) return null;
          const respSameFile = resp.defined_in?.path === opts.filePath;
          const mGoRecv = resp.signature ? /^func\s*\(\s*(?:[A-Za-z_]\w*\s+)?\*?([A-Za-z_]\w*)/.exec(resp.signature.trim()) : null;
          const access = span ? inspectMemberAccessAtOffset(docText, span.from, lang) : { isSelector: false, qualifierChain: null, enclosingReceiverIdent: null, enclosingReceiverType: null, enclosingFuncDeclLine: null, inferredTargetType: null };
          const mismatchedSameFile = respSameFile && access.isSelector && !canSelectorMatchSameFileDecl(access, lang, resp.kind || (mGoRecv ? 'method' : 'symbol'), mGoRecv?.[1] ?? null, resp.defined_in?.line ?? null);
          if (mismatchedSameFile) return null;
          return sanitizeAndSplitHoverDoc({ symbol: resp.symbol || hoverWord, kind: resp.kind, packageName: resp.package_name, signature: resp.signature, rawDoc: resp.summary, fullDoc: resp.full_doc, definedIn: resp.defined_in, compact: isCompact });
        } catch { return null; }
      },
      extractLocalSourceFallback: (docText) => extractCleanSymbolHoverFromSource(docText, hoverWord, lang, isCompact, span?.from),
    });
    if (stale) return null;
    let parsed: ParsedQuickDoc | null = resolvedDoc;
    if (
      shouldShowInspectionHoverFallback({
        hasParsedDoc: Boolean(parsed),
        hasPrimaryLineFix: Boolean(primaryLineFix),
        hasLintAtPos: hasLintDiagnosticAtPos(view.state, pos),
      }) &&
      primaryLineFix
    ) {
      parsed = { symbol: word || `Line ${lineNo}`, kind: 'inspection', packageName: null, signature: ln.text.trim(), summary: `Quick Fix available: ${primaryLineFix.title}`, moreParagraphs: [], externalLinks: [], definedIn: null };
    }
    if (!parsed) return null;

    const doc = parsed;
    return {
      pos: span ? span.from : ln.from, end: span ? span.to : ln.to, above: true,
      create() {
        const dom = document.createElement('div'); dom.className = 'cm-ide-qdoc-card'; dom.dataset.testid = 'ide-quick-doc-hover';
        const head = document.createElement('div'); head.className = 'cm-ide-qdoc-head';
        const pkgEl = document.createElement('span'); pkgEl.className = 'cm-ide-qdoc-pkg'; pkgEl.textContent = doc.packageName ? `package ${doc.packageName}` : doc.symbol;
        const kindEl = document.createElement('span'); kindEl.className = 'cm-ide-qdoc-kind'; kindEl.textContent = doc.kind;
        head.append(pkgEl, kindEl); dom.appendChild(head);
        dom.appendChild(renderColoredSignature(doc.signature, lang));

        if (doc.summary || doc.moreParagraphs.length > 0) {
          const body = document.createElement('div'); body.className = `cm-ide-qdoc-body${!isCompact ? ' is-expanded' : ''}`;
          if (doc.summary) {
            const p = document.createElement('p'); p.className = 'cm-ide-qdoc-p'; p.dataset.testid = 'ide-quick-doc-summary';
            appendInlineMarkdown(p, doc.summary); body.appendChild(p);
          }
          if (doc.moreParagraphs.length > 0) {
            const extraWrap = document.createElement('div'); extraWrap.hidden = isCompact;
            for (const mp of doc.moreParagraphs) { const p = document.createElement('p'); p.className = 'cm-ide-qdoc-p'; appendInlineMarkdown(p, mp); extraWrap.appendChild(p); }
            const moreBtn = document.createElement('button'); moreBtn.type = 'button'; moreBtn.className = 'cm-ide-qdoc-act'; moreBtn.dataset.testid = 'ide-hover-expand-btn'; moreBtn.textContent = isCompact ? 'Show full documentation' : 'Show less';
            moreBtn.addEventListener('click', (e) => { e.preventDefault(); e.stopPropagation(); extraWrap.hidden = !extraWrap.hidden; body.classList.toggle('is-expanded', !extraWrap.hidden); moreBtn.textContent = extraWrap.hidden ? 'Show full documentation' : 'Show less'; });
            body.append(extraWrap, moreBtn);
          }
          dom.appendChild(body);
        }

        const foot = document.createElement('div'); foot.className = 'cm-ide-qdoc-foot';
        let liveDefinedIn = doc.definedIn;
        let qfBtnEl: HTMLButtonElement | null = null;
        let moreQfEl: HTMLButtonElement | null = null;

        const renderQuickFixButtons = (
          lspFix: { title: string; edits: Parameters<typeof applyConcreteEditsToView>[1] } | null,
        ) => {
          const best = lspFix ?? primaryLineFix ?? primaryDetFix;
          if (!best) return;
          if (!qfBtnEl) {
            qfBtnEl = document.createElement('button');
            qfBtnEl.type = 'button';
            qfBtnEl.className = 'cm-ide-qdoc-act cm-ide-qdoc-qf';
            qfBtnEl.dataset.testid = 'ide-hover-quickfix-btn';
            qfBtnEl.addEventListener('mousedown', (e) => { e.preventDefault(); e.stopPropagation(); });
            foot.prepend(qfBtnEl);
          }
          qfBtnEl.textContent = `Quick Fix: ${best.title} (⌥⏎)`;
          qfBtnEl.onclick = (e) => {
            e.preventDefault();
            e.stopPropagation();
            if (lspFix) applyConcreteEditsToView(view, lspFix.edits);
            else if (primaryLineFix) applyClientQuickFix(view, primaryLineFix);
            else if (primaryDetFix) applyConcreteEditsToView(view, primaryDetFix.edits, opts.filePath);
          };
          if (opts.onQuickFix && !moreQfEl) {
            moreQfEl = document.createElement('button');
            moreQfEl.type = 'button';
            moreQfEl.className = 'cm-ide-qdoc-act';
            moreQfEl.textContent = 'More actions... (⌥⏎)';
            moreQfEl.addEventListener('mousedown', (e) => { e.preventDefault(); e.stopPropagation(); });
            moreQfEl.addEventListener('click', (e) => { e.preventDefault(); e.stopPropagation(); opts.onQuickFix?.({ line: lineNo, column: char0 + 1, symbol: word || undefined }); });
            qfBtnEl.after(moreQfEl);
          }
          if (!foot.isConnected && foot.childElementCount > 0) dom.appendChild(foot);
        };

        renderQuickFixButtons(null);

        if (opts.onDefinitionJump && doc.kind !== 'inspection') {
          const defBtn = document.createElement('button'); defBtn.type = 'button'; defBtn.className = 'cm-ide-qdoc-act'; defBtn.dataset.testid = 'ide-hover-def-btn'; defBtn.textContent = 'Definition (⌘B)';
          defBtn.addEventListener('click', (e) => {
            e.preventDefault();
            e.stopPropagation();
            opts.onDefinitionJump?.(liveDefinedIn
              ? { path: liveDefinedIn.path, line: liveDefinedIn.line, column: 1, symbol: doc.symbol, originLine: lineNo, originColumn: char0 + 1 }
              : { line: lineNo, column: char0 + 1, symbol: doc.symbol, originLine: lineNo, originColumn: char0 + 1 });
          });
          foot.appendChild(defBtn);
        }
        if (opts.onFindUsages && doc.kind !== 'inspection') {
          const usgBtn = document.createElement('button'); usgBtn.type = 'button'; usgBtn.className = 'cm-ide-qdoc-act'; usgBtn.dataset.testid = 'ide-hover-usages-btn'; usgBtn.textContent = 'Find Usages (⌥F7)';
          usgBtn.addEventListener('click', (e) => { e.preventDefault(); e.stopPropagation(); opts.onFindUsages?.({ line: lineNo, column: char0 + 1, symbol: doc.symbol }); });
          foot.appendChild(usgBtn);
        }
        for (const ext of doc.externalLinks.slice(0, 1)) {
          const a = document.createElement('a'); a.className = 'cm-ide-qdoc-link'; a.href = ext.url; a.target = '_blank'; a.rel = 'noopener noreferrer'; a.textContent = 'pkg.go.dev ↗';
          foot.appendChild(a);
        }
        if (foot.childElementCount > 0) dom.appendChild(foot);

        // Hydrate definition location & LSP code actions asynchronously after immediate paint.
        if (pooledDefPromise) {
          void pooledDefPromise.then((d) => {
            if (d && dom.isConnected && isCurrent()) liveDefinedIn = { path: d.path, line: d.line };
          });
        }
        if (lspFixesPromise) {
          void lspFixesPromise.then((fixes) => {
            if (!dom.isConnected || !isCurrent()) return;
            const preferred = fixes.find((f) => f.isPreferred) ?? fixes[0] ?? null;
            if (preferred) renderQuickFixButtons(preferred);
          });
        }
        return { dom };
      },
    };
  }, { hoverTime: 120 });

  return [quickDocTheme, tip];
}
