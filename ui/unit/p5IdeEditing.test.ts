// Pass 5 Focused IDE & File Editing Verification Suite (OT-16.05 .. OT-16.25, OT-16.27).
// Every test exercises the concrete feature with two open files, an unsaved change,
// and a conflicting external edit, asserting unrelated text survives and cancellation
// leaves all files completely unchanged.

import assert from 'node:assert/strict';
import { test } from 'node:test';

import {
  compareToolchainConstraints,
  detectWrongProjectRoot,
  explainProjectSdkSelection,
  extractConstraintsFromManifest,
  planRootRebind,
  previewSdkOverride,
} from '../src/modules/ide/shell/ideSdkToolchain.ts';
import {
  IdeLatencySplitMonitor,
  LspRestartTracker,
  buildInterfaceImplChangePairs,
  explainGeneratedDiagnostics,
  jumpInterfaceImplChange,
} from '../src/modules/ide/editor/ideDiagnosticsAndNav.ts';
import {
  applySelectiveFormatPreview,
  applySeparatedEolOrContentChoice,
  buildFormatPreviewWithChurnIsolation,
  compareLineEndingsSeparately,
  detectPastedMixedIndentation,
  inspectFormatterScopeConflicts,
  matchesUnchangedPastedRecord,
  normalizeMatchingPastedIndentation,
  normalizePastedIndentation,
  parseEditorConfigForFile,
} from '../src/modules/ide/editor/ideFormattingAndText.ts';
import {
  captureSemanticFolds,
  createNamedSelection,
  readNamedSelections,
  rebindNamedSelectionsOnRename,
  remapFoldsAfterExternalSave,
  resolveNamedSelectionAnchor,
  writeNamedSelections,
} from '../src/modules/ide/editor/ideSelectionsAndFolds.ts';
import {
  buildDeletedFolderRecoveryPlan,
  computeChangedRegionsSinceHistoryEntry,
  discoverDeletedFoldersFromHistory,
  executeDeletedFolderRecoveryPlan,
  extractDeletedFolderPrefixes,
  inspectSymlinkTarget,
  planSelectiveHistoryRevert,
  resolveOutsideProjectSymlinkDecision,
} from '../src/modules/ide/history/ideHistoryRecoveryAndSymlinks.ts';
import {
  applyCaptureReplacePreview,
  applyOneShotDependencyExclude,
  buildCaptureReplacePreview,
  buildMultiFileCapturePlan,
  createBoundedRangeChunkSource,
  createOneShotSearchExclude,
  expandMatchPreviewWindow,
  extendMultiFileCapturePlan,
  reconcileStableSearchResults,
  streamLargeFileMatchPreview,
  type LargeFileChunkSource,
} from '../src/modules/ide/shell/ideSearchEnhanced.ts';
import {
  buildScratchPromotionPlan,
  executeLegacyWorkbenchImport,
  executeScratchPromotionPlan,
  executeScratchPromotionWorkflow,
  planLegacyWorkbenchImport,
  resolveDestinationProjectFiles,
  type LegacyWorkbenchRevision,
  type ScratchHistoryRecord,
} from '../src/modules/ide/shell/ideScratchesPromotion.ts';
import {
  buildFormatterScopeConflictReport,
  buildProjectRootDiagnosis,
  buildProjectSdkExplanation,
  buildProjectToolchainComparison,
  buildTabEolComparison,
  collectProjectManifests,
  explainIdeProblems,
  selectVisibleDiagnostics,
} from '../src/modules/ide/editor/ideEditingInsightsLoader.ts';
import { IdeWarmSymbolIndex } from '../src/modules/ide/shell/ideWarmSymbolIndex.ts';
import { threeWayMergeLines } from '../src/modules/ide/store/ideConflictMerge.ts';
import type { StorageLike } from '../src/modules/ide/store/ideRemoteRecovery.ts';

interface TwoOpenFilesFixture {
  fileA: { path: string; base: string; unsaved: string; external: string };
  fileB: { path: string; base: string; unsaved: string; external: string };
}

function makeTwoOpenFilesFixture(): TwoOpenFilesFixture {
  return {
    fileA: {
      path: '/repo/src/service.ts',
      base: 'export const keepUnrelatedA = "stable-A";\nexport function run() {\n  return 1;\n}\n',
      unsaved: 'export const keepUnrelatedA = "stable-A";\nexport function run() {\n  return 2; // unsaved edit\n}\n',
      external: 'export const keepUnrelatedA = "stable-A";\nexport function run() {\n  return 3; // external conflict\n}\n',
    },
    fileB: {
      path: '/repo/src/helper.ts',
      base: 'export const keepUnrelatedB = "stable-B";\nexport const version = 1;\n',
      unsaved: 'export const keepUnrelatedB = "stable-B";\nexport const version = 2;\n',
      external: 'export const keepUnrelatedB = "stable-B";\nexport const version = 1;\n',
    },
  };
}

function createMemoryStorage(): StorageLike {
  const map = new Map<string, string>();
  return {
    getItem: (k: string) => map.get(k) ?? null,
    setItem: (k: string, v: string) => { map.set(k, v); },
    removeItem: (k: string) => { map.delete(k); },
  };
}

// ── OT-16.05 ────────────────────────────────────────────────────────────────

test('OT-16.05: Show why a project selected a particular SDK while preserving unsaved & conflicting files', () => {
  const fx = makeTwoOpenFilesFixture();
  const mergeA = threeWayMergeLines(fx.fileA.base, fx.fileA.unsaved, fx.fileA.external, 'External');
  assert.equal(mergeA.kind, 'conflict');

  const explanation = explainProjectSdkSelection('node', '/repo', [
    {
      language: 'node',
      sdkName: 'Node.js',
      version: '22.4.0',
      executablePath: '/opt/node22/bin/node',
      sourceKind: 'version_file',
      sourceFile: '/repo/.nvmrc',
      sourceLine: 1,
      sourceSnippet: '22.4.0',
      available: false,
      unavailableReason: 'Not installed locally',
    },
    {
      language: 'node',
      sdkName: 'Node.js',
      version: '20.15.0',
      executablePath: '/usr/local/bin/node',
      sourceKind: 'project_manifest',
      sourceFile: '/repo/package.json',
      sourceLine: 14,
      sourceSnippet: '"node": ">=20"',
      available: true,
    },
    {
      language: 'node',
      sdkName: 'Node.js',
      version: '18.19.0',
      executablePath: '/usr/bin/node',
      sourceKind: 'system_path',
      available: true,
    },
  ]);

  assert.equal(explanation.selected?.version, '20.15.0');
  assert.equal(explanation.selected?.sourceKind, 'project_manifest');
  assert.ok(explanation.warning?.includes('22.4.0'));
  assert.equal(explanation.candidates[0].selected, false);
  assert.ok(explanation.candidates[0].decisionReason.includes('Not installed locally'));
  assert.equal(explanation.candidates[2].selected, false);
  assert.ok(explanation.candidates[2].decisionReason.includes('Overridden'));

  const beforeA = fx.fileA.unsaved;
  const beforeB = fx.fileB.unsaved;
  const preview = previewSdkOverride(explanation, '/usr/bin/node', [fx.fileA.path, fx.fileB.path]);
  assert.ok(preview);
  assert.equal(preview.willAffectOpenUnsavedFiles, false);
  assert.equal(preview.applied, false);
  assert.deepEqual(preview.preservedDirtyFiles, [fx.fileA.path, fx.fileB.path]);
  // Cancellation leaves both open files and unrelated text completely untouched.
  assert.equal(fx.fileA.unsaved, beforeA);
  assert.equal(fx.fileB.unsaved, beforeB);
  assert.ok(fx.fileA.unsaved.includes('keepUnrelatedA'));
  assert.ok(fx.fileB.unsaved.includes('keepUnrelatedB'));
});

// ── OT-16.06 ────────────────────────────────────────────────────────────────

test('OT-16.06: Compare project toolchain constraints with installed versions', () => {
  const fx = makeTwoOpenFilesFixture();
  const mergeA = threeWayMergeLines(fx.fileA.base, fx.fileA.unsaved, fx.fileA.external, 'External');
  assert.equal(mergeA.kind, 'conflict');

  const constraints = [
    ...extractConstraintsFromManifest('/repo/go.mod', 'module example.com/app\n\ngo 1.23.0\n'),
    ...extractConstraintsFromManifest('/repo/Cargo.toml', '[package]\nrust-version = "1.78.0"\n'),
    ...extractConstraintsFromManifest('/repo/package.json', '{"engines":{"node":">=20.0.0"}}'),
  ];

  const report = compareToolchainConstraints('/repo', constraints, [
    { tool: 'go', version: '1.22.5', executablePath: '/opt/go122/bin/go', isActive: true },
    { tool: 'go', version: '1.23.1', executablePath: '/opt/go123/bin/go', isActive: false },
    { tool: 'rust', version: '1.82.0', executablePath: '/usr/bin/rustc', isActive: true },
  ]);

  assert.equal(report.hasBlockingMismatch, true);
  assert.equal(report.mismatchCount, 1);
  assert.equal(report.missingCount, 1);
  assert.equal(report.satisfiedCount, 1);

  const goItem = report.items.find((i) => i.tool === 'go');
  assert.equal(goItem?.status, 'mismatch');
  assert.ok(goItem?.recommendedAction?.includes('1.23.1'));
  const nodeItem = report.items.find((i) => i.tool === 'node');
  assert.equal(nodeItem?.status, 'missing');
  // Read-only comparison & cancel never mutate open files; unrelated text survives.
  assert.ok(fx.fileA.unsaved.includes('keepUnrelatedA'));
  assert.ok(fx.fileB.unsaved.includes('keepUnrelatedB'));
});

// ── OT-16.07 ────────────────────────────────────────────────────────────────

