// Which lines a diff hunk covers, in words: Git's Changes and a thread's
// Changes panel say the same (unit/gitHunkLabel.test.ts).

/** `@@ -40,9 +41,12 @@ fn x` → "Lines 41 to 52". A part that only removes a
 *  whole file is named by its old lines. Anything unreadable stays as it is. */
export function hunkRange(header: string): string {
  const m = /^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/.exec(header);
  if (!m) return header;
  const added = Number(m[4] ?? 1);
  const start = Number(added ? m[3] : m[1]);
  const count = added || Number(m[2] ?? 1);
  return count > 1 ? `Lines ${start} to ${start + count - 1}` : `Line ${start}`;
}
