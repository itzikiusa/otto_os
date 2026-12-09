// Cheap SQL highlighter for the builder's preview (keywords, strings, names, numbers).

const KW = /^(SELECT|DISTINCT|FROM|WHERE|AND|OR|NOT|IN|IS|NULL|LIKE|BETWEEN|GROUP|BY|HAVING|ORDER|ASC|DESC|NULLS|FIRST|LAST|LIMIT|OFFSET|AS|ON|INNER|LEFT|RIGHT|FULL|OUTER|CROSS|JOIN|USING|TRUE|FALSE|COUNT|SUM|AVG|MIN|MAX|GROUP_CONCAT|STRING_AGG|uniqExact|uniq|groupArray)$/;

export function highlightSql(sql: string): { t: string; c: string }[] {
  const out: { t: string; c: string }[] = [];
  const re = /('(?:[^'\\]|\\.|'')*')|(`(?:[^`]|``)*`|"(?:[^"]|"")*")|(\b\d+(?:\.\d+)?\b)|([A-Za-z_][A-Za-z0-9_]*)|(\s+|.)/g;
  let m: RegExpExecArray | null;
  while ((m = re.exec(sql))) {
    if (m[1]) out.push({ t: m[1], c: 'str' });
    else if (m[2]) out.push({ t: m[2], c: 'id' });
    else if (m[3]) out.push({ t: m[3], c: 'num' });
    else if (m[4]) out.push({ t: m[4], c: KW.test(m[4]) ? 'kw' : '' });
    else out.push({ t: m[5], c: '' });
  }
  return out;
}
