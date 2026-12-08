// G-579: property test for the commit-graph lane layout (graph-lanes.ts).
// A seeded generator of DAGs — branches, merges, octopus merges, several
// roots — and, for 1,000 seeds, the drawing never leaves a gap or a stub:
// every lane leaving a row enters the next one, nothing dangles past the
// oldest commit, a node's column is never also a pass-through, tips and
// roots are exactly the commits without children / parents, and a paged
// (resumed) layout equals the one-shot layout.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import { layoutLanes, MAX_DRAW_COLS, type LaneRow } from '../src/modules/git/graph-lanes.ts';
import type { CommitInfo } from '../src/lib/api/types';

/** mulberry32: a tiny deterministic PRNG, so a failing seed replays. */
function rng(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/** Newest-first history of `n` commits (creation order reversed, so every
 *  child precedes its parents, as `git log --topo-order` lists them). */
function history(seed: number, n: number): { commits: CommitInfo[]; names: Map<string, string> } {
  const r = rng(seed);
  const pick = <T,>(xs: T[]): T => xs[Math.floor(r() * xs.length)];
  const made: CommitInfo[] = [];
  let tips: string[] = [];
  for (let i = 0; i < n; i++) {
    const sha = `c${i}`;
    const parents: string[] = [];
    if (i > 0 && r() > 0.04) {
      // Continue a branch, or branch off a recent commit.
      const recent = made.slice(-30).map((c) => c.sha);
      parents.push(r() < 0.7 && tips.length ? pick(tips) : pick(recent));
      // Merge (or octopus) other open branches in; keep the width bounded.
      const merges = tips.length > 6 ? 2 : r() < 0.15 ? 1 : r() < 0.03 ? 3 : 0;
      for (let m = 0; m < merges; m++) {
        const p = pick(tips.length ? tips : recent);
        if (!parents.includes(p)) parents.push(p);
      }
    }
    tips = tips.filter((t) => !parents.includes(t));
    tips.push(sha);
    made.push({ sha, short_sha: sha, author: 'dev', date: '2026-10-01T00:00:00Z', subject: sha, parents, refs: [] });
  }
  const names = new Map<string, string>();
  for (const t of tips) if (r() < 0.5) names.set(t, `b-${t}`);
  return { commits: made.reverse(), names };
}

/** Columns a row hands down to the next one. */
function down(row: LaneRow): Set<number> {
  const s = new Set<number>();
  for (const l of row.lines) {
    if (l.kind === 'vert') s.add(l.fromCol);
    if (l.kind === 'merge-in' && l.toCol !== row.col) s.add(l.toCol);
  }
  if (row.hasBelow) s.add(row.col);
  return s;
}

/** Columns a row expects from the row above. */
function up(row: LaneRow): Set<number> {
  const s = new Set<number>();
  for (const l of row.lines) if (l.kind === 'vert' || l.kind === 'converge') s.add(l.fromCol);
  if (row.hasAbove) s.add(row.col);
  return s;
}

const key = (rows: LaneRow[]) =>
  rows.map((r) => [r.commit.sha, r.col, r.color, r.branch, r.hasAbove, r.hasBelow, r.hiddenLanes, r.lines]);

test('G-579: 1,000 random histories lay out without gaps, stubs or lane reuse', () => {
  let checked = 0;
  for (let seed = 1; seed <= 1000; seed++) {
    const { commits, names } = history(seed, 20 + (seed % 60));
    const out = layoutLanes(commits, names, null);
    const where = (i: number) => `seed ${seed}, row ${i} (${commits[i].sha})`;
    const hasChild = new Set(commits.flatMap((c) => c.parents));
    out.rows.forEach((row, i) => {
      assert.equal(row.hasAbove, hasChild.has(row.commit.sha), `tip iff no child: ${where(i)}`);
      assert.equal(row.hasBelow, row.commit.parents.length > 0, `root iff no parent: ${where(i)}`);
      const verts = row.lines.filter((l) => l.kind === 'vert').map((l) => l.fromCol);
      assert.ok(!verts.includes(row.col), `node column is not a pass-through: ${where(i)}`);
      assert.equal(new Set(verts).size, verts.length, `one pass-through per column: ${where(i)}`);
    });
    if (out.widest <= MAX_DRAW_COLS) {
      checked++;
      assert.deepEqual([...up(out.rows[0])], [], `nothing enters the first row: seed ${seed}`);
      for (let i = 0; i + 1 < out.rows.length; i++) {
        assert.deepEqual([...down(out.rows[i])].sort(), [...up(out.rows[i + 1])].sort(), `no gap or stub: ${where(i)}`);
      }
      assert.deepEqual([...down(out.rows[out.rows.length - 1])], [], `nothing dangles past the oldest: seed ${seed}`);
    }
    // Paged: the first k rows, then the whole list (pages are appended with
    // `concat`, so the objects are shared) resumes and matches.
    const k = 1 + (seed % (commits.length - 1));
    const first = layoutLanes(commits.slice(0, k), names, null);
    const paged = layoutLanes(commits.slice(0, k).concat(commits.slice(k)), names, first.memo);
    assert.equal(paged.laidOut, commits.length - k, `resumed, not re-laid: seed ${seed}`);
    assert.deepEqual(key(paged.rows), key(out.rows), `paged = one-shot: seed ${seed}`);
    assert.equal(paged.widest, out.widest);
  }
  assert.ok(checked >= 950, `continuity checked on ${checked} of 1000 seeds (the rest exceed the drawn columns)`);
});