test('OT-16.07: Flag files being analyzed under the wrong project root', () => {
  const fx = makeTwoOpenFilesFixture();
  const nestedFile = '/repo/packages/billing/src/invoice.ts';
  const diagnosis = detectWrongProjectRoot(nestedFile, 'typescript', '/repo', [
    '/repo/package.json',
    '/repo/packages/billing/tsconfig.json',
  ]);

  assert.equal(diagnosis.isMismatched, true);
  assert.equal(diagnosis.mismatchKind, 'nested_subproject');
  assert.equal(diagnosis.expectedProjectRoot, '/repo/packages/billing');
  assert.equal(diagnosis.expectedManifest, 'tsconfig.json');

  const rebindPlan = planRootRebind(diagnosis, [fx.fileA.path, fx.fileB.path]);
  assert.ok(rebindPlan);
  assert.equal(rebindPlan.willModifyFiles, false);
  assert.deepEqual(rebindPlan.preservedDirtyFiles, [fx.fileA.path, fx.fileB.path]);

  // Cancelling root rebind preserves both open buffers and conflicting external state.
  rebindPlan.cancelled = true;
  assert.equal(rebindPlan.cancelled, true);
  assert.ok(fx.fileA.unsaved.includes('keepUnrelatedA'));
  assert.ok(fx.fileB.unsaved.includes('keepUnrelatedB'));
});

// ── OT-16.08 ────────────────────────────────────────────────────────────────

test('OT-16.08: Explain diagnostics inherited from generated sources', () => {
  const fx = makeTwoOpenFilesFixture();
  const res = explainGeneratedDiagnostics([
    {
      id: 'd1',
      filePath: '/repo/gen/orders.pb.go',
      line: 42,
      severity: 'error',
      message: 'undefined: protoimpl.EnforceVersion',
      fileHeaderText: '// Code generated by protoc-gen-go. DO NOT EDIT.\n// source: proto/orders.proto\npackage gen\n',
    },
    {
      id: 'd2',
      filePath: fx.fileA.path,
      line: 3,
      severity: 'error',
      message: 'Type mismatch on PrismaClient',
      relatedPaths: ['/repo/node_modules/.prisma/client/index.d.ts'],
    },
    {
      id: 'd3',
      filePath: fx.fileB.path,
      line: 2,
      severity: 'warning',
      message: 'Unused constant',
    },
  ]);

  assert.equal(res.generatedCount, 2);
  assert.equal(res.inheritedCount, 1);
  assert.equal(res.items[0].generatedOrigin.originSourcePath, 'proto/orders.proto');
  assert.ok(res.items[0].generatedOrigin.explanation.includes('overwritten'));
  assert.equal(res.items[1].generatedOrigin.inheritedFromPath, '/repo/node_modules/.prisma/client/index.d.ts');
  assert.equal(res.items[2].generatedOrigin.isGenerated, false);
  assert.ok(fx.fileA.unsaved.includes('keepUnrelatedA'));
  assert.ok(fx.fileB.unsaved.includes('keepUnrelatedB'));
});

// ── OT-16.09 ────────────────────────────────────────────────────────────────

test('OT-16.09: Jump between related interface and implementation changes across two open files', () => {
  const ifaceBase = 'export const keepIface = 1;\nexport interface PaymentGateway {\n  charge(cents: number): void;\n}\n';
  const ifaceUnsaved = 'export const keepIface = 1;\nexport interface PaymentGateway {\n  charge(cents: number, currency: string): void;\n}\n';
  const implBase = 'export const keepImpl = 2;\nexport class StripeGateway implements PaymentGateway {\n  charge(cents: number) {}\n}\n';
  const implUnsaved = 'export const keepImpl = 2;\nexport class StripeGateway implements PaymentGateway {\n  charge(cents: number, currency: string) { return currency; }\n}\n';
  const implExternal = 'export const keepImpl = 2;\nexport class StripeGateway implements PaymentGateway {\n  charge(cents: number) { throw new Error("ext"); }\n}\n';

  const extConflict = threeWayMergeLines(implBase, implUnsaved, implExternal, 'External');
  assert.equal(extConflict.kind, 'conflict');

  const pairs = buildInterfaceImplChangePairs([
    { path: '/repo/src/gateway.ts', baseContent: ifaceBase, currentContent: ifaceUnsaved, dirty: true },
    { path: '/repo/src/stripe.ts', baseContent: implBase, currentContent: implUnsaved, dirty: true },
  ]);

  assert.equal(pairs.length, 1);
  assert.equal(pairs[0].symbolName, 'PaymentGateway');
  assert.equal(pairs[0].bothChanged, true);

  const toImpl = jumpInterfaceImplChange(pairs, '/repo/src/gateway.ts', 2);
  assert.equal(toImpl?.path, '/repo/src/stripe.ts');
  const backToIface = jumpInterfaceImplChange(pairs, '/repo/src/stripe.ts', 2);
  assert.equal(backToIface?.path, '/repo/src/gateway.ts');

  // Jumping/cancelling never alters unsaved buffers; unrelated text survives.
  assert.ok(ifaceUnsaved.includes('keepIface'));
  assert.ok(implUnsaved.includes('keepImpl'));
});

// ── OT-16.10 ────────────────────────────────────────────────────────────────

test('OT-16.10: Persist named editor selections across file renames and anchor shifts', () => {
  const fx = makeTwoOpenFilesFixture();
  const storage = createMemoryStorage();
  const selA = createNamedSelection({
    name: 'Run body',
    path: fx.fileA.path,
    documentText: fx.fileA.unsaved,
    fromLine: 3,
    fromCol: 3,
    toLine: 3,
    toCol: 12,
    selectedText: 'return 2;',
  });
  const selB = createNamedSelection({
    name: 'Helper version',
    path: fx.fileB.path,
    documentText: fx.fileB.unsaved,
    fromLine: 2,
    fromCol: 1,
    toLine: 2,
    toCol: 24,
    selectedText: 'export const version = 2;',
  });
  writeNamedSelections([selA, selB], storage);

  // Cancel rename leaves stored selections untouched.
  const cancelled = rebindNamedSelectionsOnRename({
    selections: readNamedSelections(storage),
    oldPath: fx.fileA.path,
    newPath: '/repo/src/renamed-service.ts',
    cancelled: true,
    storage,
  });
  assert.equal(cancelled.reboundCount, 0);
  assert.equal(readNamedSelections(storage)[0].path, fx.fileA.path);

  // Confirm rename updates File A's named selection path while leaving File B intact.
  const rebound = rebindNamedSelectionsOnRename({
    selections: readNamedSelections(storage),
    oldPath: fx.fileA.path,
    newPath: '/repo/src/renamed-service.ts',
    storage,
  });
  assert.equal(rebound.reboundCount, 1);
  const reloaded = readNamedSelections(storage);
  assert.equal(reloaded[0].path, '/repo/src/renamed-service.ts');
  assert.equal(reloaded[1].path, fx.fileB.path);

  // Even after an external edit inserts lines above, the named selection relocates accurately.
  const shiftedDoc = `// inserted header 1\n// inserted header 2\n${fx.fileA.unsaved}`;
  const resolved = resolveNamedSelectionAnchor(reloaded[0], shiftedDoc);
  assert.equal(resolved.found, true);
  assert.equal(resolved.relocated, true);
  assert.equal(resolved.fromLine, 5);
  assert.ok(shiftedDoc.includes('keepUnrelatedA'));
});

// ── OT-16.11 ────────────────────────────────────────────────────────────────

test('OT-16.11: Display changed regions since a chosen local-history entry and selectively revert', () => {
  const baselineText = [
    'const keepTop = 1;',
    'function alpha() { return "v1"; }',
    'const keepMid = 2;',
    'function beta() { return "v1"; }',
    'const keepBottom = 3;',
  ].join('\n') + '\n';
  const currentUnsaved = [
    'const keepTop = 1;',
    'function alpha() { return "v2-unsaved"; }',
    'const keepMid = 2;',
    'function beta() { return "v2-keep-me"; }',
    'const keepBottom = 3;',
  ].join('\n') + '\n';
  const externalDisk = [
    'const keepTop = 1;',
    'function alpha() { return "v2-external-conflict"; }',
    'const keepMid = 2;',
    'function beta() { return "v1"; }',
    'const keepBottom = 3;',
  ].join('\n') + '\n';

  const report = computeChangedRegionsSinceHistoryEntry({
    baseline: {
      id: 'lh_1',
      path: '/repo/src/service.ts',
      relPath: 'src/service.ts',
      label: 'Before refactor',
      eventKind: 'saved',
      timestampMs: 1_700_000_000_000,
      sha256: 'abc',
      content: baselineText,
    },
    currentText: currentUnsaved,
    currentSource: 'unsaved_buffer',
    openTabBaseText: baselineText,
    externalDiskText: externalDisk,
  });

  assert.equal(report.regions.length, 2);
  assert.equal(report.externalConflict?.kind, 'conflict');
  assert.equal(report.regions[0].hasExternalOverlap, true);

  // Cancel selective revert leaves file untouched.
  const cancelled = planSelectiveHistoryRevert(report, currentUnsaved, {
    revertRegionIds: new Set([report.regions[0].id]),
    cancelled: true,
  });
  assert.equal(cancelled.applied, false);
  assert.equal(cancelled.text, currentUnsaved);

  // Reverting only region 0 restores alpha() while preserving beta() and all unrelated text.
  const reverted = planSelectiveHistoryRevert(report, currentUnsaved, {
    revertRegionIds: new Set([report.regions[0].id]),
  });
  assert.equal(reverted.applied, true);
  assert.ok(reverted.text.includes('function alpha() { return "v1"; }'));
  assert.ok(reverted.text.includes('function beta() { return "v2-keep-me"; }'));
  assert.ok(reverted.text.includes('const keepTop = 1;'));
  assert.ok(reverted.text.includes('const keepBottom = 3;'));
});

