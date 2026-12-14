// Bounded, offline stress test of saved-report ID lookup. Input labels are
// synthetic. No source files, user reports, network or scanners are used.
import { parseArgs } from 'node:util';
import { availableParallelism } from 'node:os';
import { Worker, isMainThread, parentPort, workerData } from 'node:worker_threads';
import { ReportLookup } from '../src/modules/ide/security/securityLookup.ts';

const version = 1;
const suite = 'saved-report-index';
const states = ['unknown', 'called', 'flow_reported', 'no_call_found', 'dependency_only'];
const counters = () => Object.fromEntries(states.map(label => [label, 0]));
const time = () => performance.now();
const round = n => Math.round(n * 100) / 100;
const check = (v, msg) => { if (!v) throw new Error(msg); };

function stress({ rows, batch, workers, worker }) {
  const labels = states.map(state => state === 'unknown' ? undefined : { state, truncated: false, steps: [] });
  const ids = Array.from({ length: 5003 }, (_, k) => 'CVE-2099-' + (10000 + k));
  const groups = Array.from({ length: 251 }, (_, k) => 'CWE-' + (k + 1));
  const cves = ids.map((id, i) => i % 11 === 0 ? [id, id.toLowerCase()] : [id]);
  const cwes = groups.map(id => [id]);
  const metrics = { rows: 0, batches: 0, lookups: 0, counts: counters(), buildMs: 0, verifyMs: 0 };
  const expectedId = new Uint16Array(batch);
  const expectedGroup = new Uint8Array(batch);
  const expectedLabel = new Uint8Array(batch);
  const seen = new Uint8Array(batch);
  const data = new Array(batch);
  for (let shard = worker; shard * batch < rows; shard += workers) {
    const count = Math.min(batch, rows - shard * batch);
    const rare = 'CVE-2099-' + (1000000 + shard);
    data.length = count;
    let seed = Math.imul(shard + 1, 0x9e3779b1) >>> 0;
    seen.fill(0, 0, count);
    for (let i = 0; i < count; i++) {
      seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
      const key = seed % ids.length;
      const group = (seed >>> 8) % groups.length;
      const state = (seed >>> 16) % states.length;
      expectedId[i] = key;
      expectedGroup[i] = group;
      expectedLabel[i] = state;
      data[i] = { rule: i === count - 1 ? rare : 'fixture', cve_ids: cves[key],
        cwe_ids: cwes[group], reachability: labels[state] };
    }
    const start = time();
    const index = new ReportLookup(data);
    const ready = time();
    metrics.buildMs += ready - start;
    // Every position must be returned exactly once per family. Check
    // membership, ordering, duplicates and supplied state, not just totals.
    for (let j = 0; j < ids.length; j++) {
      for (let s = 0; s < states.length; s++) {
        const matches = index.find(ids[j], states[s]);
        metrics.counts[states[s]] += matches.length;
        let prev = -1;
        for (const i of matches) {
          check(i > prev && i < count && !seen[i] && expectedId[i] === j &&
            expectedLabel[i] === s, 'ID or evidence mismatch');
          seen[i] = 1;
          prev = i;
        }
      }
    }
    for (let j = 0; j < groups.length; j++) {
      let prev = -1;
      for (const i of index.find(groups[j])) {
        check(i > prev && i < count && seen[i] === 1 && expectedGroup[i] === j, 'Group mismatch');
        seen[i] = 2;
        prev = i;
      }
    }
    for (let i = 0; i < count; i++) check(seen[i] === 2, 'Missing offset');
    const last = index.find(rare);
    check(last.length === 1 && last[0] === count - 1 && !index.find(rare + '0').length, 'Rare ID mismatch');
    metrics.verifyMs += time() - ready;
    metrics.rows += count;
    metrics.batches++;
    metrics.lookups += ids.length * states.length + groups.length + 2;
    if (metrics.batches % 50 === 0) parentPort.postMessage({ progress: metrics.rows });
  }
  parentPort.postMessage({ result: metrics });
}

async function main() {
  const { values } = parseArgs({ options: {
    rows: { type: 'string', default: '1000000' },
    batch: { type: 'string', default: '250000' },
    workers: { type: 'string', default: String(Math.min(4, availableParallelism())) },
  } });
  const integer = (name, max) => {
    const value = Number(values[name]);
    check(/^[1-9]\d*$/.test(values[name]) && Number.isSafeInteger(value) && value <= max,
      'Invalid --' + name + ', use a positive integer up to ' + max);
    return value;
  };
  const rows = integer('rows', Number.MAX_SAFE_INTEGER);
  // Bound resident data independently of the total number of rows requested.
  const batch = Math.min(rows, integer('batch', 1_000_000));
  const workers = Math.min(integer('workers', 8), Math.ceil(rows / batch));
  const start = time();
  const pool = [];
  const progress = Array(workers).fill(0);
  const jobs = Array.from({ length: workers }, (_, worker) => new Promise((resolve, reject) => {
    const thread = new Worker(new URL(import.meta.url), { workerData: { rows, batch, workers, worker } });
    pool.push(thread);
    let result;
    thread.on('message', msg => {
      if (msg.result) result = msg.result;
      progress[worker] = msg.result?.rows ?? msg.progress;
      if (msg.progress && worker === 0) process.stderr.write(JSON.stringify({
        status: 'running', verified: progress.reduce((a, b) => a + b, 0), elapsedMs: round(time() - start),
      }) + '\n');
    });
    thread.once('error', reject);
    thread.once('exit', code => code === 0 && result ? resolve(result) : reject(new Error('Worker failed')));
  }));
  let results;
  try { results = await Promise.all(jobs); }
  catch (err) { await Promise.allSettled(pool.map(t => t.terminate())); throw err; }
  const elapsedMs = time() - start;
  const sum = key => results.reduce((acc, item) => acc + item[key], 0);
  const counts = counters();
  for (const m of results) for (const key of states) counts[key] += m.counts[key];
  check(sum('rows') === rows && Object.values(counts).reduce((a,b) => a+b, 0) === rows, 'Row count mismatch');
  return { version, suite, status: 'passed', synthetic: true, rows, verified: sum('rows'),
    batches: sum('batches'), batch, workers, counts, lookups: sum('lookups'), elapsedMs: round(elapsedMs),
    rowsPerSecond: Math.round(rows * 1000 / elapsedMs), workerBuildMs: round(sum('buildMs')),
    workerVerificationMs: round(sum('verifyMs')) };
}

if (!isMainThread) stress(workerData);
else {
  try { console.log(JSON.stringify(await main())); }
  catch (e) {
    const invalid = e.code?.startsWith('ERR_PARSE_ARGS') || e.message?.startsWith('Invalid --');
    console.log(JSON.stringify({ version, suite, synthetic: true, status: invalid ? 'invalid' : 'failed',
      reason: invalid ? 'Check --rows, --batch (1–1000000) and --workers (1–8).' : 'Verification failed' }));
    process.exitCode = invalid ? 2 : 1;
  }
}
