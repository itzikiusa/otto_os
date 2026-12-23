// A keyed `{#each}` whose key repeats throws (`each_key_duplicate`) in
// production builds too, and the whole block mounts nothing. That is how
// Security → Settings opened to nothing: the verifier catalog was keyed by
// `module`, which C and C++ share. Two guards:
//   1. Lists that come from the daemon's catalog are keyed by a field that is
//      unique over the daemon's real, recorded overview.
//   2. Every keyed each in the Security module keyed by a descriptive field
//      (`module`, `name`, `label`, `path`, …) is listed below with the reason
//      its key cannot repeat. A new one fails until someone checks it.
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { test } from 'node:test';
import type { ProjectScans } from '../src/lib/api/types/ide-security.ts';

const dir = new URL('../src/modules/ide/security/', import.meta.url);
// Recorded from the isolated daemon by e2e/security-overview-fixture.ts; the
// Security E2E spec fails when the live daemon stops matching it.
const overview = JSON.parse(readFileSync(new URL('./fixtures/security-overview.daemon.json', import.meta.url), 'utf8')) as ProjectScans;

const RISKY = /^(module|name|kind|label|path|language|title|rule|engine|check|recordType)$/;
// `{#each <list> as <item>[, i] (<item>.<field>)}`
const KEYED = /\{#each\s+([^}]+?)\s+as\s+([A-Za-z_$][\w$]*)(?:\s*,\s*[\w$]+)?\s*\(\s*\2\.([\w$]+)\s*\)\s*\}/g;

function keyedEachs() {
  const out: { file: string; list: string; field: string }[] = [];
  for (const file of readdirSync(dir).filter(f => f.endsWith('.svelte')).sort()) {
    const source = readFileSync(join(dir.pathname, file), 'utf8');
    for (const m of source.matchAll(KEYED)) out.push({ file, list: m[1], field: m[3] });
  }
  return out;
}

/** Why each descriptive key cannot repeat. `file: list (field)`. */
const REVIEWED: Record<string, string> = {
  'SecuritySettingsPanel.svelte: verifierCatalog.languages (language)': 'daemon catalog; unique over the recorded overview (below) and in otto-security\'s catalog test',
  'SecurityFindingsToolbar.svelte: summary.byCheck (check)': 'grouped by check in summarizeFindings',
  'SecurityFindingsToolbar.svelte: summary.uniqueRepos (path)': 'deduplicated by path in summarizeFindings',
  'SecurityScanStatus.svelte: summary.byEngine (engine)': 'grouped by engine in summarizeFindings',
  'SecurityScanStatus.svelte: scannedScope.repos (path)': 'uniqueCanonicalRoots, or the daemon\'s deduplicated project roots',
  'SecurityScanStatus.svelte: areas (label)': 'one row per fixed check label (reportedAreas)',
  'SecurityReportBar.svelte: installedEngines (name)': 'fixed engine names',
  'IdeSecurityPage.svelte: secondary (label)': 'fixed header action labels',
  'ReviewContinuity.svelte: OCCURRENCE_KEY_COVERAGE (recordType)': 'static table',
  'SecurityReviewRules.svelte: rules (name)': 'saved views are unique by name: saving or importing a repeated name is refused (reviewRules)',
  'SavedViewVersions.svelte: viewing.file.rules (name)': 'a version snapshots the saved views, which are unique by name',
};

test('the verifier catalog is keyed by a field the daemon keeps unique', () => {
  const rows = overview.verifier_catalog?.languages ?? [];
  assert.ok(rows.length > 1, 'the recorded overview carries the verifier catalog');
  const used = keyedEachs().filter(e => e.list.startsWith('verifierCatalog.'));
  assert.ok(used.length > 0, 'the Settings panel still lists the catalog');
  for (const { file, list, field } of used) {
    const values = rows.map(row => String((row as unknown as Record<string, unknown>)[field]));
    assert.equal(new Set(values).size, values.length, `${file}: ${list} keyed by ${field} repeats over the daemon's catalog`);
  }
});

test('the guard would have caught the module key', () => {
  // C and C++ share frameworks/c_cpp in the daemon's catalog.
  const modules = (overview.verifier_catalog?.languages ?? []).map(row => row.module);
  assert.ok(new Set(modules).size < modules.length, 'module repeats in the recorded catalog');
});

test('every descriptive each key in the Security module has a reviewed reason', () => {
  const found = keyedEachs().filter(e => RISKY.test(e.field)).map(e => `${e.file}: ${e.list} (${e.field})`);
  const unreviewed = found.filter(key => !(key in REVIEWED));
  assert.deepEqual(unreviewed, [], 'a keyed each by a descriptive field can repeat and throw; key by an id or index, or add the reason here');
  const stale = Object.keys(REVIEWED).filter(key => !found.includes(key));
  assert.deepEqual(stale, [], 'remove reasons for keys that no longer exist');
});