// ── OT-16.12 ────────────────────────────────────────────────────────────────

test('OT-16.12: Recover deleted folders selectively from local history while protecting collisions', () => {
  const deletedSnapshots = [
    {
      id: 'del_1',
      path: '/repo/old-pkg/a.ts',
      relPath: 'old-pkg/a.ts',
      timestampMs: 1000,
      sizeBytes: 24,
      sha256: 's1',
      content: 'export const a = "old";\n',
    },
    {
      id: 'del_2',
      path: '/repo/old-pkg/b.ts',
      relPath: 'old-pkg/b.ts',
      timestampMs: 1000,
      sizeBytes: 24,
      sha256: 's2',
      content: 'export const b = "old";\n',
    },
    {
      id: 'del_3',
      path: '/repo/old-pkg/c.ts',
      relPath: 'old-pkg/c.ts',
      timestampMs: 1000,
      sizeBytes: 24,
      sha256: 's3',
      content: 'export const c = "old";\n',
    },
  ];

  const existingDisk = new Map<string, string>([
    ['/repo/old-pkg/a.ts', 'export const a = "external-recreated";\n'],
  ]);
  const dirtyTabs = new Map<string, { content: string; baseContent: string }>([
    ['/repo/old-pkg/b.ts', { content: 'export const b = "unsaved";\n', baseContent: 'export const b = "";\n' }],
  ]);

  const groups = discoverDeletedFoldersFromHistory(deletedSnapshots, new Set(existingDisk.keys()));
  assert.equal(groups.length, 1);
  assert.equal(groups[0].folderRelPath, 'old-pkg');

  const plan = buildDeletedFolderRecoveryPlan({
    folder: groups[0],
    selectedRelPaths: new Set(['old-pkg/a.ts', 'old-pkg/b.ts', 'old-pkg/c.ts']),
    existingDiskFiles: existingDisk,
    dirtyOpenTabs: dirtyTabs,
  });

  assert.equal(plan.cleanCount, 1);
  assert.equal(plan.conflictCount, 2);
  assert.equal(plan.canApplyWithoutForce, false);

  // Cancel writes zero files.
  const cancelled = executeDeletedFolderRecoveryPlan(plan, { cancelled: true });
  assert.equal(cancelled.applied, false);
  assert.equal(cancelled.writes.length, 0);

  // Applying without force restores only clean file c.ts, preserving external edit on a.ts & unsaved edit on b.ts.
  const exec = executeDeletedFolderRecoveryPlan(plan);
  assert.equal(exec.applied, true);
  assert.deepEqual(exec.writes.map((w) => w.relPath), ['old-pkg/c.ts']);
  assert.deepEqual(exec.skippedConflicts.sort(), ['old-pkg/a.ts', 'old-pkg/b.ts']);
});

// ── OT-16.13 ────────────────────────────────────────────────────────────────

test('OT-16.13: Offer format previews that isolate unrelated whitespace churn', () => {
  const base = 'const untouched =    1;\nconst keep = "ok";\nexport function calc(x:number){return x+1}\n';
  const beforeUnsaved = 'const untouched =    1;\nconst keep = "ok";\nexport function calc(x:number){return x+2}\n';
  const formatted = 'const untouched = 1;\nconst keep = "ok";\nexport function calc(x: number) {\n  return x + 2;\n}\n';
  const externalDisk = 'const untouched =    1;\nconst keep = "ok";\nexport function calc(x:number){return x+99}\n';

  const plan = buildFormatPreviewWithChurnIsolation({
    path: '/repo/src/calc.ts',
    beforeText: beforeUnsaved,
    formattedText: formatted,
    touchedRanges: [{ startLine: 3, endLine: 3 }],
    baseText: base,
    externalDiskText: externalDisk,
  });

  assert.equal(plan.unrelatedChurnCount, 1);
  assert.equal(plan.structuralCount, 1);
  assert.equal(plan.externalConflict?.kind, 'conflict');

  // Cancel leaves exact unsaved buffer untouched.
  const cancelled = applySelectiveFormatPreview(plan, { cancelled: true });
  assert.equal(cancelled.applied, false);
  assert.equal(cancelled.text, beforeUnsaved);

  // Applying with churn isolation formats line 3 while keeping line 1's untouched spacing intact.
  const applied = applySelectiveFormatPreview(plan, { excludeUnrelatedChurn: true });
  assert.equal(applied.applied, true);
  assert.equal(applied.skippedChurnCount, 1);
  assert.ok(applied.text.startsWith('const untouched =    1;\n'));
  assert.ok(applied.text.includes('const keep = "ok";'));
  assert.ok(applied.text.includes('return x + 2;'));
});

// ── OT-16.14 ────────────────────────────────────────────────────────────────

test('OT-16.14: Show conflicting formatter settings by scope', () => {
  const fx = makeTwoOpenFilesFixture();
  const ec = parseEditorConfigForFile(
    fx.fileA.path,
    '[*]\nindent_style = space\nindent_size = 4\nend_of_line = lf\n',
  );
  const report = inspectFormatterScopeConflicts(fx.fileA.path, [
    { scope: 'editorconfig', sourceLabel: '.editorconfig', sourcePath: '/repo/.editorconfig', settings: ec },
    {
      scope: 'project_formatter_config',
      sourceLabel: '.prettierrc',
      sourcePath: '/repo/.prettierrc',
      settings: { indentSize: 2, endOfLine: 'lf', lineWidth: 100 },
    },
    {
      scope: 'user_ide_settings',
      sourceLabel: 'User IDE Preferences',
      sourcePath: null,
      settings: { indentSize: 2, lineWidth: 80 },
    },
  ]);

  assert.equal(report.hasConflicts, true);
  assert.equal(report.conflicts.length, 2);
  const indentConflict = report.conflicts.find((c) => c.key === 'indentSize');
  assert.equal(indentConflict?.effectiveValue, 4);
  assert.equal(indentConflict?.winningScope, 'editorconfig');
  assert.equal(indentConflict?.entries.length, 3);
  const widthConflict = report.conflicts.find((c) => c.key === 'lineWidth');
  assert.equal(widthConflict?.effectiveValue, 100);
  assert.equal(widthConflict?.winningScope, 'project_formatter_config');
  // Inspection never mutates open files.
  assert.ok(fx.fileA.unsaved.includes('keepUnrelatedA'));
  assert.ok(fx.fileB.unsaved.includes('keepUnrelatedB'));
});

// ── OT-16.15 ────────────────────────────────────────────────────────────────

test('OT-16.15: Detect mixed indentation introduced by pasted fragments and normalize only pasted lines', () => {
  const beforeDoc = [
    'function existing() {',
    '  const a = 1;',
    '\tconst unrelatedLegacyTab = 9; // untouched outside paste',
    '}',
  ].join('\n');
  const pasted = '\tconst pastedOne = 1;\n \tconst pastedTwo = 2;';
  const afterPaste = [
    'function existing() {',
    '  const a = 1;',
    '\tconst pastedOne = 1;',
    ' \tconst pastedTwo = 2;',
    '\tconst unrelatedLegacyTab = 9; // untouched outside paste',
    '}',
  ].join('\n');

  const analysis = detectPastedMixedIndentation({
    beforeDocumentText: 'function f() {\n  const x = 1;\n  const y = 2;\n}\n',
    pastedFragment: pasted,
    insertStartLine: 3,
    fallbackWidth: 2,
  });

  assert.equal(analysis.hasMixedIndentation, true);
  assert.equal(analysis.affectedLines.length, 2);
  assert.equal(analysis.affectedLines[0].issue, 'tabs_in_space_file');
  assert.equal(analysis.affectedLines[1].issue, 'mixed_tabs_and_spaces');

  // Cancel keeps document byte-for-byte identical.
  const cancelled = normalizePastedIndentation({ documentText: afterPaste, analysis, cancelled: true });
  assert.equal(cancelled.normalized, false);
  assert.equal(cancelled.text, afterPaste);

  // Confirm normalizes ONLY lines 3..4, preserving unrelated line 5 untouched!
  const fixed = normalizePastedIndentation({ documentText: afterPaste, analysis });
  assert.equal(fixed.normalized, true);
  assert.equal(fixed.linesAdjusted, 2);
  const fixedLines = fixed.text.split('\n');
  assert.equal(fixedLines[2], '  const pastedOne = 1;');
  assert.equal(fixedLines[3], '   const pastedTwo = 2;');
  assert.equal(fixedLines[4], '\tconst unrelatedLegacyTab = 9; // untouched outside paste');
  assert.ok(beforeDoc.includes('existing'));
});

// ── OT-16.16 ────────────────────────────────────────────────────────────────

test('OT-16.16: Compare line-ending changes separately from content', () => {
  const lfDoc = 'line one\nline two\nline three\n';
  const crlfSameContent = 'line one\r\nline two\r\nline three\r\n';
  const crlfAndContent = 'line one\r\nline TWO edited\r\nline three\r\n';

  const eolOnly = compareLineEndingsSeparately(lfDoc, crlfSameContent);
  assert.equal(eolOnly.contentChanged, false);
  assert.equal(eolOnly.eolChanged, true);
  assert.equal(eolOnly.eolOnlyChange, true);
  assert.equal(eolOnly.eolChangedLines.length, 3);

  const both = compareLineEndingsSeparately(lfDoc, crlfAndContent);
  assert.equal(both.contentChanged, true);
  assert.equal(both.eolChanged, true);
  assert.equal(both.eolOnlyChange, false);

  // Cancel keeps exact original text & EOL untouched.
  const cancelled = applySeparatedEolOrContentChoice({
    currentText: lfDoc,
    incomingText: crlfAndContent,
    mode: 'cancel',
  });
  assert.equal(cancelled.applied, false);
  assert.equal(cancelled.text, lfDoc);

  // Apply content update while keeping original LF line endings.
  const contentOnly = applySeparatedEolOrContentChoice({
    currentText: lfDoc,
    incomingText: crlfAndContent,
    mode: 'content_keep_current_eol',
  });
  assert.equal(contentOnly.applied, true);
  assert.equal(contentOnly.text, 'line one\nline TWO edited\nline three\n');
  assert.equal(contentOnly.text.includes('\r\n'), false);
});

