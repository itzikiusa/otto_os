export function partitionSelectedForDelete(
  selected: ReadonlySet<number>,
  rowCount: number,
  visibleSet?: ReadonlySet<number>,
): { all: number[]; visible: number[]; hiddenCount: number } {
  const all = [...selected].filter((i) => i >= 0 && i < rowCount);
  if (!visibleSet) return { all, visible: all, hiddenCount: 0 };
  const visible = all.filter((i) => visibleSet.has(i));
  return { all, visible, hiddenCount: all.length - visible.length };
}
