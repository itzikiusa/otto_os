import test from 'node:test';
import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, readFileSync, renameSync, rmSync, writeFileSync, readdirSync, statSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join, relative } from 'node:path';

import {
  classifyOrphansWithReadership,
  detectDisconnectedClustersAfterMove,
  expandGraphByRelationship,
  previewFolderMove,
  rankAmbiguousCandidates,
  resolveVaultLink,
  rewriteQualifiedWikilink,
  type VaultNoteSnapshot,
} from '../src/modules/vault/p5LinksGraph.ts';
import {
  classifyVerificationStatus,
  filterNotesByVerification,
  searchNotesByScope,
} from '../src/modules/vault/p5Search.ts';
import {
  compareApiDocVersions,
  flagDeletedConfigKeyExamples,
  suggestSharedRunbookExtractions,
  traceParagraphRevisions,
  validateRelativeAssetLinks,
} from '../src/modules/vault/p5DocIntel.ts';
import {
  collectReviewerDisagreements,
  previewFrontmatterRepairs,
  retryFailedSection,
  upgradeNoteKeepingAnnotations,
} from '../src/modules/vault/p5Maintenance.ts';
import {
  buildOfflineProcedureBundle,
  classifySourceFileSymbols,
  computePackageCoverage,
  explainScanExclusion,
  linkIncidentToRunbookStep,
  markDecisionSuperseded,
} from '../src/modules/vault/p5Governance.ts';
import { AUDIT_PREDICATES, togglePredicate, hasPredicate } from '../src/modules/vault/searchPredicates.ts';

