// Offline lookup benchmark. Run with node --experimental-strip-types --expose-gc scripts/security-report-bench.mjs
import assert from 'node:assert/strict';
import { ReportLookup } from '../src/modules/ide/security/securityLookup.ts';

const labels = ['called', 'flow_reported', 'no_call_found', 'dependency_only', 'unknown'];
const cves = Array.from({ length: 50000 }, (_, i) => [`CVE-2099-${10000 + i}`]);
const cwes = Array.from({ length: 1000 }, (_, i) => [`CWE-${i + 1}`]);
const evidence = labels.map(state => state === 'unknown' ? undefined : { state, steps: [], truncated: false });
const mb = n => Math.round(n / 1048576 * 10) / 10;
const used = () => process.memoryUsage().heapUsed + process.memoryUsage().arrayBuffers;
const round = n => Math.round(n * 1000) / 1000;
function run(size) {
  const rows = Array.from({ length: size }, (_, i) => ({
    rule: 'fixture', cve_ids: cves[i % cves.length], cwe_ids: cwes[i % cwes.length],
    reachability: evidence[(i + Math.floor(i / 1000)) % labels.length],
  }));
  // Same prefixes, duplicate IDs, and a rare match on the last row.
  rows[size-1] = { ...rows[size-1], rule: 'CVE-2099-100000', cve_ids: ['cve-2099-100000'], cwe_ids: ['CWE-10001'] };
  global.gc?.();
  const before = used();
  const start = performance.now();
  const index = new ReportLookup(rows);
  const buildMs = performance.now() - start;
  global.gc?.();
  const additionalMiB = mb(used() - before);
  assert.deepEqual(index.find('CVE-2099-100000'), [size-1]);
  assert.deepEqual(index.find('CWE-10001'), [size-1]);
  assert.equal(index.find('CVE-2099-1000').length, 0);
  assert.equal(index.find('CVE-2099-10000').length, Math.ceil(size / 50000));
  const expected = labels.map(() => []);
  for (let i = 0; i < size; i++) {
    if (rows[i].cwe_ids.includes('CWE-1')) expected[labels.indexOf(rows[i].reachability?.state ?? 'unknown')].push(i);
  }
  for (const [i,label] of labels.entries()) assert.deepEqual(index.find('cwe-1', label), expected[i]);
  const times = [];
  let total = 0;
  for (let i = 0; i < 5000; i++) {
    const id = i % 2 ? cves[(i * 37) % cves.length][0] : cwes[(i * 17) % cwes.length][0];
    const t = performance.now();
    total += index.find(id, labels[i % labels.length]).length;
    times.push((performance.now() - t) * 1000);
  }
  times.sort((a,b) => a-b);
  console.log(JSON.stringify({ size, buildMs: round(buildMs), additionalMiB, queries: times.length,
    lookupP50us: round(times[2500]), lookupP95us: round(times[4750]), total, rareHit: size-1 }));
}
if (process.argv.includes('--ten-million')) run(10_000_000);
else for (const n of [170, 1_000, 10_000, 100_000, 1_000_000]) run(n);
