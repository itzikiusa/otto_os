#!/usr/bin/env node
// Partition DESKTOP_GATE_SPECS (from ui/e2e/gate-specs.ts) across N balanced
// shards using Longest Processing Time first (LPT) greedy bin-packing.
//
// Playwright's built-in `--shard=S/T` splits alphabetically by file count, which
// puts `desktop-thread-route-forget.spec.ts` (~100s CPU) and
// `desktop-thread-thinking-toggle.spec.ts` (~91s CPU) onto the same shard
// (~67s wall while sibling shards finish in ~22s). Reading `DESKTOP_GATE_SPECS`
// directly ensures every promoted/removed spec is automatically covered with
// zero drift, while keeping all desktop shards within a few seconds of each
// other.
//
// Usage (run from ui/):
//   node scripts/e2e-shard.mjs --shard=1/10
//   node scripts/e2e-shard.mjs --db        # DB_PR_SPECS, added when a PR touches the DB UI
import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const HERE = dirname(fileURLToPath(import.meta.url));
const GATE_SPECS_PATH = join(HERE, '..', 'e2e', 'gate-specs.ts');

/**
 * Measured total test CPU seconds per desktop gate spec from CI run 46820995187
 * (used purely for balancing; specs not listed here default to 12s).
 */
export const DESKTOP_SPEC_WEIGHTS = {
  'desktop-thread-route-forget.spec.ts': 100,
  'desktop-thread-thinking-toggle.spec.ts': 91,
  'desktop-ux-git.spec.ts': 70,
  'desktop-rpanel-tabs.spec.ts': 65,
  'desktop-threads-clean.spec.ts': 62,
  'desktop-scheduled-tasks.spec.ts': 55,
  'desktop-threads.spec.ts': 52,
  'desktop-ide-config-langs.spec.ts': 50,
  'desktop-design-artifact.spec.ts': 50,
  'desktop-usage-page.spec.ts': 44,
  'desktop-canvas-panel.spec.ts': 38,
  'desktop-git-bulk-delete.spec.ts': 32,
  'desktop-connections-hub.spec.ts': 32,
  'desktop-threads-council.spec.ts': 30,
  'desktop-git-header-verbs.spec.ts': 26,
  'desktop-channels-rooms-health.spec.ts': 24,
  'desktop-shell.spec.ts': 14,
  'desktop-personal-documents.spec.ts': 14,
  'desktop-api-run-recovery.spec.ts': 12,
  'desktop-agents-retention.spec.ts': 12,
  'desktop-api-search.spec.ts': 10,
  'desktop-api-postman-import.spec.ts': 9,
  'desktop-review6-product-routing.spec.ts': 9,
  'desktop-review5-vault-backlinks.spec.ts': 9,
  'desktop-session-menu.spec.ts': 8,
  'desktop-personal-autonomy.spec.ts': 8,
  'desktop-skills-lab.spec.ts': 8,
  'desktop-tiled-maximize.spec.ts': 8,
  'desktop-review5-mcp-audit-details.spec.ts': 7,
  'desktop-review5-scheduled-draft.spec.ts': 7,
  'desktop-settings-run-history.spec.ts': 7,
  'desktop-shell-reopen.spec.ts': 6,
  'desktop-review-agent-stop.spec.ts': 6,
  'desktop-backup-archive.spec.ts': 5,
  'desktop-platform-settings-recovery.spec.ts': 4,
  'desktop-transcript-cache-live.spec.ts': 4,
  'desktop-browser-overlay-selector.spec.ts': 4,
  'desktop-token-cleanup.spec.ts': 3,
  'desktop-accounts.spec.ts': 2,
};

const DEFAULT_WEIGHT = 12;

/** Parse a gate list's array literal (`DESKTOP_GATE_SPECS` by default) directly from `e2e/gate-specs.ts`. */
export function readDesktopGateSpecs(source = readFileSync(GATE_SPECS_PATH, 'utf8'), name = 'DESKTOP_GATE_SPECS') {
  const m = source.match(new RegExp(`export const ${name}\\s*=\\s*\\[([\\s\\S]*?)\\]\\s*as const`));
  if (!m) {
    throw new Error(`Could not locate ${name} in ${GATE_SPECS_PATH}`);
  }
  const specs = [...m[1].matchAll(/'([^']+\.spec\.ts)'/g)].map((hit) => hit[1]);
  if (specs.length === 0) {
    throw new Error(`${name} parsed empty`);
  }
  return specs;
}

/** Deterministic LPT greedy partition into `total` non-empty buckets. */
export function partitionSpecs(specs, total, weights = DESKTOP_SPEC_WEIGHTS) {
  if (!Number.isInteger(total) || total < 1) {
    throw new Error(`Invalid shard total: ${total}`);
  }
  const buckets = Array.from({ length: total }, () => ({ load: 0, specs: [] }));
  const ordered = [...specs].sort((a, b) => {
    const dw = (weights[b] ?? DEFAULT_WEIGHT) - (weights[a] ?? DEFAULT_WEIGHT);
    return dw !== 0 ? dw : a.localeCompare(b);
  });
  for (const spec of ordered) {
    let best = 0;
    for (let i = 1; i < buckets.length; i++) {
      if (buckets[i].load < buckets[best].load) best = i;
    }
    buckets[best].specs.push(spec);
    buckets[best].load += weights[spec] ?? DEFAULT_WEIGHT;
  }
  return buckets.map((b) => b.specs);
}

function main() {
  if (process.argv.includes('--db')) {
    process.stdout.write(readDesktopGateSpecs(undefined, 'DB_PR_SPECS').map((s) => `e2e/${s}`).join('\n') + '\n');
    return;
  }
  const arg = process.argv.slice(2).find((a) => a.startsWith('--shard='));
  const m = arg?.match(/^--shard=(\d+)\/(\d+)$/);
  if (!m) {
    console.error('Usage: node scripts/e2e-shard.mjs --shard=<S>/<T>');
    process.exit(2);
  }
  const shard = Number(m[1]);
  const total = Number(m[2]);
  if (shard < 1 || shard > total) {
    console.error(`Shard ${shard} out of range 1..${total}`);
    process.exit(2);
  }
  const specs = readDesktopGateSpecs();
  const buckets = partitionSpecs(specs, total);
  const chosen = buckets[shard - 1];
  if (!chosen || chosen.length === 0) {
    console.error(`Shard ${shard}/${total} has no assigned specs`);
    process.exit(1);
  }
  process.stdout.write(chosen.map((s) => `e2e/${s}`).join('\n') + '\n');
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main();
}
