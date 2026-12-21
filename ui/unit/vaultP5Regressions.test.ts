import { test } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';

import { previewFolderMove } from '../src/modules/vault/p5LinksGraph.ts';
import {
  compareApiDocVersions,
  traceParagraphRevisions,
  validateRelativeAssetLinks,
} from '../src/modules/vault/p5DocIntel.ts';
import {
  buildRetrySectionPayload,
  collectReviewerDisagreements,
  extractHandwrittenAnnotations,
  listNoteSections,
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

test('OT-31.04: previewFolderMove falls back to /absolute spelling when destination is shadowed', () => {
  const preview = previewFolderMove(
    [
      { path: 'old/auth.md', content: '# Old Auth\n' },
      { path: 'guides/new/auth.md', content: '# Shadow Auth\n' },
      { path: 'guides/a.md', content: '# Guide A\nLinks to [[old/auth]].\n' },
    ],
    'old',
    'new',
  );
  assert.equal(preview.affectedBacklinks.length, 1);
  assert.equal(preview.affectedBacklinks[0].proposedTarget, '/new/auth');
  assert.equal(preview.affectedBacklinks[0].newResolved, 'new/auth.md');
  assert.equal(preview.affectedBacklinks[0].missingTarget, false);
});

test('OT-31.09: inline source citation does not inherit unrelated section revision', () => {
  const md = `---
type: Reference
---
## Response
[source:src/B.rs] Unrelated inline citation.

[source:src/A.rs] Matching inline citation.
`;
  const fm = {
    generated: { by: 'agent:docs', revision: 'docrev1' },
    sources: [{ resource: 'src/A.rs', section: 'Response', revision: 'A1' }],
  };
  const prov = traceParagraphRevisions(md, fm);
  assert.equal(prov.length, 2);
  assert.equal(prov[0].sourceResource, 'src/B.rs');
  assert.equal(prov[0].sourceRevision, null);
  assert.equal(prov[1].sourceResource, 'src/A.rs');
  assert.equal(prov[1].sourceRevision, 'A1');
});

test('OT-31.11: compareApiDocVersions keys fields by full heading ancestry across repeated Response subheadings', () => {
  const before = `# API
## GET /orders
### Response
| Field | Type | Required | Description |
| --- | --- | --- | --- |
| id | string | yes | Order ID |

## GET /users
### Response
| Field | Type | Required | Description |
| --- | --- | --- | --- |
| id | string | yes | User ID |
`;
  const after = `# API
## GET /orders
### Response
| Field | Type | Required | Description |
| --- | --- | --- | --- |
| id | integer | yes | Order ID |

## GET /users
### Response
| Field | Type | Required | Description |
| --- | --- | --- | --- |
| id | string | yes | User ID |
`;
  const diff = compareApiDocVersions(before, after);
  assert.equal(diff.changes.length, 1);
  assert.equal(diff.changes[0].scope, 'API > GET /orders > Response');
  assert.equal(diff.changes[0].field, 'id');
  assert.equal(diff.changes[0].kind, 'type_changed');
  assert.equal(diff.changes[0].breaking, true);
});

test('OT-31.13: validateRelativeAssetLinks resolves Markdown assets strictly from source directory', () => {
  const report = validateRelativeAssetLinks(
    [{ path: 'docs/a.md', content: '# A\nSee [diagram](diagram.png).\n' }],
    ['docs/a.md', 'other/diagram.png'],
  );
  assert.equal(report.exportReady, false);
  assert.equal(report.brokenAssets.length, 1);
  assert.equal(report.brokenAssets[0].sourcePath, 'docs/a.md');
  assert.equal(report.brokenAssets[0].rawLink, 'diagram.png');
});

test('OT-31.14: template upgrade keeps fenced shell comments and trailing handwritten text', () => {
  const existing = `---
type: Runbook
---
## Overview
Old.

## Handwritten Annotations
\`\`\`sh
# Check service
systemctl status cache-d
\`\`\`

Trailing handwritten note.
`;
  const anns = extractHandwrittenAnnotations(existing);
  assert.equal(anns.length, 1);
  assert.ok(anns[0].content.includes('# Check service'));
  assert.ok(anns[0].content.includes('Trailing handwritten note.'));

  const upgraded = upgradeNoteKeepingAnnotations(existing, '---\ntype: Runbook\n---\n## Overview\nNew.\n');
  assert.ok(upgraded.upgradedContent.includes('# Check service'));
  assert.ok(upgraded.upgradedContent.includes('systemctl status cache-d'));
  assert.ok(upgraded.upgradedContent.includes('Trailing handwritten note.'));
});

test('OT-31.15: previewFrontmatterRepairs respects OKF reserved-note rules for directory index.md and log.md', () => {
  const dirIdx = previewFrontmatterRepairs('docs/index.md', '# Docs Index\n- [[docs/a]]\n');
  assert.equal(dirIdx.needsRepair, false);

  const log = previewFrontmatterRepairs('docs/log.md', '## 2026-04-01\n- Added a\n');
  assert.equal(log.needsRepair, false);

  const badDirIdx = previewFrontmatterRepairs('docs/index.md', '---\ntype: Concept\n---\n# Docs\n');
  assert.equal(badDirIdx.needsRepair, true);
  assert.equal(badDirIdx.repairedContent, '# Docs\n');

  const rootIdx = previewFrontmatterRepairs('index.md', '---\nokf_version: "0.2"\ntype: Bad\n---\n# Root\n');
  assert.equal(rootIdx.needsRepair, true);
  assert.ok(rootIdx.repairedContent.includes('okf_version'));
  assert.ok(!rootIdx.repairedContent.includes('type:'));
});

test('OT-31.18: computePackageCoverage assigns nested package files once to owning package', () => {
  const report = computePackageCoverage(
    [
      { packageName: 'root-app', packagePath: '.', ecosystem: 'node', sourceFiles: ['src/a.ts', 'packages/b/src/b.ts'] },
      { packageName: 'pkg-b', packagePath: 'packages/b', ecosystem: 'node', sourceFiles: ['packages/b/src/b.ts'] },
    ],
    [{ path: 'docs/b.md', content: '', frontmatter: { sources: [{ resource: 'packages/b/src/b.ts' }] } }],
  );
  const root = report.packages.find((p) => p.packageName === 'root-app')!;
  const pkgB = report.packages.find((p) => p.packageName === 'pkg-b')!;
  assert.equal(root.totalFiles, 1);
  assert.equal(root.documentedFiles, 0);
  assert.equal(root.coveragePct, 0);
  assert.equal(pkgB.totalFiles, 1);
  assert.equal(pkgB.documentedFiles, 1);
  assert.equal(pkgB.coveragePct, 100);
  assert.equal(report.overallCoveragePct, 50);
});

test('OT-31.19: classifySourceFileSymbols handles same-line Rust attributes', () => {
  const res = classifySourceFileSymbols('lib.rs', '#[inline] pub fn compute() {}\n');
  assert.equal(res.outcome, 'parsed_with_symbols');
  assert.deepEqual(res.symbols, ['compute']);
});

test('OT-31.20: explainScanExclusion matches scan::walk rules (gitignore does not exclude)', () => {
  const res = explainScanExclusion('generated/out.md', { exists: true, gitignorePatterns: ['generated/'] });
  assert.equal(res.excluded, false);
  assert.equal(res.ruleCode, 'included');
});

test('OT-31.21: collectReviewerDisagreements excludes quoted status="resolved" markers', () => {
  const docs = collectReviewerDisagreements([
    {
      path: 'cache.md',
      title: 'Cache',
      content: `## Policy
<!-- review:disagreement reviewer="alice" status="resolved" Agreed -->
<!-- review:disagreement reviewer="bob" status="open" Needs review -->
`,
    },
  ]);
  assert.equal(docs.length, 1);
  assert.equal(docs[0].openCount, 1);
  assert.deepEqual(docs[0].items[0].reviewers, ['bob']);
});

test('OT-31.22: retryFailedSection rejects ambiguous bare heading and targets second Response cleanly', () => {
  const md = `# Endpoint A
## Response
Endpoint A body.

# Endpoint B
## Response
Failed body.
`;
  const secs = listNoteSections(md);
  assert.ok(secs.some((s) => s.selector === 'Endpoint B > Response'));

  const amb = retryFailedSection(md, 'Response', 'Replaced');
  assert.equal(amb.sectionReplaced, false);
  assert.equal(amb.updatedContent, md);
  assert.match(amb.error ?? '', /ambiguous/i);

  const ok = retryFailedSection(md, 'Endpoint B > Response', 'Fixed B body.');
  assert.equal(ok.sectionReplaced, true);
  assert.ok(ok.updatedContent.includes('# Endpoint A\n## Response\nEndpoint A body.\n\n'));
  assert.ok(ok.updatedContent.includes('# Endpoint B\n## Response\nFixed B body.\n'));
});

test('OT-31.23: markDecisionSuperseded rejects self-superseding paths', () => {
  assert.throws(
    () => markDecisionSuperseded('decisions/a.md', '# A\n', './decisions/a.md', '# A\n'),
    /differ|supersede itself/i,
  );
});

test('OT-31.24: linkIncidentToRunbookStep appends navigable link to note body separately from frontmatter', () => {
  const res = linkIncidentToRunbookStep(
    'incidents/inc-1.md',
    '---\ntype: Incident\n---\n# INC-1\nInitial notes.\n',
    'runbooks/failover.md',
    '# Failover\n## Promote Replica\nSteps.\n',
    'Promote Replica',
    'INC-1',
  );
  const body = res.incidentUpdated.replace(/^---\r?\n[\s\S]*?\r?\n---\r?\n/, '');
  assert.ok(body.includes('[[runbooks/failover#Promote Replica]]'));
});

test('OT-31.25: buildOfflineProcedureBundle rewrites Markdown and wiki links to local anchors in both formats', () => {
  const bundle = buildOfflineProcedureBundle(
    [
      { path: 'a.md', title: 'Proc A', content: '# Proc A\nSee [Next](b.md).\n' },
      { path: 'b.md', title: 'Proc B', content: '# Proc B\nBack to [[a|Start]].\n' },
    ],
    ['a.md'],
    ['a.md', 'b.md'],
    { includeLinkedDepth: 1, title: 'Offline Pack' },
  );
  const bAnchor = bundle.documents.find((d) => d.path === 'b.md')!.anchorId;
  assert.ok(bundle.printableHtml.includes(`<a href="#${bAnchor}">Next</a>`));
  assert.ok(bundle.printableHtml.includes(`id="${bAnchor}"`));
  assert.ok(bundle.markdown.includes(`[Next](#${bAnchor})`));
  assert.ok(!bundle.markdown.includes('[Next](b.md)'));
});

test('OT-31.22: KnowledgeOpsPanel runRetrySection sends unsuffixed ancestryPath with section_index for duplicate headings under # API', async () => {
  const md = `# API\n\n## Response\nFirst response body.\n\n## Response\nSecond broken body.\n`;
  const sections = listNoteSections(md);
  assert.equal(sections.length, 3);
  assert.equal(sections[2].selector, 'API > Response#2');
  assert.equal(sections[2].ancestryPath, 'API > Response');
  assert.equal(sections[2].index, 2);

  let sentPayload: Record<string, unknown> | null = null;
  let openedPath: string | null = null;
  const panel = componentFunctions(
    new URL('../src/modules/vault/KnowledgeOpsPanel.svelte', import.meta.url),
    ['runRetrySection'],
    {
      wsId: 'ws-1',
      vaultId: 7,
      notePath: 'api.md',
      noteSections: sections,
      retrySectionSelector: 'API > Response#2',
      retrySectionBody: 'Fixed second response.',
      buildRetrySectionPayload,
      vault: {
        note: { meta: { hash: 'h-123' } },
        open: async (p: string) => {
          openedPath = p;
        },
      },
      toasts: { success: () => {} },
      runOp: async (_label: string, fn: () => Promise<unknown>) => fn(),
      p5VaultApi: {
        retrySection: async (_ws: string, _vid: number, req: Record<string, unknown>) => {
          sentPayload = req;
          return { section_replaced: true };
        },
      },
    },
  );

  await panel.runRetrySection();
  assert.deepEqual(sentPayload, {
    path: 'api.md',
    heading: 'API > Response',
    replacement_body: 'Fixed second response.',
    if_hash: 'h-123',
    section_index: 2,
  });
  assert.equal(openedPath, 'api.md');
  assert.equal(panel.retrySectionBody, '');
});
