/** Split a title into highlighted/plain runs from matched character indices. */
export function titleSegments(title: string, indices: number[]): { text: string; hl: boolean }[] {
  if (indices.length === 0) return [{ text: title, hl: false }];
  const set = new Set(indices);
  const segs: { text: string; hl: boolean }[] = [];
  let cur = '';
  let curHl = set.has(0);
  for (let i = 0; i < title.length; i++) {
    const hl = set.has(i);
    if (hl !== curHl && cur) {
      segs.push({ text: cur, hl: curHl });
      cur = '';
    }
    curHl = hl;
    cur += title[i];
  }
  if (cur) segs.push({ text: cur, hl: curHl });
  return segs;
}
