// Unit tests for OT-03.03: 3-way line/hunk provenance classification and
// selective undo separating agent edits from concurrent human edits interleaved
// inside the same hunk.
import { describe, it } from 'node:test';
import assert from 'node:assert/strict';
import { componentFunctions } from './componentFunctions.ts';
import {
  analyzeAgentUndo,
  applyCleanAgentUndo,
  applyResolvedUndo,
  buildResultingHunkPreview,
  reconstructAgentText,
} from '../src/modules/threads/agentUndoSeparator.ts';

describe('OT-03.03: interleaved human and agent edits inside ONE hunk', () => {
  const baseText = [
    'export function calc(a: number, b: number) {',
    '  const x = a + 1;',
    '  const y = b + 2;',
    '  const z = x + y;',
    '  return z;',
    '}',
    '',
  ].join('\n');

  // Agent changed lines 2, 3, 4 (left line 5 untouched).
  const agentPatch = [
    '@@ -1,6 +1,6 @@',
    ' export function calc(a: number, b: number) {',
    '-  const x = a + 1;',
    '-  const y = b + 2;',
    '-  const z = x + y;',
    '+  const x = a + 10;',
    '+  const y = b + 20;',
    '+  const z = x * y;',
    '   return z;',
    ' }',
  ].join('\n');

  // Human concurrently edited:
  // - line 3 (ALSO edited by agent: 2 -> 20 -> 25) => ambiguous_conflict!
  // - line 5 (untouched by agent: return z; -> return z + 1;) => clean_human!
  // Lines 2 and 4 were left as the agent wrote them => clean_agent!
  const currentText = [
    'export function calc(a: number, b: number) {',
    '  const x = a + 10;',
    '  const y = b + 25;',
    '  const z = x * y;',
    '  return z + 1;',
    '}',
    '',
  ].join('\n');

  it('classifies clean_agent, clean_human, and ambiguous_conflict inside a single hunk', () => {
    const plan = analyzeAgentUndo({
      filePath: 'src/calc.ts',
      baseText,
      currentText,
      agentEdits: [{ filePath: 'src/calc.ts', patch: agentPatch, timeMs: 100 }],
    });

    assert.equal(plan.partialReconstruction, false);
    assert.equal(plan.hunks.length, 1);
    assert.equal(plan.counts.interleavedHunks, 1);
    assert.equal(plan.counts.cleanAgentBlocks, 2);
    assert.equal(plan.counts.cleanHumanBlocks, 1);
    assert.equal(plan.counts.ambiguousBlocks, 1);

    const cleanAgent = plan.segments.filter((s) => s.provenance === 'clean_agent');
    assert.deepEqual(cleanAgent.map((s) => s.currentLines), [['  const x = a + 10;'], ['  const z = x * y;']]);
    assert.deepEqual(cleanAgent.map((s) => s.baseLines), [['  const x = a + 1;'], ['  const z = x + y;']]);

    const cleanHuman = plan.segments.filter((s) => s.provenance === 'clean_human');
    assert.deepEqual(cleanHuman.map((s) => s.currentLines), [['  return z + 1;']]);

    const conflicts = plan.segments.filter((s) => s.provenance === 'ambiguous_conflict');
    assert.equal(conflicts.length, 1);
    assert.deepEqual(conflicts[0].baseLines, ['  const y = b + 2;']);
    assert.deepEqual(conflicts[0].agentLines, ['  const y = b + 20;']);
    assert.deepEqual(conflicts[0].currentLines, ['  const y = b + 25;']);
  });

  it('one-click clean undo reverts ONLY clean_agent lines, keeps human edits, and queues conflicts', () => {
    const plan = analyzeAgentUndo({
      filePath: 'src/calc.ts',
      baseText,
      currentText,
      agentEdits: [{ filePath: 'src/calc.ts', patch: agentPatch }],
    });

    const clean = applyCleanAgentUndo(plan);
    assert.equal(clean.revertedCleanBlocks, 2);
    assert.equal(clean.preservedHumanBlocks, 1);
    assert.equal(clean.pendingConflictIds.length, 1);

    // Lines 2 & 4 reverted to base; line 3 (conflict) NOT silently overwritten; line 5 (human) preserved!
    assert.equal(
      clean.text,
      [
        'export function calc(a: number, b: number) {',
        '  const x = a + 1;',
        '  const y = b + 25;',
        '  const z = x + y;',
        '  return z + 1;',
        '}',
        '',
      ].join('\n'),
    );
  });

  it('applies explicit conflict resolutions (keep_human, revert_to_base, keep_agent, custom)', () => {
    const plan = analyzeAgentUndo({
      filePath: 'src/calc.ts',
      baseText,
      currentText,
      agentEdits: [{ filePath: 'src/calc.ts', patch: agentPatch }],
    });
    const conflictId = plan.segments.find((s) => s.provenance === 'ambiguous_conflict')!.id;

    const keepHuman = applyResolvedUndo(plan, { [conflictId]: { kind: 'keep_human' } });
    assert.equal(keepHuman.unresolvedConflictIds.length, 0);
    assert.match(keepHuman.text, /const x = a \+ 1;\n  const y = b \+ 25;\n  const z = x \+ y;\n  return z \+ 1;/);

    const revertBase = applyResolvedUndo(plan, { [conflictId]: { kind: 'revert_to_base' } });
    assert.match(revertBase.text, /const x = a \+ 1;\n  const y = b \+ 2;\n  const z = x \+ y;\n  return z \+ 1;/);

    const keepAgent = applyResolvedUndo(plan, { [conflictId]: { kind: 'keep_agent' } });
    assert.match(keepAgent.text, /const x = a \+ 1;\n  const y = b \+ 20;\n  const z = x \+ y;\n  return z \+ 1;/);

    const custom = applyResolvedUndo(plan, {
      [conflictId]: { kind: 'custom', customText: '  const y = b + 99; // merged' },
    });
    assert.match(custom.text, /const x = a \+ 1;\n  const y = b \+ 99; \/\/ merged\n  const z = x \+ y;\n  return z \+ 1;/);

    // Live resulting preview mirrors chosen resolution.
    const preview = buildResultingHunkPreview(plan.hunks[0], {
      [conflictId]: { kind: 'custom', customText: '  const y = b + 99; // merged' },
    });
    assert.ok(preview.some((ln) => ln.kind === 'resolved' && ln.text === '  const y = b + 99; // merged'));
    assert.ok(preview.some((ln) => ln.kind === 'kept_human' && ln.text === '  return z + 1;'));
    assert.ok(preview.some((ln) => ln.kind === 'reverted' && ln.text === '  const x = a + 1;'));
  });
});