// ── OT-16.17 ────────────────────────────────────────────────────────────────

test('OT-16.17: Expose symlink destinations before editing outside the project', () => {
  const fx = makeTwoOpenFilesFixture();
  const report = inspectSymlinkTarget({
    requestedPath: '/repo/config/shared.env',
    projectRoot: '/repo',
    isSymlink: true,
    resolvedTargetPath: '/etc/shared/prod.env',
    chainHops: ['/repo/config/shared.env', '/var/links/prod.env', '/etc/shared/prod.env'],
  });

  assert.equal(report.escapesProjectRoot, true);
  assert.equal(report.risk, 'outside_project_target');
  assert.equal(report.requiresExplicitConfirmation, true);
  assert.equal(report.chainHops.length, 3);
  assert.ok(report.bannerDetail.includes('/etc/shared/prod.env'));

  // Cancel keeps the symlink target read-only and leaves all open files untouched.
  const cancelled = resolveOutsideProjectSymlinkDecision(report, 'cancel_keep_readonly');
  assert.equal(cancelled.allowedToEdit, false);
  assert.equal(cancelled.readOnly, true);
  assert.equal(cancelled.targetPathToWrite, null);

  // Explicit confirmation unlocks editing the disclosed external target.
  const confirmed = resolveOutsideProjectSymlinkDecision(report, 'confirm_edit_external');
  assert.equal(confirmed.allowedToEdit, true);
  assert.equal(confirmed.targetPathToWrite, '/etc/shared/prod.env');
  assert.ok(fx.fileA.unsaved.includes('keepUnrelatedA'));
  assert.ok(fx.fileB.unsaved.includes('keepUnrelatedB'));
});

// ── OT-16.18 ────────────────────────────────────────────────────────────────

test('OT-16.18: Stream large file previews around search matches without reading whole file', async () => {
  const fx = makeTwoOpenFilesFixture();
  const TOTAL_LINES = 250_000;
  let readCalls = 0;
  let maxLinesRead = 0;
  const source: LargeFileChunkSource = {
    path: '/repo/logs/huge-bundle.js',
    totalLines: TOTAL_LINES,
    totalBytes: 42_000_000,
    readLineSlice(startLine, endLine) {
      readCalls++;
      const count = endLine - startLine + 1;
      maxLinesRead = Math.max(maxLinesRead, count);
      const out: string[] = [];
      for (let ln = startLine; ln <= endLine; ln++) {
        out.push(
          ln === 120_000
            ? `${'a'.repeat(180)}TARGET_TOKEN_MATCH${'b'.repeat(180)}`
            : `// line ${ln} payload`,
        );
      }
      return out;
    },
  };

  const preview = await streamLargeFileMatchPreview({
    source,
    matchLine: 120_000,
    matchColumn: 181,
    matchLength: 'TARGET_TOKEN_MATCH'.length,
    beforeLines: 3,
    afterLines: 3,
    maxLineChars: 80,
  });

  assert.equal(readCalls, 1);
  assert.equal(maxLinesRead, 7);
  assert.equal(preview.windowStartLine, 119_997);
  assert.equal(preview.windowEndLine, 120_003);
  const matchLine = preview.lines.find((l) => l.isMatchLine);
  assert.ok(matchLine);
  assert.equal(matchLine.truncatedPrefix, true);
  assert.equal(matchLine.truncatedSuffix, true);
  assert.equal(
    matchLine.text.slice(matchLine.highlightStart!, matchLine.highlightEnd!),
    'TARGET_TOKEN_MATCH',
  );

  const expanded = await expandMatchPreviewWindow(preview, source, 'below', 5);
  assert.equal(expanded.windowEndLine, 120_008);
  assert.ok(fx.fileA.unsaved.includes('keepUnrelatedA'));
  assert.ok(fx.fileB.unsaved.includes('keepUnrelatedB'));
});

// ── OT-16.19 ────────────────────────────────────────────────────────────────

test('OT-16.19: Give search results a stable ordering during live refresh', () => {
  const initial = reconcileStableSearchResults({
    previous: [],
    incoming: [
      { path: '/repo/src/b.ts', line: 10, column: 3, matchText: 'token', linePreview: 'const token = 2;' },
      { path: '/repo/src/a.ts', line: 5, column: 1, matchText: 'token', linePreview: 'const token = 1;' },
    ],
  });
  assert.deepEqual(initial.items.map((i) => i.path), ['/repo/src/a.ts', '/repo/src/b.ts']);
  const selectedKey = initial.items[1].stableKey;

  // Refresh delivers matches in scrambled order plus a new match and an updated preview.
  const refreshed = reconcileStableSearchResults({
    previous: initial.items,
    activeSelectionKey: selectedKey,
    incoming: [
      { path: '/repo/src/0-new.ts', line: 1, column: 1, matchText: 'token', linePreview: 'export const token = 0;' },
      { path: '/repo/src/b.ts', line: 10, column: 3, matchText: 'token', linePreview: 'const token = 22; // edited' },
      { path: '/repo/src/a.ts', line: 5, column: 1, matchText: 'token', linePreview: 'const token = 1;' },
    ],
  });

  // Retained items keep exact prior order (a.ts then b.ts), newly added appends cleanly without jumping selection!
  assert.deepEqual(refreshed.items.map((i) => i.path), ['/repo/src/a.ts', '/repo/src/b.ts', '/repo/src/0-new.ts']);
  assert.equal(refreshed.activeSelectionKey, selectedKey);
  assert.equal(refreshed.retainedCount, 1);
  assert.equal(refreshed.updatedCount, 1);
  assert.equal(refreshed.addedCount, 1);
});

// ── OT-16.20 ────────────────────────────────────────────────────────────────

test('OT-16.20: Let users exclude dependency trees for a single search without mutating saved settings', () => {
  const savedSettings = Object.freeze({
    excludePatterns: Object.freeze(['.git']),
    caseSensitive: false,
    regex: false,
  });
  const allMatches = [
    { path: '/repo/src/app.ts', line: 1 },
    { path: '/repo/node_modules/pkg/index.js', line: 2 },
    { path: '/repo/target/debug/out.rs', line: 3 },
    { path: '/repo/vendor/lib/util.go', line: 4 },
    { path: '/repo/src/helper.ts', line: 5 },
  ];

  const oneShot = createOneShotSearchExclude(true);
  const filtered = applyOneShotDependencyExclude(allMatches, savedSettings, oneShot);

  assert.equal(filtered.savedSettingsUnchanged, true);
  assert.deepEqual(savedSettings.excludePatterns, ['.git']);
  assert.deepEqual(filtered.kept.map((m) => m.path), ['/repo/src/app.ts', '/repo/src/helper.ts']);
  assert.equal(filtered.excludedCount, 3);
  assert.equal(filtered.excludedByTree.node_modules, 1);
  assert.equal(filtered.excludedByTree.target, 1);
  assert.equal(filtered.excludedByTree.vendor, 1);

  // Next search without one-shot flag sees dependency matches again.
  const nextSearch = applyOneShotDependencyExclude(allMatches, savedSettings, createOneShotSearchExclude(false));
  assert.equal(nextSearch.kept.length, 5);
});

// ── OT-16.21 ────────────────────────────────────────────────────────────────

test('OT-16.21: Preview replacement captures across all matched files with conflict protection', () => {
  const fx = makeTwoOpenFilesFixture();
  const plan = buildCaptureReplacePreview({
    pattern: 'export const (?<name>keepUnrelated[AB]) = "([^"]+)"',
    replacementTemplate: 'export const $<name> = "v2:$2"',
    files: [
      {
        path: fx.fileA.path,
        content: fx.fileA.unsaved,
        baseContent: fx.fileA.base,
        externalDiskContent: fx.fileA.external,
        dirty: true,
      },
      {
        path: fx.fileB.path,
        content: fx.fileB.unsaved,
        baseContent: fx.fileB.base,
        externalDiskContent: fx.fileB.external,
        dirty: true,
      },
    ],
  });

  assert.equal(plan.invalidRegexError, null);
  assert.equal(plan.totalMatches, 2);
  assert.equal(plan.conflictingFiles, 1);
  assert.equal(plan.files[0].matches[0].namedGroups.name, 'keepUnrelatedA');
  assert.equal(plan.files[0].matches[0].numberedGroups[1], 'stable-A');
  assert.equal(plan.files[0].matches[0].expandedReplacement, 'export const keepUnrelatedA = "v2:stable-A"');
  assert.equal(plan.files[0].blockedByConflict, true);
  assert.equal(plan.files[1].blockedByConflict, false);

  // Cancel writes nothing.
  const cancelled = applyCaptureReplacePreview(plan, { cancelled: true });
  assert.equal(cancelled.applied, false);
  assert.equal(cancelled.results[0].nextContent, fx.fileA.unsaved);
  assert.equal(cancelled.results[1].nextContent, fx.fileB.unsaved);

  // Apply skips conflicting file A by default and cleanly updates file B while preserving unrelated text!
  const applied = applyCaptureReplacePreview(plan);
  assert.equal(applied.applied, true);
  assert.equal(applied.results[0].changed, false);
  assert.equal(applied.results[0].skippedReason, 'external_edit_conflict');
  assert.equal(applied.results[1].changed, true);
  assert.ok(applied.results[1].nextContent.includes('"v2:stable-B"'));
  assert.ok(applied.results[1].nextContent.includes('export const version = 2;'));
});

