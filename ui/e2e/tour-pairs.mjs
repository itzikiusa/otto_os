#!/usr/bin/env node
// G-577: pair two tour runs (e2e/desktop-git-tour.spec.ts, OTTO_TOUR_DIR) by
// file name and list the screenshots whose pixels differ by more than a
// threshold (default 100 px: antialiasing noise is not a change), or that
// exist on one side only. Exit 1 when any pair differs.
// Usage: node e2e/tour-pairs.mjs <before> <after> [threshold-px]
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { chromium } from '@playwright/test';

const [a, b, limit = '100'] = process.argv.slice(2);
if (!a || !b) {
  console.error('usage: node e2e/tour-pairs.mjs <before-dir> <after-dir> [threshold-px]');
  process.exit(2);
}
const pngs = (d) => new Set(readdirSync(d).filter((f) => f.endsWith('.png')));
const [left, right] = [pngs(a), pngs(b)];
const browser = await chromium.launch();
const page = await browser.newPage();
/** Differing pixels of two PNGs (decoded by the browser), Infinity on a size change. */
const differing = (x, y) =>
  page.evaluate(async ([x, y]) => {
    const img = (s) => new Promise((ok) => { const i = new Image(); i.onload = () => ok(i); i.src = `data:image/png;base64,${s}`; });
    const px = (i) => { const c = new OffscreenCanvas(i.width, i.height).getContext('2d'); c.drawImage(i, 0, 0); return c.getImageData(0, 0, i.width, i.height).data; };
    const [p, q] = await Promise.all([img(x), img(y)]);
    if (p.width !== q.width || p.height !== q.height) return Infinity;
    const [u, v] = [px(p), px(q)];
    let n = 0;
    for (let i = 0; i < u.length; i += 4) if (u[i] !== v[i] || u[i + 1] !== v[i + 1] || u[i + 2] !== v[i + 2]) n++;
    return n;
  }, [readFileSync(join(a, `${x}`)).toString('base64'), readFileSync(join(b, `${x}`)).toString('base64')]);
let diffs = 0;
const names = [...new Set([...left, ...right])].sort();
for (const f of names) {
  const n = left.has(f) && right.has(f) ? await differing(f, f) : null;
  if (n !== null && n <= Number(limit)) continue;
  diffs++;
  console.log(n === null ? `only ${left.has(f) ? 'before' : 'after'}: ${f}` : `differs (${n} px): ${f}`);
}
await browser.close();
console.log(`${names.length - diffs} of ${names.length} pairs match`);
process.exit(diffs ? 1 : 0);