describe('OT-03.03: insertions, deletions, asymmetric rewrites, and EOL safety', () => {
  it('separates untouched agent-inserted lines from human-edited lines inside an agent insertion', () => {
    const baseText = 'const a = 1;\nconst b = 2;\n';
    const agentText = 'const a = 1;\n// agent helper 1\nconst mid = a + b;\n// agent helper 2\nconst b = 2;\n';
    const currentText = 'const a = 1;\n// agent helper 1\nconst mid = a * b + 1;\n// agent helper 2\nconst b = 2;\n';

    const plan = analyzeAgentUndo({ filePath: 'src/ins.ts', baseText, agentText, currentText });
    assert.equal(plan.counts.cleanAgentBlocks, 2);
    assert.equal(plan.counts.ambiguousBlocks, 1);

    const clean = applyCleanAgentUndo(plan);
    assert.equal(clean.text, 'const a = 1;\nconst mid = a * b + 1;\nconst b = 2;\n');
  });

  it('flags an agent deletion boundary where the human inserted new lines as ambiguous_conflict', () => {
    const baseText = 'alpha\nbeta\ngamma\n';
    const agentText = 'alpha\ngamma\n';
    const currentText = 'alpha\nhuman-replacement\ngamma\n';

    const plan = analyzeAgentUndo({ filePath: 'src/del.ts', baseText, agentText, currentText });
    assert.equal(plan.counts.ambiguousBlocks, 1);
    const conflict = plan.segments.find((s) => s.provenance === 'ambiguous_conflict')!;
    assert.deepEqual(conflict.baseLines, ['beta']);
    assert.deepEqual(conflict.agentLines, []);
    assert.deepEqual(conflict.currentLines, ['human-replacement']);

    // Clean undo must NOT overwrite the human's replacement at the deletion boundary.
    const clean = applyCleanAgentUndo(plan);
    assert.equal(clean.text, currentText);
  });

  it('restores a clean agent deletion when human only edited elsewhere in the file', () => {
    const baseText = 'line1\ndeleted-by-agent\nline3\nline4\nline5\nline6\nline7\n';
    const agentText = 'line1\nline3\nline4\nline5\nline6\nline7\n';
    const currentText = 'line1\nline3\nline4\nline5\nline6\nhuman-line7\n';

    const plan = analyzeAgentUndo({ filePath: 'src/clean-del.ts', baseText, agentText, currentText });
    assert.equal(plan.counts.cleanAgentBlocks, 1);
    assert.equal(plan.counts.cleanHumanBlocks, 1);
    assert.equal(plan.counts.ambiguousBlocks, 0);

    const clean = applyCleanAgentUndo(plan);
    assert.equal(clean.text, 'line1\ndeleted-by-agent\nline3\nline4\nline5\nline6\nhuman-line7\n');
  });

  it('keeps an asymmetric multi-line agent rewrite coupled as ambiguous when human edited inside it', () => {
    const baseText = 'start\noldOne();\nend\n';
    const agentText = 'start\nstepA();\nstepB();\nstepC();\nend\n';
    const currentText = 'start\nstepA();\nstepB_human();\nstepC();\nend\n';

    const plan = analyzeAgentUndo({ filePath: 'src/asym.ts', baseText, agentText, currentText });
    assert.equal(plan.counts.ambiguousBlocks, 1);
    assert.equal(plan.counts.cleanAgentBlocks, 0);
    // Clean undo leaves the coupled asymmetric rewrite untouched rather than tearing it apart.
    assert.equal(applyCleanAgentUndo(plan).text, currentText);
  });

  it('reconstructs agent state from oldStr/newStr edits and preserves CRLF line endings', () => {
    const baseText = 'a = 1\r\nb = 2\r\nc = 3\r\n';
    const rec = reconstructAgentText(baseText, [
      { filePath: 'win.txt', oldStr: 'a = 1', newStr: 'a = 100', timeMs: 1 },
    ]);
    assert.equal(rec.partialReconstruction, false);

    const currentText = 'a = 100\r\nb = 2\r\nc = 300\r\n';
    const plan = analyzeAgentUndo({
      filePath: 'win.txt',
      baseText,
      currentText,
      agentEdits: [{ filePath: 'win.txt', oldStr: 'a = 1', newStr: 'a = 100', timeMs: 1 }],
    });
    assert.equal(plan.eol, '\r\n');
    const clean = applyCleanAgentUndo(plan);
    assert.equal(clean.text, 'a = 1\r\nb = 2\r\nc = 300\r\n');
  });
});