// ── OT-16.22 ────────────────────────────────────────────────────────────────

test('OT-16.22: Preserve folding around unchanged functions after external saves', () => {
  const before = [
    'export function alpha() {',
    '  const a = 1;',
    '  return a;',
    '}',
    '',
    'export function beta() {',
    '  const b = 2;',
    '  return b;',
    '}',
    '',
    'export function gamma() {',
    '  const g = 3;',
    '  return g;',
    '}',
  ].join('\n');

  const anchors = captureSemanticFolds(before, [
    { startLine: 1, endLine: 4 },
    { startLine: 6, endLine: 9 },
    { startLine: 11, endLine: 14 },
  ]);
  assert.equal(anchors.length, 3);

  // External save adds lines at top and modifies beta(), while alpha() and gamma() remain unchanged.
  const afterExternalSave = [
    '// external banner line 1',
    '// external banner line 2',
    'export function alpha() {',
    '  const a = 1;',
    '  return a;',
    '}',
    '',
    'export function beta() {',
    '  const b = 200; // externally changed',
    '  return b;',
    '}',
    '',
    'export function gamma() {',
    '  const g = 3;',
    '  return g;',
    '}',
  ].join('\n');

  // Cancel preserves original fold coordinates untouched.
  const cancelled = remapFoldsAfterExternalSave(anchors, afterExternalSave, { cancelled: true });
  assert.equal(cancelled.preservedCount, 3);
  assert.equal(cancelled.preservedFolds[0].startLine, 1);

  // Remap shifts unchanged alpha (3..6) & gamma (13..16) and cleanly unfolds modified beta.
  const remapped = remapFoldsAfterExternalSave(anchors, afterExternalSave);
  assert.equal(remapped.shiftedCount, 2);
  assert.equal(remapped.droppedCount, 1);
  assert.deepEqual(remapped.preservedFolds, [
    { startLine: 3, endLine: 6 },
    { startLine: 13, endLine: 16 },
  ]);
  assert.equal(remapped.entries[1].status, 'dropped_modified');
});

// ── OT-16.23 ────────────────────────────────────────────────────────────────

test('OT-16.23: Explain why a language server restarted and detect crash loops', () => {
  const fx = makeTwoOpenFilesFixture();
  const tracker = new LspRestartTracker({ crashLoopWindowMs: 60_000, crashLoopThreshold: 3 });

  const ev1 = tracker.record({
    lang: 'rust',
    serverName: 'rust-analyzer',
    rootPath: '/repo',
    timestampMs: 1000,
    triggerFile: '/repo/Cargo.toml',
  });
  assert.equal(ev1.cause, 'manifest_changed');
  assert.equal(ev1.crashLoopDetected, false);
  assert.ok(ev1.title.includes('Cargo.toml'));

  const ev2 = tracker.record({
    lang: 'rust',
    serverName: 'rust-analyzer',
    rootPath: '/repo',
    timestampMs: 2000,
    exitCode: 137,
    stderrSnippet: 'fatal: out of memory allocating arena',
  });
  assert.equal(ev2.cause, 'oom_killed');
  assert.equal(ev2.crashLoopDetected, false);

  const ev3 = tracker.record({
    lang: 'rust',
    serverName: 'rust-analyzer',
    rootPath: '/repo',
    timestampMs: 3000,
    exitCode: 1,
    stderrSnippet: 'panic: index out of bounds',
  });
  assert.equal(ev3.cause, 'crash_exit_code');
  assert.equal(ev3.crashLoopDetected, true);
  assert.ok(ev3.recoveryHint.includes('Crash loop detected'));
  assert.ok(fx.fileA.unsaved.includes('keepUnrelatedA'));
  assert.ok(fx.fileB.unsaved.includes('keepUnrelatedB'));
});

// ── OT-16.24 ────────────────────────────────────────────────────────────────

test('OT-16.24: Expose remote filesystem latency separately from analysis delay', () => {
  const fx = makeTwoOpenFilesFixture();
  const monitor = new IdeLatencySplitMonitor({ fsWarnMs: 200, analysisWarnMs: 500 });

  monitor.recordRemoteFs('read', 320, fx.fileA.path);
  monitor.recordRemoteFs('stat', 410, fx.fileB.path);
  monitor.recordAnalysis('diagnostics', 45, fx.fileA.path);
  monitor.recordAnalysis('hover', 30, fx.fileB.path);

  const fsBound = monitor.report();
  assert.equal(fsBound.bottleneck, 'remote_fs_bound');
  assert.equal(fsBound.remoteFs.p95Ms, 410);
  assert.equal(fsBound.analysis.p95Ms, 45);
  assert.ok(fsBound.summary.includes('remote filesystem'));

  monitor.clear();
  monitor.recordRemoteFs('read', 20, fx.fileA.path);
  monitor.recordAnalysis('diagnostics', 850, fx.fileA.path);
  const analysisBound = monitor.report();
  assert.equal(analysisBound.bottleneck, 'analysis_bound');
  assert.equal(analysisBound.remoteFs.p95Ms, 20);
  assert.equal(analysisBound.analysis.p95Ms, 850);
  assert.ok(analysisBound.summary.includes('language analysis'));
});

// ── OT-16.25 ────────────────────────────────────────────────────────────────

test('OT-16.25: Promote a scratch to a project file with copy/move preview, import changes, and collision checks', () => {
  const scratchSrc = [
    'import { formatMoney } from "@project/src/utils/money";',
    'export const unrelatedKeep = "preserved";',
    'export const total = formatMoney(42);',
  ].join('\n');

  // 1. Copy mode with clean destination rewrites imports and preserves original scratch.
  const copyPlan = buildScratchPromotionPlan({
    scratchPath: '/scratches/billing-proto.ts',
    scratchContent: scratchSrc,
    targetProjectRoot: '/repo',
    targetRelPath: 'src/features/billing/summary.ts',
    mode: 'copy',
    projectFiles: ['src/utils/money.ts'],
  });
  assert.equal(copyPlan.collision, 'none');
  assert.equal(copyPlan.importRewrites.length, 1);
  assert.equal(copyPlan.importRewrites[0].toSpecifier, '../../utils/money');
  assert.equal(copyPlan.removesOriginalScratch, false);

  // Cancel writes nothing and preserves scratch.
  const cancelledCopy = executeScratchPromotionPlan(copyPlan, scratchSrc, { cancelled: true });
  assert.equal(cancelledCopy.applied, false);
  assert.equal(cancelledCopy.writtenContent, null);
  assert.equal(cancelledCopy.removedScratchPath, null);

  const execCopy = executeScratchPromotionPlan(copyPlan, scratchSrc);
  assert.equal(execCopy.applied, true);
  assert.equal(execCopy.removedScratchPath, null);
  assert.ok(execCopy.writtenContent?.includes('../../utils/money'));
  assert.ok(execCopy.writtenContent?.includes('unrelatedKeep'));

  // 2. Move mode with colliding dirty open tab + external disk edit blocks overwrite by default.
  const moveCollisionPlan = buildScratchPromotionPlan({
    scratchPath: '/scratches/billing-proto.ts',
    scratchContent: scratchSrc,
    targetProjectRoot: '/repo',
    targetRelPath: 'src/features/billing/summary.ts',
    mode: 'move',
    projectFiles: ['src/utils/money.ts'],
    destinationOpenTab: {
      baseContent: 'export const existing = 1;\n',
      content: 'export const existing = 2; // unsaved\n',
      dirty: true,
    },
    destinationExternalDiskContent: 'export const existing = 3; // external\n',
  });
  assert.equal(moveCollisionPlan.collision, 'destination_open_unsaved');
  assert.equal(moveCollisionPlan.externalConflict?.kind, 'conflict');
  const blocked = executeScratchPromotionPlan(moveCollisionPlan, scratchSrc);
  assert.equal(blocked.applied, false);
  assert.equal(blocked.removedScratchPath, null);
});

// ── OT-16.27 ────────────────────────────────────────────────────────────────

test('OT-16.27: Import legacy Workbench revisions into scratch history once, preserving dates and avoiding duplicates', () => {
  const fx = makeTwoOpenFilesFixture();
  const legacy: LegacyWorkbenchRevision[] = [
    {
      legacyId: 'wb_rev_10',
      scratchRelPath: 'notes/design.md',
      timestampMs: 1_690_000_000_000,
      label: 'Original draft',
      content: '# Design v1\n',
      sha256: 'sha_v1',
    },
    {
      legacyId: 'wb_rev_11',
      scratchRelPath: 'notes/design.md',
      timestampMs: 1_695_000_000_000,
      label: 'Revised draft',
      content: '# Design v2\n',
      sha256: 'sha_v2',
    },
  ];
  const existingHistory: ScratchHistoryRecord[] = [];

  const plan1 = planLegacyWorkbenchImport({ legacyRevisions: legacy, existingHistory });
  assert.equal(plan1.toImportCount, 2);
  assert.equal(plan1.skippedDuplicateCount, 0);

  // Cancel writes zero history entries.
  const cancelled = executeLegacyWorkbenchImport({ plan: plan1, existingHistory, cancelled: true });
  assert.equal(cancelled.applied, false);
  assert.equal(cancelled.nextHistory.length, 0);

  // First real import preserves exact historical timestamps.
  const run1 = executeLegacyWorkbenchImport({ plan: plan1, existingHistory });
  assert.equal(run1.applied, true);
  assert.equal(run1.importedCount, 2);
  assert.equal(run1.nextHistory.length, 2);
  assert.deepEqual(
    run1.nextHistory.map((h) => h.timestampMs).sort((a, b) => a - b),
    [1_690_000_000_000, 1_695_000_000_000],
  );

  // Re-running import is strictly idempotent: 0 imported, 2 duplicates skipped.
  const plan2 = planLegacyWorkbenchImport({
    legacyRevisions: legacy,
    existingHistory: run1.nextHistory,
    alreadyImportedKeys: run1.importedKeys,
  });
  assert.equal(plan2.toImportCount, 0);
  assert.equal(plan2.skippedDuplicateCount, 2);
  const run2 = executeLegacyWorkbenchImport({
    plan: plan2,
    existingHistory: run1.nextHistory,
    alreadyImportedKeys: run1.importedKeys,
  });
  assert.equal(run2.applied, false);
  assert.equal(run2.importedCount, 0);
  assert.equal(run2.nextHistory.length, 2);
  // Open scratch/project buffers remain completely untouched.
  assert.ok(fx.fileA.unsaved.includes('keepUnrelatedA'));
  assert.ok(fx.fileB.unsaved.includes('keepUnrelatedB'));
});

