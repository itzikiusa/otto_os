import type { SemanticTokenSpan } from './cm-ide-semantic-model.ts';

/** Classify the comment, its documentation tags and named parameters. */
export function classifyDocComment(text: string, baseFrom: number, out: SemanticTokenSpan[]): void {
  out.push({ from: baseFrom, to: baseFrom + text.length, role: 'doc-comment', text });
  const tagRe = /(@(?:param|return|returns|throws|exception|see|since|deprecated|author))\b(?:\s+([A-Za-z_$][\w$]*))?/g;
  for (let m: RegExpExecArray | null; (m = tagRe.exec(text)) !== null; ) {
    const tFrom = baseFrom + m.index;
    out.push({ from: tFrom, to: tFrom + m[1].length, role: 'doc-tag', text: m[1] });
    if (m[2] && m[1] === '@param') {
      const pIdx = m[0].lastIndexOf(m[2]);
      out.push({ from: tFrom + pIdx, to: tFrom + pIdx + m[2].length, role: 'doc-param', text: m[2] });
    }
  }
}