describe('OT-03.03 Round 2 regressions: duplicate-match ambiguity & selected clean-only undo', () => {
  it('marks duplicate base matches unresolved when a location-free oldStr/newStr edit matches multiple lines', () => {
    // Exact Codex reproduction:
    // Base: [old, mid, old]; human changed occurrence 1 first, then agent changed occurrence 2
    // via a location-free replacement `old -> new`; current is [new, mid, new].
    const baseText = 'old\nmid\nold\n';
    const currentText = 'new\nmid\nnew\n';
    const agentEdits = [{ filePath: 'dup.txt', oldStr: 'old', newStr: 'new', timeMs: 1 }];

    const rec = reconstructAgentText(baseText, agentEdits);
    assert.equal(rec.partialReconstruction, true);
    assert.equal(rec.ambiguousRanges.length, 2);
    assert.equal(rec.agentText, baseText, 'must not arbitrarily mutate the first match');

    const plan = analyzeAgentUndo({ filePath: 'dup.txt', baseText, currentText, agentEdits });
    assert.equal(plan.counts.cleanAgentBlocks, 0, 'neither duplicate occurrence may be labeled clean_agent');
    assert.equal(plan.counts.ambiguousBlocks, 2, 'both duplicate occurrences must require explicit choice');

    // Clean-only undo must preserve BOTH lines untouched!
    const clean = applyCleanAgentUndo(plan);
    assert.equal(clean.revertedCleanBlocks, 0);
    assert.equal(clean.pendingConflictIds.length, 2);
    assert.equal(clean.text, currentText);
  });

  it('uses selected clean IDs consistently for preview, clean-only undo, and disabled state when none selected', async () => {
    const baseText = 'alpha\nx\nomega\n';
    const agentText = 'alpha1\nx\nomega1\n';
    const currentText = 'alpha1\nx\nomega1\n';

    const plan = analyzeAgentUndo({ filePath: 'two.txt', baseText, agentText, currentText });
    const cleanSegs = plan.segments.filter((s) => s.provenance === 'clean_agent');
    assert.equal(cleanSegs.length, 2);

    // 1. Exclude ONLY the first clean block -> preview and clean-only write both revert ONLY the second.
    const onlySecond = new Set([cleanSegs[1].id]);
    const partialClean = applyCleanAgentUndo(plan, { revertCleanIds: onlySecond });
    assert.equal(partialClean.revertedCleanBlocks, 1);
    assert.equal(partialClean.text, 'alpha1\nx\nomega\n');
    const partialResolved = applyResolvedUndo(plan, {}, { revertCleanIds: onlySecond });
    assert.equal(partialResolved.text, partialClean.text);

    // 2. Exclude BOTH clean blocks -> clean-only undo reverts nothing and modal disables/no-ops.
    const noneSelected = new Set<string>();
    const emptyClean = applyCleanAgentUndo(plan, { revertCleanIds: noneSelected });
    assert.equal(emptyClean.revertedCleanBlocks, 0);
    assert.equal(emptyClean.text, currentText);

    // Verify AgentUndoModal.runCleanUndo honors cleanIdsToRevert and writes only selected blocks.
    const written: string[] = [];
    const modalNone = componentFunctions(
      new URL('../src/modules/threads/AgentUndoModal.svelte', import.meta.url),
      ['runCleanUndo'],
      {
        plan,
        cleanIdsToRevert: noneSelected,
        canUndoCleanOnly: false,
        applyCleanAgentUndo,
        plural: (n: number, w: string) => `${n} ${w}${n === 1 ? '' : 's'}`,
        writeResult: async (nextText: string) => { written.push(nextText); },
      },
    );
    await modalNone.runCleanUndo();
    assert.equal(written.length, 0, 'unchecking all clean blocks must not write anything');

    const modalOne = componentFunctions(
      new URL('../src/modules/threads/AgentUndoModal.svelte', import.meta.url),
      ['runCleanUndo'],
      {
        plan,
        cleanIdsToRevert: onlySecond,
        canUndoCleanOnly: true,
        applyCleanAgentUndo,
        plural: (n: number, w: string) => `${n} ${w}${n === 1 ? '' : 's'}`,
        writeResult: async (nextText: string) => { written.push(nextText); },
      },
    );
    await modalOne.runCleanUndo();
    assert.deepEqual(written, ['alpha1\nx\nomega\n'], 'modal clean-only undo must revert only selected clean blocks');
  });
});