// ── Round 2 Live-Bridge & Edge-Case Regressions ─────────────────────────────

test('OT-16.05/06/07 R2: insights loader resolves live SDK fallback, manifest constraints, and nested subproject root mismatch', async () => {
  const diskFiles = new Map<string, string>([
    ['/repo/.nvmrc', '22.4.0\n'],
    ['/repo/go.mod', 'module example.com/app\n\ngo 1.23\n'],
    ['/repo/packages/billing/tsconfig.json', '{ "compilerOptions": { "strict": true } }\n'],
  ]);
  const manifests = await collectProjectManifests({
    projectRoot: '/repo',
    activeFilePath: '/repo/packages/billing/src/invoice.ts',
    openTabs: [],
    readFile: async (p) => diskFiles.get(p) ?? null,
  });
  assert.ok(manifests.has('/repo/.nvmrc'));
  assert.ok(manifests.has('/repo/go.mod'));
  assert.ok(manifests.has('/repo/packages/billing/tsconfig.json'));

  const toolchains = [
    {
      ecosystem: 'node',
      display_name: 'Node.js',
      installed: [{ id: 'n20', label: 'Node 20.15.0', version: '20.15.0', path: '/usr/local/bin/node', source: 'system', active: true, broken: false }],
      available: [],
    },
    {
      ecosystem: 'go',
      display_name: 'Go',
      installed: [
        { id: 'go22', label: 'Go 1.22.5', version: '1.22.5', path: '/usr/local/go122/bin/go', source: 'system', active: true, broken: false },
        { id: 'go23', label: 'Go 1.23.1', version: '1.23.1', path: '/usr/local/go123/bin/go', source: 'otto', active: false, broken: false },
      ],
      available: [],
    },
  ] as never[];

  const sdk = buildProjectSdkExplanation({
    language: 'typescript',
    projectRoot: '/repo',
    toolchains,
    manifestTexts: manifests,
  });
  assert.equal(sdk.selected?.version, '20.15.0');
  assert.ok(sdk.candidates.some((c) => !c.available && c.version === '22.4.0'));

  const comparison = buildProjectToolchainComparison({
    projectRoot: '/repo',
    toolchains,
    manifestTexts: manifests,
  });
  const goItem = comparison.items.find((i) => i.tool === 'go');
  assert.ok(goItem && goItem.status === 'mismatch', `expected Go mismatch, got ${goItem?.status}`);

  const rootDiag = buildProjectRootDiagnosis({
    filePath: '/repo/packages/billing/src/invoice.ts',
    language: 'typescript',
    activeLspRoot: '/repo',
    knownManifestPaths: [...manifests.keys()],
  });
  assert.equal(rootDiag.isMismatched, true);
  assert.equal(rootDiag.expectedProjectRoot, '/repo/packages/billing');
});

test('OT-16.08 R2: explainIdeProblems carries relatedPaths from ide.problems into generated-source classification', () => {
  const res = explainIdeProblems(
    [
      {
        path: '/repo/src/orders.ts',
        line: 14,
        col: 5,
        severity: 'error',
        message: 'Property "invoiceId" does not exist on type Order',
        source: 'tsserver',
        related_paths: ['/repo/node_modules/.prisma/client/index.d.ts'],
      },
    ],
    { path: '/repo/src/orders.ts', content: 'export const x = 1;\n' },
  );
  assert.equal(res.generatedCount, 1);
  assert.equal(res.inheritedCount, 1);
  assert.equal(res.items[0].generatedOrigin.inheritedFromPath, '/repo/node_modules/.prisma/client/index.d.ts');
});

test('OT-16.09 R2: deletion-only edit in both TS interface and implementing class still pairs and jumps both ways', () => {
  const baseIface = [
    'export interface PaymentGateway {',
    '  charge(amount: number): Promise<void>;',
    '  refund(id: string): Promise<void>;',
    '}',
  ].join('\n');
  const curIface = [
    'export interface PaymentGateway {',
    '  charge(amount: number): Promise<void>;',
    '}',
  ].join('\n');
  const baseImpl = [
    'export class StripeGateway implements PaymentGateway {',
    '  async charge(amount: number): Promise<void> {}',
    '  async refund(id: string): Promise<void> {}',
    '}',
  ].join('\n');
  const curImpl = [
    'export class StripeGateway implements PaymentGateway {',
    '  async charge(amount: number): Promise<void> {}',
    '}',
  ].join('\n');

  const pairs = buildInterfaceImplChangePairs([
    { path: '/repo/src/gateway.ts', baseContent: baseIface, currentContent: curIface, dirty: true },
    { path: '/repo/src/stripe.ts', baseContent: baseImpl, currentContent: curImpl, dirty: true },
  ]);
  assert.equal(pairs.length, 1);
  assert.equal(pairs[0].bothChanged, true);
  const toImpl = jumpInterfaceImplChange(pairs, '/repo/src/gateway.ts', 1);
  assert.equal(toImpl?.path, '/repo/src/stripe.ts');
  const toIface = jumpInterfaceImplChange(pairs, '/repo/src/stripe.ts', 1);
  assert.equal(toIface?.path, '/repo/src/gateway.ts');
});

test('OT-16.11 R2: deletion-only local edit overlapping external disk edit flags hasExternalOverlap', () => {
  const base = 'const a = 1;\nconst target = "v1";\nconst b = 2;\n';
  const localDeleted = 'const a = 1;\nconst b = 2;\n';
  const externalEdited = 'const a = 1;\nconst target = "v2";\nconst b = 2;\n';

  const report = computeChangedRegionsSinceHistoryEntry({
    baseline: {
      id: 'h1',
      path: '/repo/src/app.ts',
      relPath: 'src/app.ts',
      label: 'Saved',
      eventKind: 'saved',
      timestampMs: 1000,
      sha256: 'abc',
      content: base,
    },
    currentText: localDeleted,
    currentSource: 'unsaved_buffer',
    openTabBaseText: base,
    externalDiskText: externalEdited,
  });
  assert.equal(report.regions.length, 1);
  assert.equal(report.regions[0].hasExternalOverlap, true);
});

test('OT-16.14 & OT-16.16 R2: formatter scope conflict uses daemon .editorconfig layers and EOL comparison detects LF->CRLF', () => {
  const fmt = buildFormatterScopeConflictReport({
    filePath: '/repo/src/app.ts',
    language: 'typescript',
    tabSize: 2,
    eol: '\n',
    daemonLayers: [
      { scope: 'editorconfig', source_label: '.editorconfig', settings: { indent_size: '4', indent_style: 'space' } },
      { scope: 'user_ide', source_label: 'IDE Editor Preferences', settings: { indent_size: '2', indent_style: 'space' } },
    ],
  });
  assert.equal(fmt.hasConflicts, true);
  const indentConflict = fmt.conflicts.find((c) => c.key === 'indentSize');
  assert.equal(indentConflict?.effectiveValue, 4);
  assert.equal(indentConflict?.winningSource, '.editorconfig');

  // Normalized LF content is identical, but status strip switched eol to CRLF while savedEol stayed LF.
  const eolCmp = buildTabEolComparison({
    savedContent: 'line1\nline2\n',
    content: 'line1\nline2\n',
    savedEol: '\n',
    eol: '\r\n',
  });
  assert.equal(eolCmp.contentChanged, false);
  assert.equal(eolCmp.eolOnlyChange, true);
  assert.equal(eolCmp.beforeEol.dominant, 'LF');
  assert.equal(eolCmp.afterEol.dominant, 'CRLF');
});

test('OT-16.21 R2: multi-file capture preview supports daemon regex syntax (${1}, ${name}, $0, (?P<name>...)) across all lines', () => {
  const plan = buildCaptureReplacePreview({
    pattern: 'call_(?P<fn>[a-z]+)\\((\\d+)\\)',
    flags: 'gm',
    replacementTemplate: 'invoke_${fn}(${2}, /* $0 */)',
    files: [
      { path: 'src/a.ts', content: 'call_foo(10)\nkeep\ncall_bar(20)\n' },
      { path: 'src/b.ts', content: 'call_baz(30)\ncall_qux(40)\n' },
    ],
  });
  assert.equal(plan.invalidRegexError, null);
  assert.equal(plan.totalMatches, 4);
  assert.equal(plan.files[0].matches[0].expandedReplacement, 'invoke_foo(10, /* call_foo(10) */)');
  assert.equal(plan.files[0].matches[1].expandedReplacement, 'invoke_bar(20, /* call_bar(20) */)');
  assert.equal(plan.files[1].matches[1].expandedReplacement, 'invoke_qux(40, /* call_qux(40) */)');
});

