import assert from 'node:assert/strict';
import { test } from 'node:test';
import { loadSource } from './sourceHarness.ts';
import { componentFunctions } from './componentFunctions.ts';
import { buildScratchPromotionPlan, executeScratchPromotionWorkflow } from '../src/modules/ide/shell/ideScratchesPromotion.ts';

const bridge = loadSource(new URL('../src/modules/ide/store/ideBufferInsightsBridge.ts', import.meta.url), {}, {}, { relative: true });
const link = { projectRoot: '/repo', requestedPath: '/repo/link', returnedPath: '/repo2/file', baseReadOnly: false };

test('only the disclosed writable symlink target can be unlocked', () => {
  const opened = bridge.evaluateOpenedSymlink(link);
  assert.equal(opened.readOnly, true);
  const tab = { symlinkDisclosure: opened.disclosure, readOnly: true };
  bridge.applySymlinkDisclosureChoice('/repo', tab, 'allow_edit');
  assert.equal(tab.readOnly, false);
  const previousDisclosure = tab.symlinkDisclosure;
  assert.equal(bridge.evaluateOpenedSymlink({ ...link, previousDisclosure }).readOnly, false);
  assert.equal(bridge.evaluateOpenedSymlink({ ...link, previousDisclosure, returnedPath: '/elsewhere/file' }).readOnly, true);
  const locked = bridge.evaluateOpenedSymlink({ ...link, previousDisclosure, baseReadOnly: true });
  tab.symlinkDisclosure = locked.disclosure;
  bridge.applySymlinkDisclosureChoice('/repo', tab, 'allow_edit');
  assert.equal(tab.readOnly, true);
  assert.equal(tab.symlinkDisclosure.allowedByUser, false);
});

test('attached roots are allowed but empty roots and traversal never imply permission', () => {
  const read = (returnedPath: string, additionalWorkspaceRoots: string[] = []) =>
    bridge.evaluateOpenedSymlink({ ...link, returnedPath, additionalWorkspaceRoots });
  assert.equal(read('/repo2/file', ['/repo2']).readOnly, false);
  assert.equal(read('/repo2/file', ['']).readOnly, true);
  assert.equal(read('/repo/../elsewhere/file').readOnly, true);
  assert.equal(read('').readOnly, true);
});

test('folder recovery checks full paths, unsaved buffers, pending recovery and missing blobs', () => {
  const tab = { path: '/repo/src/a.ts', savedContent: 'disk', crashRecovery: false };
  let content = 'typing';
  const fns = componentFunctions(new URL('../src/modules/ide/history/IdeDeletedFolderRecoveryPanel.svelte', import.meta.url), ['recoveryStatus'], {
    root: '/repo', folderRelPrefix: 'src', canonicalRootKey: (p: string) => p,
    ide: { tabs: [tab], getBuffer: () => content },
  });
  const item = { path: tab.path, rel_path: 'src/a.ts', status: 'clean_restore' };
  assert.equal(fns.recoveryStatus(item), 'unsaved_tab');
  content = 'disk';
  assert.equal(fns.recoveryStatus(item), 'clean_restore');
  tab.crashRecovery = true;
  assert.equal(fns.recoveryStatus(item), 'unsaved_tab');
  assert.equal(fns.recoveryStatus({ ...item, status: 'missing_blob' }), 'missing_blob');
  assert.equal(fns.recoveryStatus({ ...item, path: '/repo2/src/a.ts' }), 'outside_folder');
  assert.equal(fns.recoveryStatus({ ...item, path: '/repo/src/../x', rel_path: 'src/../x' }), 'outside_folder');
});

test('scratch move never deletes its source on traversal, a dirty target or concurrent creation', async () => {
  const input = {
    mode: 'move' as const, scratchPath: '/scratch/source.ts', scratchContent: 'mine',
    targetProjectRoot: '/repo', targetRelPath: 'src/file.ts',
  };
  const plans = [
    buildScratchPromotionPlan({ ...input, targetRelPath: '../escape.ts' }),
    buildScratchPromotionPlan({ ...input, targetRelPath: '/elsewhere/file.ts' }),
    buildScratchPromotionPlan({ ...input, destinationOpenTab: { content: 'edit', baseContent: 'disk', dirty: true } }),
    buildScratchPromotionPlan(input),
  ];
  for (const plan of plans) {
    const result = await executeScratchPromotionWorkflow({
      plan, originalScratchContent: 'mine', allowOverwriteExisting: true,
      io: {
        readDestination: async () => ({ exists: true, content: 'new' }),
        writeDestination: async () => assert.fail('must not overwrite'),
        deleteScratch: async () => assert.fail('must keep the scratch'),
      },
    });
    assert.equal(result.applied, false);
    assert.equal(result.preservedScratchContent, 'mine');
  }
});
