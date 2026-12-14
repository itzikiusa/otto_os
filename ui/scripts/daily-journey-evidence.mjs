// Collect the opt-in Playwright runs in a single results directory.
// Reads only the fixture measurements. Screenshots and traces stay local.
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { parseArgs } from 'node:util';

const { positionals, values } = parseArgs({ allowPositionals: true, options: {
  repeats: { type: 'string', default: '5' },
} });
const repeats = Number(values.repeats);
if (!positionals.length || !Number.isSafeInteger(repeats) || repeats < 1) {
  throw new Error('Supply a Playwright output directory and optionally --repeats N');
}
const cases = new Map();
for (const dir of positionals) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (!entry.isDirectory() || !entry.name.startsWith('desktop-daily-journey-evidence-')) continue;
    const result = JSON.parse(readFileSync(join(dir, entry.name, 'measurement.json'), 'utf8'));
    const key = [result.revision, result.journey, result.mode].join('/');
    if (!cases.has(key)) cases.set(key, []);
    cases.get(key).push(result);
  }
}
if (!cases.size) throw new Error('No measurements found');
const range = xs => [...new Set(xs)].sort((a, b) => a - b).join(', ');
const rows = [];
for (const [key, runs] of cases) {
  const measured = runs.filter(x => x.status === 'complete');
  if (runs.length !== repeats || (measured.length && measured.length !== repeats)) {
    throw new Error(key + ' has ' + measured.length + ' complete runs in ' + runs.length + ' fixtures, expected ' + repeats);
  }
  const ms = measured.map(x => x.elapsedMs).sort((a, b) => a - b);
  const half = Math.floor(ms.length / 2);
  const median = ms.length % 2 ? ms[half] : (ms[half - 1] + ms[half]) / 2;
  rows.push({ key, measured: ms.length,
    actions: range(measured.map(x => x.actions.length)),
    inputs: range(measured.map(x => x.commands.length)),
    switches: range(measured.map(x => x.transitions.length - 1)),
    repeated: range(measured.map(x => x.repeatedSelections.length)),
    medianMs: ms.length ? Math.round(median) : null, maxMs: ms.length ? Math.round(ms.at(-1)) : null,
    wrong: measured.filter(x => x.wrongDestination).length,
    lost: measured.filter(x => x.lost).length,
    blocked: measured.reduce((total, x) => total + x.blocked.length, 0),
  });
}
console.table(rows);