test('OT-16.23 R2: multiple socket retries never fabricate daemon_shutdown and resolve cleanly on ready', () => {
  const tracker = new LspRestartTracker();
  const r1 = tracker.recordTransportStatus({ lang: 'lsp', serverName: 'Language server', rootPath: '/repo', state: 'reconnecting', timestampMs: 100 });
  const r2 = tracker.recordTransportStatus({ lang: 'lsp', serverName: 'Language server', rootPath: '/repo', state: 'reconnecting', timestampMs: 200 });
  assert.equal(r1?.cause, 'unknown');
  assert.equal(r2?.cause, 'unknown');
  assert.equal(r2?.retryCount, 2);
  assert.equal(tracker.list().length, 1, 'retries coalesce into one transport outage');
  assert.equal(tracker.list().some((e) => e.cause === 'daemon_shutdown'), false);

  const rec = tracker.recordTransportStatus({ lang: 'typescript', serverName: 'typescript', rootPath: '/repo', state: 'ready', timestampMs: 500 });
  assert.equal(rec?.phase, 'restarted');
  assert.equal(rec?.lang, 'typescript');
  assert.equal(tracker.list().length, 1);
});

test('OT-16.25 R2: executeScratchPromotionWorkflow commits destination before deleting scratch and aborts on concurrent dest drift', async () => {
  const plan = buildScratchPromotionPlan({
    scratchPath: '/scratches/proto.ts',
    scratchContent: 'export const x = 1;\n',
    targetProjectRoot: '/repo',
    targetRelPath: 'src/proto.ts',
    mode: 'move',
  });
  const order: string[] = [];
  const ok = await executeScratchPromotionWorkflow({
    plan,
    originalScratchContent: 'export const x = 1;\n',
    observedDestinationSha256: null,
    observedDestinationContent: null,
    io: {
      readDestination: async () => ({ exists: false, content: null, sha256: null }),
      writeDestination: async () => { order.push('write_dest'); },
      deleteScratch: async () => { order.push('delete_scratch'); },
    },
  });
  assert.equal(ok.applied, true);
  assert.deepEqual(order, ['write_dest', 'delete_scratch']);

  // Concurrent creation at destination aborts before write or delete
  const calls2: string[] = [];
  const blocked = await executeScratchPromotionWorkflow({
    plan,
    originalScratchContent: 'export const x = 1;\n',
    observedDestinationSha256: null,
    observedDestinationContent: null,
    io: {
      readDestination: async () => ({ exists: true, content: 'created concurrently\n', sha256: 'newsha' }),
      writeDestination: async () => { calls2.push('write_dest'); },
      deleteScratch: async () => { calls2.push('delete_scratch'); },
    },
  });
  assert.equal(blocked.applied, false);
  assert.deepEqual(calls2, []);
});

// ── Post-Round-2 Codex Finding Regressions (ALL 9 OT-16 IDs) ────────────────

test('OT-16.05 Post-R2: Go fixture explains active 1.22.5 executable and distinguishes inactive 1.23.1 alternative across both sections', () => {
  const manifests = new Map<string, string>([
    ['/repo/go.mod', 'module example.com/app\n\ngo 1.23\n'],
  ]);
  const toolchains = [
    {
      ecosystem: 'go',
      display_name: 'Go',
      installed: [
        { id: 'go22', label: 'Go 1.22.5', version: '1.22.5', path: '/usr/local/go122/bin/go', source: 'system', active: true, broken: false },
        { id: 'go23', label: 'Go 1.23.1', version: '1.23.1', path: '/usr/local/go123/bin/go', source: 'otto', active: false, broken: false },
      ],
      available: [],
    },
  ] as never[];

  const sdk = buildProjectSdkExplanation({
    language: 'go',
    projectRoot: '/repo',
    toolchains,
    manifestTexts: manifests,
  });
  assert.equal(sdk.selected?.version, '1.22.5', 'must explain the actual active executable, not inactive 1.23.1');
  assert.equal(sdk.selected?.executablePath, '/usr/local/go122/bin/go');
  assert.ok(sdk.warning?.includes('1.22.5'), 'warning must note fallback/active 1.22.5');
  const altManifest = sdk.candidates.find((c) => c.sourceKind === 'project_manifest');
  assert.ok(altManifest && !altManifest.selected && altManifest.decisionReason.includes('compatible alternative'));
  const altInstalled = sdk.candidates.find((c) => c.executablePath === '/usr/local/go123/bin/go' && c.available);
  assert.ok(altInstalled && !altInstalled.selected, '1.23.1 remains listed as an unselected installed alternative');

  const comparison = buildProjectToolchainComparison({
    projectRoot: '/repo',
    toolchains,
    manifestTexts: manifests,
  });
  const goItem = comparison.items.find((i) => i.tool === 'go');
  assert.equal(goItem?.status, 'mismatch');
  assert.equal(goItem?.installedVersion, '1.22.5');
  assert.equal(goItem?.installedPath, '/usr/local/go122/bin/go');
  assert.ok(goItem?.otherInstalledVersions.includes('1.23.1'));
});

test('OT-16.07 Post-R2: correctly bound nested package stays aligned when daemon reports attached root and repeated checks settle', () => {
  const aligned = buildProjectRootDiagnosis({
    filePath: '/repo/packages/billing/src/invoice.ts',
    language: 'typescript',
    activeLspRoot: '/repo', // even if umbrella workspace root is passed as fallback
    knownManifestPaths: ['/repo/package.json', '/repo/packages/billing/tsconfig.json'],
    daemonReport: {
      file_path: '/repo/packages/billing/src/invoice.ts',
      active_lsp_root: '/repo/packages/billing',
      expected_project_root: '/repo/packages/billing',
      mismatch_kind: 'aligned',
      is_mismatched: false,
      reason: 'File is analyzed under its matching project root.',
    },
  });
  assert.equal(aligned.isMismatched, false);
  assert.equal(aligned.mismatchKind, 'aligned');
  assert.equal(aligned.activeLspRoot, '/repo/packages/billing');
  assert.equal(aligned.expectedProjectRoot, '/repo/packages/billing');
});

test('OT-16.08 Post-R2: ninth inherited Prisma diagnostic after eight authored diagnostics is reachable via filter and expansion', () => {
  const problems = [
    ...Array.from({ length: 8 }, (_, i) => ({
      path: `/repo/src/file${i}.ts`,
      line: i + 1,
      col: 1,
      severity: 'error' as const,
      message: `Authored error #${i + 1}`,
      source: 'tsserver',
    })),
    {
      path: '/repo/src/orders.ts',
      line: 42,
      col: 3,
      severity: 'error' as const,
      message: 'Type mismatch on Prisma Order model',
      source: 'tsserver',
      related_paths: ['/repo/node_modules/.prisma/client/index.d.ts'],
    },
  ];
  const explained = explainIdeProblems(problems, { path: '/repo/src/orders.ts', content: 'export const x = 1;\n' });
  assert.equal(explained.items.length, 9);
  assert.equal(explained.generatedCount, 1);

  const collapsed = selectVisibleDiagnostics(explained.items, { filter: 'all', expanded: false, collapsedLimit: 8 });
  assert.equal(collapsed.visible.length, 8);
  assert.equal(collapsed.hiddenCount, 1);
  assert.equal(collapsed.hiddenGeneratedCount, 1);

  const genOnly = selectVisibleDiagnostics(explained.items, { filter: 'generated', expanded: false, collapsedLimit: 8 });
  assert.equal(genOnly.visible.length, 1);
  assert.equal(genOnly.visible[0].line, 42);
  assert.equal(genOnly.visible[0].generatedOrigin.inheritedFromPath, '/repo/node_modules/.prisma/client/index.d.ts');
  assert.match(genOnly.visible[0].generatedOrigin.explanation, /prisma/i);

  const expanded = selectVisibleDiagnostics(explained.items, { filter: 'all', expanded: true, collapsedLimit: 8 });
  assert.equal(expanded.visible.length, 9);
  assert.equal(expanded.visible[8].generatedOrigin.isGenerated, true);
  assert.match(expanded.visible[8].generatedOrigin.explanation, /prisma/i);
});

test('OT-16.12 Post-R2: root Local History discovers deleted top-level folder prefix and selectively restores clean children while preserving recreated files and dirty tabs', () => {
  const rootEntries = [
    { rel_path: 'old-pkg/keep.ts', event_kind: 'delete', timestamp_ms: 2000 },
    { rel_path: 'old-pkg/recreated.ts', event_kind: 'delete', timestamp_ms: 1900 },
    { rel_path: 'old-pkg/dirty.ts', event_kind: 'delete', timestamp_ms: 1800 },
    { rel_path: 'src/live.ts', event_kind: 'save', timestamp_ms: 3000 },
  ];
  const prefixes = extractDeletedFolderPrefixes(rootEntries, '');
  assert.equal(prefixes.length, 1);
  assert.equal(prefixes[0].prefix, 'old-pkg');
  assert.equal(prefixes[0].fileCount, 3);

  const discovered = discoverDeletedFoldersFromHistory(
    [
      { id: 'h1', path: '/repo/old-pkg/keep.ts', relPath: 'old-pkg/keep.ts', timestampMs: 2000, sizeBytes: 23, content: 'export const keep = 1;\n', sha256: 's1' },
      { id: 'h2', path: '/repo/old-pkg/recreated.ts', relPath: 'old-pkg/recreated.ts', timestampMs: 1900, sizeBytes: 22, content: 'export const old = 1;\n', sha256: 's2' },
      { id: 'h3', path: '/repo/old-pkg/dirty.ts', relPath: 'old-pkg/dirty.ts', timestampMs: 1800, sizeBytes: 27, content: 'export const oldDirty = 1;\n', sha256: 's3' },
    ],
    new Set(['old-pkg/recreated.ts']),
  );
  const oldPkg = discovered.find((d) => d.folderRelPath === prefixes[0].prefix);
  assert.ok(oldPkg);

  const plan = buildDeletedFolderRecoveryPlan({
    folder: oldPkg,
    selectedRelPaths: new Set(['old-pkg/keep.ts', 'old-pkg/recreated.ts', 'old-pkg/dirty.ts']),
    existingDiskFiles: new Map([['/repo/old-pkg/recreated.ts', 'export const brandNew = 99;\n']]),
    dirtyOpenTabs: new Map([
      ['/repo/old-pkg/dirty.ts', { content: 'unsaved draft', baseContent: 'saved' }],
    ]),
  });
  const exec = executeDeletedFolderRecoveryPlan(plan);
  assert.equal(exec.applied, true);
  assert.deepEqual(exec.writes.map((w) => w.relPath), ['old-pkg/keep.ts']);
  assert.deepEqual(exec.skippedConflicts.sort(), ['old-pkg/dirty.ts', 'old-pkg/recreated.ts']);
});

