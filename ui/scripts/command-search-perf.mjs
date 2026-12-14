// Deterministic local command matching. Browser paint and delayed workspace
// results have a separate exercise in desktop-command-search-perf.spec.ts.
import { rankCommands } from '../src/lib/commandSearch.ts';
import { artifactQuery, rankedArtifacts } from '../src/lib/artifactSearch.ts';
import { repoCommands } from '../src/shell/paletteSources/repos.ts';
import { catalogRepos, commonTerm, rareTerm, missedTerm } from '../e2e/command-search-fixture.ts';
import { performance } from 'node:perf_hooks';

const rounds = 20;
const scoped = process.argv.includes('--scoped');
const fixedNow = Date.UTC(2026, 0, 1);
// The second miss shares its final letter with every Git entry. It
// exercises the full subsequence walk even with a final-character precheck.
const queries = { empty: '', common: commonTerm, rare: rareTerm, miss: missedTerm, nearMiss: 'catalog-catalog-catalog-git' };
const result = [];
for (const size of [10000, 50000, 100000]) {
  const commands = repoCommands(catalogRepos(size), () => {});
  const usage = {};
  for (let i = 1; i < commands.length; i += 400) usage[commands[i].id] = { count: i % 13, lastUsed: fixedNow - i };
  const samples = Object.fromEntries(Object.keys(queries).map(key => [key, []]));
  const measure = query => {
    const start = performance.now();
    const ranked = scoped
      ? rankedArtifacts(commands, [], artifactQuery('in:repo ' + query), usage, fixedNow, 8).visible
      : rankCommands(commands, query, usage, fixedNow, 8);
    const ms = performance.now() - start;
    return { ms, ids: ranked.map(row => row.cmd.id) };
  };
  const first = measure(commonTerm);
  const ids = {};
  for (let pass = -3; pass < rounds; pass++) {
    for (const [key, query] of Object.entries(queries)) {
      const data = measure(query);
      if (pass >= 0) samples[key].push(data.ms);
      ids[key] = data.ids;
    }
  }
  if (ids.miss.length || ids.nearMiss.length || ids.rare.length !== 1 || ids.rare[0] !== 'repo.sample-' + (size - 1) || ids.common.length !== 8) {
    throw new Error('Unexpected command fixture matches at ' + size);
  }
  const stats = {};
  for (const [key, timings] of Object.entries(samples)) {
    const sorted = timings.slice().sort((a, b) => a - b);
    const nth = p => Number(sorted[Math.ceil(sorted.length * p) - 1].toFixed(3));
    stats[key] = { p50: nth(.50), p95: nth(.95), max: nth(1) };
  }
  result.push({ size, firstCommonMs: Number(first.ms.toFixed(3)), stats, ids, samples });
}
console.log(JSON.stringify({ node: process.version, platform: process.platform, rounds, limit: 8, scoped, result }, null, 2));