function withTempVault(
  files: Record<string, string>,
  fn: (dir: string, helpers: {
    read: (rel: string) => string;
    write: (rel: string, content: string) => void;
    rename: (from: string, to: string) => void;
    listFiles: () => string[];
    snapshots: (meta?: Record<string, { title?: string; project?: string; frontmatter?: Record<string, unknown> }>) => VaultNoteSnapshot[];
  }) => void,
): void {
  const root = mkdtempSync(join(tmpdir(), 'otto-p5-vault-'));
  try {
    const write = (rel: string, content: string) => {
      const full = join(root, rel);
      mkdirSync(dirname(full), { recursive: true });
      writeFileSync(full, content, 'utf8');
    };
    for (const [rel, body] of Object.entries(files)) write(rel, body);
    const read = (rel: string) => readFileSync(join(root, rel), 'utf8');
    const rename = (from: string, to: string) => {
      const dst = join(root, to);
      mkdirSync(dirname(dst), { recursive: true });
      renameSync(join(root, from), dst);
    };
    const listFiles = (): string[] => {
      const out: string[] = [];
      const walk = (d: string) => {
        for (const name of readdirSync(d).sort()) {
          const p = join(d, name);
          if (statSync(p).isDirectory()) walk(p);
          else out.push(relative(root, p).replace(/\\/g, '/'));
        }
      };
      walk(root);
      return out;
    };
    const snapshots = (meta: Record<string, { title?: string; project?: string; frontmatter?: Record<string, unknown> }> = {}) =>
      listFiles()
        .filter((p) => /\.md$/i.test(p))
        .map((p) => ({
          path: p,
          title: meta[p]?.title ?? p,
          project: meta[p]?.project,
          frontmatter: meta[p]?.frontmatter,
          content: read(p),
        }));
    fn(root, { read, write, rename, listFiles, snapshots });
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
}

test('OT-31.04: preview backlinks affected by moving a folder in a temp vault with two linked notes + rename', () => {
  withTempVault(
    {
      'services/auth.md': '---\ntype: Service\n---\n# Auth\nSaved auth specification.\n',
      'guides/overview.md': '---\ntype: Guide\n---\n# Overview\nSee [[services/auth]] and [[nonexistent]].\n',
    },
    (_dir, v) => {
      const preview = previewFolderMove(v.snapshots(), 'services', 'platform/services');
      assert.deepEqual(preview.movedNotes, [{ from: 'services/auth.md', to: 'platform/services/auth.md' }]);
      assert.equal(preview.affectedBacklinks.length, 1);
      assert.equal(preview.affectedBacklinks[0].sourcePath, 'guides/overview.md');
      assert.equal(preview.affectedBacklinks[0].proposedTarget, 'platform/services/auth');
      assert.equal(preview.affectedBacklinks[0].newResolved, 'platform/services/auth.md');

      // Perform real folder rename on disk and rewrite backlink; confirm content intact & missing target explicit.
      v.rename('services', 'platform/services');
      const { updated } = rewriteQualifiedWikilink(v.read('guides/overview.md'), 'services/auth', 'platform/services/auth.md');
      v.write('guides/overview.md', updated);
      assert.match(v.read('platform/services/auth.md'), /Saved auth specification\./);
      const paths = v.listFiles();
      assert.equal(resolveVaultLink('guides/overview.md', 'platform/services/auth', paths), 'platform/services/auth.md');
      assert.equal(resolveVaultLink('guides/overview.md', 'nonexistent', paths), null);
    },
  );
});

test('OT-31.05: rank ambiguous wikilinks by project, show candidate paths, and save qualified link', () => {
  withTempVault(
    {
      'payments/Auth.md': '# Payments Auth\nHandles card tokens.\n',
      'identity/Auth.md': '# Identity Auth\nHandles OIDC.\n',
      'payments/checkout.md': '# Checkout\nCalls [[Auth]] before capture.\n',
    },
    (_dir, v) => {
      const snaps = v.snapshots({
        'payments/Auth.md': { project: 'payments' },
        'identity/Auth.md': { project: 'identity' },
        'payments/checkout.md': { project: 'payments' },
      });
      const ranked = rankAmbiguousCandidates('payments/checkout.md', 'Auth', snaps);
      assert.equal(ranked.length, 2);
      assert.equal(ranked[0].path, 'payments/Auth.md');
      assert.equal(ranked[1].path, 'identity/Auth.md');
      assert.ok(ranked[0].rankScore > ranked[1].rankScore);

      const { updated, rewrittenCount } = rewriteQualifiedWikilink(v.read('payments/checkout.md'), 'Auth', ranked[0].path);
      assert.equal(rewrittenCount, 1);
      v.write('payments/checkout.md', updated);
      assert.match(v.read('payments/checkout.md'), /\[\[payments\/Auth\]\]/);
      assert.match(v.read('payments/checkout.md'), /before capture\./);

      // Rename target on disk: old qualified target shows explicit missing target until updated.
      v.rename('payments/Auth.md', 'payments/AuthV2.md');
      assert.equal(resolveVaultLink('payments/checkout.md', 'payments/Auth', v.listFiles()), null);
      assert.match(v.read('payments/AuthV2.md'), /Handles card tokens\./);
    },
  );
});

test('OT-31.06: show orphan notes with recent readership before archiving', () => {
  withTempVault(
    {
      'hub.md': '# Hub\nLinks to [[linked]].\n',
      'linked.md': '# Linked\nCore reference.\n',
      'orphan-hot.md': '# Hot Orphan\nFrequently consulted troubleshooting steps.\n',
      'orphan-cold.md': '# Cold Orphan\nOld scratch.\n',
    },
    (_dir, v) => {
      const now = Date.parse('2026-04-10T12:00:00Z');
      const orphans = classifyOrphansWithReadership(
        v.snapshots(),
        [
          { path: 'orphan-hot.md', readAt: '2026-04-09T10:00:00Z' },
          { path: 'orphan-hot.md', readAt: '2026-04-10T09:00:00Z' },
        ],
        30,
        now,
      );
      const hot = orphans.find((o) => o.path === 'orphan-hot.md')!;
      assert.equal(hot.archiveCaution, true);
      assert.equal(hot.recentReads, 2);
      assert.equal(orphans.some((o) => o.path === 'linked.md'), false);

      // Rename linked note -> hub link explicitly misses; saved content intact.
      v.rename('linked.md', 'linked-v2.md');
      assert.match(v.read('linked-v2.md'), /Core reference\./);
      assert.equal(resolveVaultLink('hub.md', 'linked', v.listFiles()), null);
    },
  );
});

test('OT-31.07: filter search by document verification status and search predicate chips', () => {
  assert.ok(AUDIT_PREDICATES.some((p) => p.token === 'verified:human'));
  assert.ok(AUDIT_PREDICATES.some((p) => p.token === 'verified:unverified'));
  const toggled = togglePredicate('rotation', 'verified:human', 'verified:');
  assert.equal(hasPredicate(toggled, 'verified:human'), true);

  withTempVault(
    {
      'human.md': '# Auth\nLinks [[unverified]].\n',
      'unverified.md': '# Draft\nUnverified policy.\n',
    },
    (_dir, v) => {
      const notes = [
        {
          path: 'human.md',
          frontmatter: { verified: [{ by: 'human:alice', at: '2026-04-01T10:00:00Z' }] },
        },
        {
          path: 'machine.md',
          frontmatter: { verified: [{ by: 'ci:bot', at: '2026-04-01T10:00:00Z' }] },
        },
        { path: 'unverified.md', frontmatter: {} },
      ];
      assert.equal(classifyVerificationStatus(notes[0].frontmatter), 'human_verified');
      assert.deepEqual(
        filterNotesByVerification(notes, 'human').map((n) => n.path),
        ['human.md'],
      );
      assert.deepEqual(
        filterNotesByVerification(notes, 'unverified').map((n) => n.path),
        ['unverified.md'],
      );
      v.rename('unverified.md', 'draft-v2.md');
      assert.match(v.read('draft-v2.md'), /Unverified policy\./);
      assert.equal(resolveVaultLink('human.md', 'unverified', v.listFiles()), null);
    },
  );
});

test('OT-31.08: search headings separately from code blocks', () => {
  assert.ok(AUDIT_PREDICATES.some((p) => p.token === 'in:headings'));
  assert.ok(AUDIT_PREDICATES.some((p) => p.token === 'in:code'));

  withTempVault(
    {
      'headings.md': '# Pipeline\n## retry_backoff_ms\nSee [[code]].\n',
      'code.md': '# Example\n```toml\n# retry_backoff_ms comment inside code\nretry_backoff_ms = 250\n```\n',
    },
    (_dir, v) => {
      const notes = v.snapshots().map((n) => ({ path: n.path, title: n.title ?? n.path, content: n.content }));
      const headingHits = searchNotesByScope(notes, 'retry_backoff_ms', 'headings');
      assert.equal(headingHits.length, 1);
      assert.equal(headingHits[0].path, 'headings.md');
      assert.equal(headingHits[0].scope, 'headings');

      const codeHits = searchNotesByScope(notes, 'retry_backoff_ms', 'code');
      assert.equal(codeHits.length, 1);
      assert.equal(codeHits[0].path, 'code.md');
      assert.equal(codeHits[0].codeLang, 'toml');

      v.rename('code.md', 'code-example.md');
      assert.match(v.read('code-example.md'), /retry_backoff_ms = 250/);
      assert.equal(resolveVaultLink('headings.md', 'code', v.listFiles()), null);
    },
  );
});

test('OT-31.09: trace a generated paragraph to the source revision used', () => {
  withTempVault(
    {
      'orders.md': `---
type: Reference
generated:
  by: agent:docs
  at: "2026-04-02T10:00:00Z"
  revision: doc000
sources:
  - resource: crates/orders/src/http.rs
    section: Response Schema
    revision: rev9911aa
---
## Response Schema
Returns order_id and links [[errors]].

## Auth Notes
<!-- otto:source path=crates/auth/src/lib.rs rev=rev7722bb -->
Bearer token required.
`,
      'errors.md': '# Errors\nError catalog.\n',
    },
    (_dir, v) => {
      const prov = traceParagraphRevisions(v.read('orders.md'), {
        generated: { by: 'agent:docs', at: '2026-04-02T10:00:00Z', revision: 'doc000' },
        sources: [{ resource: 'crates/orders/src/http.rs', section: 'Response Schema', revision: 'rev9911aa' }],
      });
      const resp = prov.find((p) => p.heading === 'Response Schema')!;
      assert.equal(resp.sourceRevision, 'rev9911aa');
      assert.equal(resp.level, 'section');
      const auth = prov.find((p) => p.heading === 'Auth Notes')!;
      assert.equal(auth.sourceRevision, 'rev7722bb');
      assert.equal(auth.level, 'inline');

      v.rename('errors.md', 'error-codes.md');
      assert.match(v.read('error-codes.md'), /Error catalog\./);
      assert.equal(resolveVaultLink('orders.md', 'errors', v.listFiles()), null);
    },
  );
});

test('OT-31.10: flag examples referring to deleted configuration keys', () => {
  withTempVault(
    {
      'stale-config.md': '# Cache\nSee [[clean-config]].\n```yaml\nlegacy_cache_ttl: 60\nactive_cache_ttl: 120\n```\n',
      'clean-config.md': '# Clean\n```yaml\nactive_cache_ttl: 120\n```\n',
    },
    (_dir, v) => {
      const findings = flagDeletedConfigKeyExamples(
        v.snapshots(),
        ['legacy_cache_ttl'],
        { legacy_cache_ttl: 'active_cache_ttl' },
      );
      assert.equal(findings.length, 1);
      assert.equal(findings[0].path, 'stale-config.md');
      assert.equal(findings[0].key, 'legacy_cache_ttl');
      assert.equal(findings[0].replacement, 'active_cache_ttl');

      v.rename('clean-config.md', 'cache-v2.md');
      assert.match(v.read('cache-v2.md'), /active_cache_ttl: 120/);
      assert.equal(resolveVaultLink('stale-config.md', 'clean-config', v.listFiles()), null);
    },
  );
});

test('OT-31.11: compare two API documentation versions by changed fields', () => {
  withTempVault(
    {
      'api-v1.md': '## Orders\nSee [[api-v2]].\n| Field | Type | Required | Description |\n|---|---|---|---|\n| order_id | string | yes | ID |\n| legacy_total | integer | yes | Old |\n',
      'api-v2.md': '## Orders\n| Field | Type | Required | Description |\n|---|---|---|---|\n| order_id | uuid | yes | ID |\n| currency | string | no | ISO code |\n',
    },
    (_dir, v) => {
      const diff = compareApiDocVersions(v.read('api-v1.md'), v.read('api-v2.md'));
      assert.ok(diff.changes.some((c) => c.field === 'legacy_total' && c.kind === 'removed' && c.breaking));
      assert.ok(diff.changes.some((c) => c.field === 'order_id' && c.kind === 'type_changed' && c.breaking));
      assert.ok(diff.changes.some((c) => c.field === 'currency' && c.kind === 'added' && !c.breaking));

      v.rename('api-v2.md', 'api-v2-stable.md');
      assert.match(v.read('api-v2-stable.md'), /currency/);
      assert.equal(resolveVaultLink('api-v1.md', 'api-v2', v.listFiles()), null);
    },
  );
});

test('OT-31.12: suggest shared extraction for repeated runbook sections', () => {
  const shared = '## Verify Cluster Health\nRun `kubectl get pods -A` and verify every pod reports Running and Ready before draining nodes.\n';
  withTempVault(
    {
      'runbooks/failover.md': `# Failover\nLinks [[runbooks/upgrade]].\n\n${shared}`,
      'runbooks/upgrade.md': `# Upgrade\n\n${shared}`,
    },
    (_dir, v) => {
      const suggestions = suggestSharedRunbookExtractions(v.snapshots(), 40);
      assert.equal(suggestions.length, 1);
      assert.equal(suggestions[0].occurrences.length, 2);
      assert.equal(suggestions[0].suggestedEmbed, '![[runbooks/shared/verify-cluster-health]]');

      v.rename('runbooks/upgrade.md', 'runbooks/k8s-upgrade.md');
      assert.match(v.read('runbooks/k8s-upgrade.md'), /Verify Cluster Health/);
      assert.equal(resolveVaultLink('runbooks/failover.md', 'runbooks/upgrade', v.listFiles()), null);
    },
  );
});

test('OT-31.13: validate relative asset links before exporting notes', () => {
  withTempVault(
    {
      'assets/arch.png': 'PNG',
      'docs/guide.md': '# Guide\nSee [[docs/ref]].\n![Arch](../assets/arch.png)\n![Missing](../assets/missing.png)\n',
      'docs/ref.md': '# Ref\nReference notes.\n',
    },
    (_dir, v) => {
      const report = validateRelativeAssetLinks(
        [{ path: 'docs/guide.md', content: v.read('docs/guide.md') }],
        v.listFiles(),
      );
      assert.equal(report.exportReady, false);
      assert.equal(report.resolvedAssets.length, 1);
      assert.equal(report.brokenAssets.length, 1);
      assert.match(report.brokenAssets[0].error ?? '', /missing asset target/);

      v.rename('docs/ref.md', 'docs/reference.md');
      assert.match(v.read('docs/reference.md'), /Reference notes\./);
      assert.equal(resolveVaultLink('docs/guide.md', 'docs/ref', v.listFiles()), null);
    },
  );
});

test('OT-31.14: keep handwritten annotations across template upgrades', () => {
  withTempVault(
    {
      'runbooks/db.md': `---
type: Runbook
---
## Overview
Old template body linking [[runbooks/checklist]].

<!-- otto:annotation:start ops-tip -->
Verify replication lag < 50ms before failover.
<!-- otto:annotation:end -->
`,
      'runbooks/checklist.md': '# Checklist\nPre-flight checks.\n',
    },
    (_dir, v) => {
      const tpl = '---\ntype: Runbook\ntemplate_version: 2\n---\n## Overview\nNew v2 template referencing [[runbooks/checklist]].\n\n## Escalation\nPage SRE.\n';
      const upgraded = upgradeNoteKeepingAnnotations(v.read('runbooks/db.md'), tpl);
      v.write('runbooks/db.md', upgraded.upgradedContent);
      assert.equal(upgraded.preservedAnnotations.length, 1);
      assert.match(v.read('runbooks/db.md'), /Verify replication lag < 50ms/);
      assert.match(v.read('runbooks/db.md'), /New v2 template/);

      v.rename('runbooks/checklist.md', 'runbooks/preflight.md');
      assert.match(v.read('runbooks/preflight.md'), /Pre-flight checks\./);
      assert.equal(resolveVaultLink('runbooks/db.md', 'runbooks/checklist', v.listFiles()), null);
    },
  );
});

test('OT-31.15: preview automatic frontmatter repairs before saving', () => {
  withTempVault(
    {
      'flow.md': '# Payment Flow\nHandles capture and links [[settlement]].\n',
      'settlement.md': '# Settlement\nDaily batch.\n',
    },
    (_dir, v) => {
      const before = v.read('flow.md');
      const preview = previewFrontmatterRepairs('flow.md', before, '2026-04-10T00:00:00Z');
      assert.equal(preview.needsRepair, true);
      assert.equal(preview.bodyIntact, true);
      assert.ok(preview.changes.some((c) => c.field === 'type'));
      assert.equal(v.read('flow.md'), before);

      v.write('flow.md', preview.repairedContent);
      assert.match(v.read('flow.md'), /Handles capture and links \[\[settlement\]\]\./);
      v.rename('settlement.md', 'settlement-v2.md');
      assert.equal(resolveVaultLink('flow.md', 'settlement', v.listFiles()), null);
    },
  );
});

test('OT-31.16: report graph clusters disconnected by a recent move', () => {
  withTempVault(
    {
      'a.md': '# A\nLinks [[sub/b]].\n',
      'sub/b.md': '# B\nLinks [C](./c.md).\n',
      'sub/c.md': '# C\nCluster tail.\n',
    },
    (_dir, v) => {
      const report = detectDisconnectedClustersAfterMove(v.snapshots(), 'sub/b.md', 'archive/b-moved.md', false);
      assert.equal(report.componentsBefore, 1);
      assert.ok(report.componentsAfter > 1);
      assert.ok(report.newlyDisconnectedClusters.length >= 2);
      assert.ok(report.brokenEdges.length >= 1);

      v.rename('sub/b.md', 'archive/b-moved.md');
      assert.match(v.read('archive/b-moved.md'), /\[C\]\(\.\/c\.md\)/);
      assert.equal(resolveVaultLink('a.md', 'sub/b', v.listFiles()), null);
    },
  );
});

test('OT-31.17: limit graph expansion by relationship type', () => {
  withTempVault(
    {
      'focus.md': '# Focus\nLinks [[wiki-peer]] and ![[embed-note]].\n',
      'wiki-peer.md': '# Wiki Peer\nPeer content.\n',
      'embed-note.md': '# Embed Note\nEmbed content.\n',
      'new-decision.md': '# New Decision\nReplacement decision.\n',
    },
    (_dir, v) => {
      const snaps = v.snapshots({
        'focus.md': { frontmatter: { superseded_by: '[[new-decision]]' } },
      });
      const onlySupersedes = expandGraphByRelationship(snaps, 'focus.md', 1, ['supersedes']);
      assert.deepEqual(onlySupersedes.nodes, ['focus.md', 'new-decision.md']);
      assert.equal(onlySupersedes.edges.every((e) => e.relationship === 'supersedes'), true);

      v.rename('wiki-peer.md', 'wiki-peer-v2.md');
      assert.match(v.read('wiki-peer-v2.md'), /Peer content\./);
      assert.equal(resolveVaultLink('focus.md', 'wiki-peer', v.listFiles()), null);
    },
  );
});

test('OT-31.18: show documentation coverage by repository package', () => {
  withTempVault(
    {
      'docs/pkg-a.md': '# Pkg A\nLinks [[docs/pkg-b-todo]].\n',
      'docs/pkg-b-todo.md': '# Pkg B Todo\nPlaceholder.\n',
    },
    (_dir, v) => {
      const snaps = v.snapshots({
        'docs/pkg-a.md': {
          frontmatter: {
            sources: [{ resource: 'crates/pkg-a/src/lib.rs' }],
            verified: [{ by: 'human:alice', at: '2026-04-01T00:00:00Z' }],
          },
        },
      });
      const report = computePackageCoverage(
        [
          { packageName: 'pkg-a', packagePath: 'crates/pkg-a', ecosystem: 'rust', sourceFiles: ['crates/pkg-a/src/lib.rs'] },
          { packageName: 'pkg-b', packagePath: 'crates/pkg-b', ecosystem: 'rust', sourceFiles: ['crates/pkg-b/src/lib.rs'] },
        ],
        snaps,
      );
      assert.equal(report.packages.find((p) => p.packageName === 'pkg-a')?.coveragePct, 100);
      assert.equal(report.packages.find((p) => p.packageName === 'pkg-b')?.coveragePct, 0);
      assert.equal(report.overallCoveragePct, 50);

      v.rename('docs/pkg-b-todo.md', 'docs/pkg-b.md');
      assert.match(v.read('docs/pkg-b.md'), /Placeholder\./);
      assert.equal(resolveVaultLink('docs/pkg-a.md', 'docs/pkg-b-todo', v.listFiles()), null);
    },
  );
});

test('OT-31.19: distinguish unsupported parsers from files without symbols', () => {
  withTempVault(
    {
      'doc-a.md': '# A\nLinks [[doc-b]].\n',
      'doc-b.md': '# B\nSaved note.\n',
    },
    (_dir, v) => {
      const withSyms = classifySourceFileSymbols('src/calc.rs', 'pub fn compute_total() {}\n');
      const noSyms = classifySourceFileSymbols('src/empty.rs', '// comment-only file\n');
      const unsupported = classifySourceFileSymbols('proto/orders.proto', 'syntax = "proto3";\n');

      assert.equal(withSyms.outcome, 'parsed_with_symbols');
      assert.deepEqual(withSyms.symbols, ['compute_total']);
      assert.equal(noSyms.outcome, 'parsed_no_symbols');
      assert.equal(noSyms.language, 'rust');
      assert.equal(unsupported.outcome, 'unsupported_parser');
      assert.equal(unsupported.language, null);

      v.rename('doc-b.md', 'doc-b-renamed.md');
      assert.match(v.read('doc-b-renamed.md'), /Saved note\./);
      assert.equal(resolveVaultLink('doc-a.md', 'doc-b', v.listFiles()), null);
    },
  );
});

test('OT-31.20: explain why a referenced file was excluded from scanning', () => {
  withTempVault(
    {
      'docs/a.md': '# A\nLinks [[docs/b]].\n',
      'docs/b.md': '# B\nBody intact.\n',
    },
    (_dir, v) => {
      assert.equal(explainScanExclusion('node_modules/pkg/readme.md').ruleCode, 'skipped_directory');
      assert.equal(explainScanExclusion('.env').ruleCode, 'hidden_file');
      assert.equal(explainScanExclusion('secrets/tls.pem').ruleCode, 'secret_file');
      assert.equal(
        explainScanExclusion('generated/out.md', { exists: true, gitignorePatterns: ['generated/'] }).ruleCode,
        'included',
      );
      assert.equal(explainScanExclusion('docs/a.md', { exists: true, sizeBytes: 5_000_000 }).ruleCode, 'fts_size_cap');

      v.rename('docs/b.md', 'docs/b2.md');
      assert.match(v.read('docs/b2.md'), /Body intact\./);
      assert.equal(resolveVaultLink('docs/a.md', 'docs/b', v.listFiles()), null);
    },
  );
});

test('OT-31.21: collect outstanding reviewer disagreements by document', () => {
  withTempVault(
    {
      'rfcs/cache.md': '# Cache RFC\nSee [[rfcs/storage]].\n## Eviction\n<!-- review:disagreement reviewer=carol status=open Need p99 benchmark -->\n',
      'rfcs/storage.md': '# Storage\nStable doc.\n',
    },
    (_dir, v) => {
      const snaps = v.snapshots({
        'rfcs/cache.md': {
          title: 'Cache RFC',
          frontmatter: {
            review_disagreements: [
              { id: 'd1', section: 'Eviction', reviewers: ['alice', 'bob'], summary: 'LRU vs LFU', status: 'open' },
              { id: 'd2', status: 'resolved', summary: 'Closed' },
            ],
          },
        },
      });
      const docs = collectReviewerDisagreements(
        snaps.map((s) => ({ path: s.path, title: s.title ?? s.path, content: s.content, frontmatter: s.frontmatter })),
      );
      assert.equal(docs.length, 1);
      assert.equal(docs[0].path, 'rfcs/cache.md');
      assert.equal(docs[0].openCount, 2);

      v.rename('rfcs/storage.md', 'rfcs/storage-v2.md');
      assert.match(v.read('rfcs/storage-v2.md'), /Stable doc\./);
      assert.equal(resolveVaultLink('rfcs/cache.md', 'rfcs/storage', v.listFiles()), null);
    },
  );
});

test('OT-31.22: allow documentation retries for one failed section', () => {
  withTempVault(
    {
      'service.md': '---\ntype: Reference\n---\n## Overview\nStable overview linking [[other]].\n\n## Error Codes\n<!-- otto:section-status status=failed -->\nTimed out.\n\n## Examples\nVerified example.\n',
      'other.md': '# Other\nPeer.\n',
    },
    (_dir, v) => {
      const res = retryFailedSection(v.read('service.md'), 'Error Codes', '- `402` Payment required\n- `409` Conflict');
      assert.equal(res.sectionReplaced, true);
      assert.deepEqual(res.untouchedSections, ['Overview', 'Examples']);
      v.write('service.md', res.updatedContent);
      assert.match(v.read('service.md'), /`402` Payment required/);
      assert.match(v.read('service.md'), /Stable overview linking \[\[other\]\]\./);
      assert.match(v.read('service.md'), /Verified example\./);

      v.rename('other.md', 'other-v2.md');
      assert.equal(resolveVaultLink('service.md', 'other', v.listFiles()), null);
    },
  );
});

test('OT-31.23: mark archived decisions superseded by a newer note', () => {
  withTempVault(
    {
      'decisions/adr-001.md': '---\ntype: Decision\nstatus: stable\n---\n# Legacy Auth\nHistorical context.\n',
      'decisions/adr-002.md': '---\ntype: Decision\nstatus: stable\n---\n# OIDC Auth\nNew auth design.\n',
    },
    (_dir, v) => {
      const res = markDecisionSuperseded(
        'decisions/adr-001.md',
        v.read('decisions/adr-001.md'),
        'decisions/adr-002.md',
        v.read('decisions/adr-002.md'),
        'Migrated to OIDC',
      );
      v.write('decisions/adr-001.md', res.archivedUpdated);
      v.write('decisions/adr-002.md', res.replacementUpdated);
      assert.match(v.read('decisions/adr-001.md'), /status: deprecated/);
      assert.match(v.read('decisions/adr-001.md'), /Superseded by \[\[decisions\/adr-002\]\]/);
      assert.match(v.read('decisions/adr-001.md'), /Historical context\./);
      assert.match(v.read('decisions/adr-002.md'), /supersedes: \["\[\[decisions\/adr-001\]\]"\]/);

      // Rename newer decision -> explicit missing target detected on old link; content intact.
      v.rename('decisions/adr-002.md', 'decisions/adr-002-oidc.md');
      assert.match(v.read('decisions/adr-002-oidc.md'), /New auth design\./);
      assert.equal(resolveVaultLink('decisions/adr-001.md', 'decisions/adr-002', v.listFiles()), null);
    },
  );
});

test('OT-31.24: link operational incidents back to the relevant runbook step', () => {
  withTempVault(
    {
      'runbooks/db-failover.md': '---\ntype: Runbook\n---\n# DB Failover\n## Step 1: Drain Traffic\nDrain.\n## Step 2: Promote Replica\nPromote.\n',
      'incidents/inc-404.md': '---\ntype: Incident\n---\n# INC-404\nReplica lag spike.\n',
    },
    (_dir, v) => {
      const res = linkIncidentToRunbookStep(
        'incidents/inc-404.md',
        v.read('incidents/inc-404.md'),
        'runbooks/db-failover.md',
        v.read('runbooks/db-failover.md'),
        'Step 2: Promote Replica',
        'INC-404',
        'Replica lag delayed promotion',
      );
      assert.equal(res.record.stepExists, true);
      assert.equal(res.record.missingTarget, null);
      v.write('incidents/inc-404.md', res.incidentUpdated);
      v.write('runbooks/db-failover.md', res.runbookUpdated);
      assert.match(v.read('incidents/inc-404.md'), /\[\[runbooks\/db-failover#Step 2: Promote Replica\]\]/);

      // Missing step reports explicit missing target; rename runbook breaks old link explicitly.
      const missingStep = linkIncidentToRunbookStep(
        'incidents/inc-404.md',
        v.read('incidents/inc-404.md'),
        'runbooks/db-failover.md',
        v.read('runbooks/db-failover.md'),
        'Step 9: Nonexistent',
        'INC-404',
      );
      assert.equal(missingStep.record.stepExists, false);
      assert.equal(missingStep.record.missingTarget, 'runbooks/db-failover.md#Step 9: Nonexistent');

      v.rename('runbooks/db-failover.md', 'runbooks/db-failover-v2.md');
      assert.equal(resolveVaultLink('incidents/inc-404.md', 'runbooks/db-failover', v.listFiles()), null);
    },
  );
});

test('OT-31.25: offer a printable offline bundle of selected linked procedures', () => {
  withTempVault(
    {
      'runbooks/primary.md': '# Primary Failover\nFollow [[runbooks/secondary]] and verify [[missing-checklist]].\n',
      'runbooks/secondary.md': '# Secondary Verification\nConfirm metrics.\n',
    },
    (_dir, v) => {
      const bundle = buildOfflineProcedureBundle(
        v.snapshots({
          'runbooks/primary.md': { title: 'Primary Failover' },
          'runbooks/secondary.md': { title: 'Secondary Verification' },
        }),
        ['runbooks/primary.md'],
        v.listFiles(),
        { title: 'DR Runbook Pack', includeLinkedDepth: 1 },
      );
      assert.equal(bundle.documents.length, 2);
      assert.deepEqual(bundle.missingTargets, ['missing-checklist']);
      assert.match(bundle.printableHtml, /@media print/);
      assert.match(bundle.printableHtml, /DR Runbook Pack/);
      assert.match(bundle.printableHtml, /missing-target/);
      assert.match(bundle.markdown, /Primary Failover/);
      assert.match(bundle.markdown, /Secondary Verification/);

      // Rename secondary procedure -> bundle explicitly flags old target as missing while content stays intact.
      v.rename('runbooks/secondary.md', 'runbooks/secondary-v2.md');
      const afterRename = buildOfflineProcedureBundle(v.snapshots(), ['runbooks/primary.md'], v.listFiles());
      assert.ok(afterRename.missingTargets.includes('runbooks/secondary'));
      assert.match(v.read('runbooks/secondary-v2.md'), /Confirm metrics\./);
    },
  );
});