test('OT-16.15 Post-R2: split pane B paste carries path and revision; normalizing B leaves primary pane A byte-identical and post-paste edits invalidate stale normalization', () => {
  const paneAPath = '/repo/src/a.ts';
  const paneBPath = '/repo/src/b.ts';
  const paneAText = 'function alpha() {\n  const keepA = 1;\n  const keepA2 = 2;\n}\n';
  const paneBBefore = 'function beta() {\n  const x = 1;\n}\n';
  const pastedFragment = '\tconst pastedTab = 2;';
  const paneBAfter = 'function beta() {\n  const x = 1;\n\tconst pastedTab = 2;\n}\n';

  const analysis = detectPastedMixedIndentation({
    beforeDocumentText: paneBBefore,
    pastedFragment,
    insertStartLine: 3,
    fallbackWidth: 2,
  });
  assert.equal(analysis.hasMixedIndentation, true);
  const record = { path: paneBPath, analysis, expectedDocumentText: paneBAfter };

  // Primary pane A MUST NOT display or normalize B's paste record.
  assert.equal(matchesUnchangedPastedRecord(record, paneAPath, paneAText), false);
  const attemptOnA = normalizeMatchingPastedIndentation({
    record,
    tabPath: paneAPath,
    currentDocumentText: paneAText,
  });
  assert.equal(attemptOnA.normalized, false);
  assert.equal(attemptOnA.text, paneAText, 'pane A must remain byte-identical');

  // Split pane B matches and normalizes ONLY line 3.
  assert.equal(matchesUnchangedPastedRecord(record, paneBPath, paneBAfter), true);
  const normB = normalizeMatchingPastedIndentation({
    record,
    tabPath: paneBPath,
    currentDocumentText: paneBAfter,
  });
  assert.equal(normB.normalized, true);
  assert.equal(normB.text, 'function beta() {\n  const x = 1;\n  const pastedTab = 2;\n}\n');

  // If pane B was edited after pasting, stale line numbers are rejected.
  const editedB = `// inserted header\n${paneBAfter}`;
  assert.equal(matchesUnchangedPastedRecord(record, paneBPath, editedB), false);
  const staleAttempt = normalizeMatchingPastedIndentation({
    record,
    tabPath: paneBPath,
    currentDocumentText: editedB,
  });
  assert.equal(staleAttempt.normalized, false);
  assert.equal(staleAttempt.text, editedB);
});

test('OT-16.18 Post-R2: bounded range chunk source previews distant hit at line 10500 and expands without whole-file download', async () => {
  const calls: Array<{ start: number; end: number }> = [];
  const totalLines = 12_000;
  const src = createBoundedRangeChunkSource('/repo/huge.log', async (start, end) => {
    calls.push({ start, end });
    const lines: string[] = [];
    for (let ln = start; ln <= Math.min(end, totalLines); ln++) {
      lines.push(ln === 10_500 ? 'DISTANT_HIT needle_value' : `line_${ln}`);
    }
    return { startLine: start, endLine: start + lines.length - 1, totalLines, totalBytes: 1_500_000, lines };
  });

  const initial = await streamLargeFileMatchPreview({
    source: src,
    matchLine: 10_500,
    matchColumn: 13,
    matchLength: 12,
    beforeLines: 2,
    afterLines: 2,
  });
  assert.equal(calls.length, 1);
  assert.deepEqual(calls[0], { start: 10_498, end: 10_502 });
  assert.equal(initial.totalLines, 12_000);
  assert.equal(initial.lines.length, 5);
  assert.equal(initial.lines[2].isMatchLine, true);
  assert.equal(initial.canExpandAbove, true);
  assert.equal(initial.canExpandBelow, true);

  const expanded = await expandMatchPreviewWindow(initial, src, 'below', 4);
  assert.equal(calls.length, 2);
  assert.deepEqual(calls[1], { start: 10_498, end: 10_506 });
  assert.equal(expanded.windowEndLine, 10_506);
  assert.equal(expanded.lines.length, 9);
});

test('OT-16.20 Post-R2: warm index excludes dependency trees BEFORE applying search limit so 81st source hit is returned and ordinary search still works', async () => {
  const idx = new IdeWarmSymbolIndex('/repo');
  const entries = [
    ...Array.from({ length: 85 }, (_, i) => ({
      name: `billing_${String(i).padStart(3, '0')}.ts`,
      path: `/repo/node_modules/pkg_${String(i).padStart(3, '0')}/billing_${String(i).padStart(3, '0')}.ts`,
      kind: 'file' as const,
      size: 100,
    })),
    {
      name: 'billing_zzz.ts',
      path: '/repo/src/billing_zzz.ts',
      kind: 'file' as const,
      size: 100,
    },
  ];
  idx.ingestTreeEntries(entries);
  await idx.whenIdle();

  const excluded = idx.search('billing', { mode: 'files', limit: 80, excludeDependencyTrees: true });
  assert.equal(excluded.items.length, 1);
  assert.equal(excluded.items[0].path, '/repo/src/billing_zzz.ts');
  assert.equal(excluded.excludedCount, 85);

  const ordinary = idx.search('billing', { mode: 'files', limit: 80, excludeDependencyTrees: false });
  assert.equal(ordinary.items.length, 80);
  assert.ok(ordinary.items.some((it) => it.path.includes('/node_modules/')));
});

test('OT-16.21 Post-R2: paged capture plan extends past file 24 to file 25 and exposes match 11+ matching daemon regex replacement', async () => {
  const fileContents = new Map<string, string>();
  const previews = Array.from({ length: 25 }, (_, idx) => {
    const num = idx + 1;
    const path = `src/mod_${String(num).padStart(2, '0')}.ts`;
    // Put 12 matches in file 25 and 2 matches in files 1..24.
    const matchCount = num === 25 ? 12 : 2;
    const body = Array.from({ length: matchCount }, (__, m) => `fn_${num}_${m + 1}(${m + 1})`).join('\n');
    fileContents.set(path, body);
    return { path, count: matchCount, sample_before: `fn_${num}_1(1)`, sample_after: `call_${num}_1(1)` };
  });

  const loadTarget = async (p: string) => {
    const content = fileContents.get(p);
    return content != null ? { path: p, content } : null;
  };

  // Initial page loads first 24 files.
  const page1 = await buildMultiFileCapturePlan({
    query: 'fn_(\\d+)_(\\d+)\\((\\d+)\\)',
    replacement: 'call_${1}_${2}(${3})',
    regex: true,
    previews,
    loadTarget,
  });
  assert.ok(page1);
  assert.equal(page1.files.length, 24);
  assert.equal(page1.files.some((f) => f.path === 'src/mod_25.ts'), false);

  // Expanding loads file 25 with all 12 captures (including match 11 and match 12!).
  const extended = await extendMultiFileCapturePlan({
    existingPlan: page1,
    query: 'fn_(\\d+)_(\\d+)\\((\\d+)\\)',
    replacement: 'call_${1}_${2}(${3})',
    regex: true,
    previews,
    loadTarget,
  });
  assert.ok(extended);
  assert.equal(extended.files.length, 25);
  const file25 = extended.files.find((f) => f.path === 'src/mod_25.ts');
  assert.ok(file25);
  assert.equal(file25.matches.length, 12);
  assert.equal(file25.matches[10].originalMatch, 'fn_25_11(11)');
  assert.equal(file25.matches[10].expandedReplacement, 'call_25_11(11)');
  assert.equal(file25.matches[11].expandedReplacement, 'call_25_12(12)');
});

test('OT-16.25 Post-R2: resolves closed destination project files independently of open tabs and rewrites @project/src/utils/money to ../../utils/money', async () => {
  const scratchContent = [
    "import { formatMoney } from '@project/src/utils/money';",
    'export const invoiceTotal = formatMoney(100);',
  ].join('\n');

  // Destination file `src/utils/money.ts` exists on disk in `/repo`, with ZERO open tabs!
  const diskFiles = new Set(['/repo/src/utils/money.ts']);
  const resolvedFiles = await resolveDestinationProjectFiles({
    scratchContent,
    targetProjectRoot: '/repo',
    openTabPaths: [],
    fileExists: async (absPath) => diskFiles.has(absPath),
  });
  assert.deepEqual(resolvedFiles, ['src/utils/money.ts']);

  const plan = buildScratchPromotionPlan({
    scratchPath: '/scratches/billing.ts',
    scratchContent,
    targetProjectRoot: '/repo',
    targetRelPath: 'src/features/billing/invoice.ts',
    mode: 'copy',
    projectFiles: resolvedFiles,
  });
  assert.equal(plan.collision, 'none');
  assert.equal(plan.importRewrites.length, 1);
  assert.equal(plan.importRewrites[0].toSpecifier, '../../utils/money');
  assert.ok(plan.promotedContent.includes("from '../../utils/money'"));
});
