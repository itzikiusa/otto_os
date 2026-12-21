import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  analyzeCheckpoint,
  buildCheckpointComparison,
  checkpoints,
  contested,
  restoreText,
  restoreTextAt,
} from '../src/modules/agents/agentCheckpoint.ts';
import { loadSource } from './sourceHarness.ts';
import { renderSvelteComponent } from './svelteRenderHarness.ts';

const path = 'src/version.ts';
const header = '--- a/' + path + '\n+++ b/' + path + '\n';
const patch = '@@ -2,3 +2,4 @@\n before\n-old\n+new\n+added\n after\n@@ -6 +7 @@\n-other\n+unchanged\n';
const text = 'head\nbefore\nnew\nadded\nafter\nuser\nunchanged\n';

test('checkpoint undoes one recorded hunk, keeping the other and user edits byte for byte', () => {
  const chunks = checkpoints(header + patch, path);
  assert.equal(chunks.length, 2);
  assert.equal(restoreText(text, chunks[0]), 'head\nbefore\nold\nafter\nuser\nunchanged\n');
  assert.equal(restoreText(text.trimEnd(), chunks[1]), 'head\nbefore\nnew\nadded\nafter\nuser\nother');
  assert.equal(restoreText(text.replaceAll('\n', '\r\n'), chunks[0]), 'head\r\nbefore\r\nold\r\nafter\r\nuser\r\nunchanged\r\n');
});

test('checkpoint refuses changed context, shifted or repeated text, binary and mixed line endings', () => {
  const [hunk] = checkpoints(patch, path);
  for (const content of [text.replace('before', 'user'), text.replace('new', 'other'), 'new\n' + text,
    text + text, text + '\0', text + '\r\n', text + '\uFFFD']) assert.throws(() => restoreText(content, hunk));
});

test('checkpoint requires complete, ordered single-file edit records and matching headers', () => {
  for (const invalid of [header.replace('a/src', 'a/wrong') + patch, header + patch + header + patch,
    patch.slice(0, -11), patch.replace('+7', '+8'), patch + '\\ No newline at end of file\n',
    patch + '\nother output', '@@ -0,0 +1 @@\n+created', '@@ -1 +0,0 @@\n-old', '@@ -1 +1 @@\n same',
    '-old\n+new', '@@ -2,2 +2 @@\n-deleted\n same', '@@ -1 +1 @@\n-a\n+a']) {
    assert.deepEqual(checkpoints(invalid, path), []);
  }
});

test('checkpoint blocks a later overlapping or omitted edit and permits independent work', () => {
  const edit = { path, patch, time: 10 };
  const [chunk] = checkpoints(patch, path);
  const blocked = (other: { path: string; time: number; patch?: string }) =>
    contested(chunk, edit, [{ edits: [edit] }, { edits: [other] }]);
  assert.equal(blocked({ ...edit, time: 9 }), false);
  assert.equal(blocked({ ...edit, time: 10 }), true);
  assert.equal(blocked({ path, time: 11 }), true);
  assert.equal(blocked({ path, time: 12, patch: '@@ -8 +8 @@\n-a\n+b' }), false);
});

test('a later deletion covering the selected lines cannot transfer ownership to identical text', () => {
  const edit = { path, time: 10, patch: '@@ -4 +4 @@\n-before\n+after' };
  const [chunk] = checkpoints(edit.patch, path);
  const later = (patch: string) => contested(chunk, edit, [{ edits: [edit, { path, time: 11, patch }] }]);
  // Lines 2–4 were replaced. At line 4 an unrelated copy of "after"
  // could now appear, passing the current-content and uniqueness checks.
  assert.equal(later('@@ -2,3 +2 @@\n-a\n-b\n-after\n+c'), true);
  assert.equal(later('@@ -2,2 +2 @@\n-a\n-b\n+c'), true);
  assert.equal(later('@@ -2 +2 @@\n-a\n+b'), false);
  assert.equal(later('@@ -5,2 +5 @@\n-a\n-b\n+c'), false);
});

test('OT-05.29: moved edit is detected without silently relocating restoreText and requires explicit restoreTextAt', () => {
  const [chunk] = checkpoints(patch, path);
  const shifted = 'pad1\npad2\npad3\npad4\npad5\n' + text;

  // Automatic restoreText MUST still refuse a moved hunk (never silently relocate).
  assert.throws(() => restoreText(shifted, chunk));

  const diag = analyzeCheckpoint(shifted, chunk);
  assert.equal(diag.kind, 'moved');
  assert.equal(diag.recordedLine, 2);
  assert.equal(diag.candidate.line, 7);
  assert.equal(diag.candidate.delta, 5);
  assert.deepEqual(diag.candidate.contextBefore, ['pad5', 'head']);
  assert.deepEqual(diag.candidate.contextAfter, ['user', 'unchanged']);

  // Explicit restoreTextAt works ONLY at the confirmed moved line 7.
  assert.throws(() => restoreTextAt(shifted, chunk, 2));
  assert.throws(() => restoreTextAt(shifted, chunk, 8));
  assert.equal(restoreTextAt(shifted, chunk, 7), diag.proposedRestored);
  assert.equal(diag.proposedRestored, 'pad1\npad2\npad3\npad4\npad5\nhead\nbefore\nold\nafter\nuser\nunchanged\n');

  // Comparison payload exposes recorded before, recorded after, and focus line.
  const cmp = buildCheckpointComparison(chunk, shifted, diag);
  assert.equal(cmp.focusLine, 7);
  assert.equal(cmp.recordedBefore, 'before\nold\nafter');
  assert.equal(cmp.recordedAfter, 'before\nnew\nadded\nafter');
  assert.equal(cmp.leftText, diag.proposedRestored);
  assert.match(cmp.leftLabel, /moved line 2 → 7/);
});

test('OT-05.29: duplicate matches always require explicit manual choice even when one copy is at the recorded line', () => {
  const [chunk] = checkpoints(patch, path);
  const duplicated = text + 'sep\n' + text;

  assert.throws(() => restoreText(duplicated, chunk));

  const diag = analyzeCheckpoint(duplicated, chunk);
  assert.equal(diag.kind, 'duplicate');
  assert.equal(diag.atRecordedLine, true);
  assert.equal(diag.candidates.length, 2);
  assert.equal(diag.candidates[0].line, 2);
  assert.equal(diag.candidates[1].line, 10);

  // Without a manual choice, comparison shows BOTH recorded before and after (never guesses one).
  const unchosenCmp = buildCheckpointComparison(chunk, duplicated, diag, null);
  assert.match(unchosenCmp.leftText, /Recorded BEFORE/);
  assert.match(unchosenCmp.leftText, /Recorded AFTER/);
  assert.ok(unchosenCmp.leftText.includes('before\nold\nafter'));
  assert.ok(unchosenCmp.leftText.includes('before\nnew\nadded\nafter'));

  // Choosing the second occurrence explicitly restores ONLY the second copy.
  const secondRestored = restoreTextAt(duplicated, chunk, 10);
  assert.equal(secondRestored, text + 'sep\nhead\nbefore\nold\nafter\nuser\nunchanged\n');
  const chosenCmp = buildCheckpointComparison(chunk, duplicated, diag, 10);
  assert.equal(chosenCmp.focusLine, 10);
  assert.equal(chosenCmp.leftText, secondRestored);
});

test('OT-05.29: missing lines surface recorded before & after comparison cleanly', () => {
  const [chunk] = checkpoints(patch, path);
  const rewritten = 'completely\ndifferent\nfile\n';
  const diag = analyzeCheckpoint(rewritten, chunk);
  assert.equal(diag.kind, 'missing');
  assert.equal(diag.recordedLine, 2);
  const cmp = buildCheckpointComparison(chunk, rewritten, diag);
  assert.ok(cmp.leftText.includes(cmp.recordedBefore));
  assert.ok(cmp.leftText.includes(cmp.recordedAfter));
});

test('OT-05.29: unsaved IDE buffers stay inspectable for comparison and are never overwritten on restore', async () => {
  const [chunk] = checkpoints(patch, path);
  const shifted = 'pad1\npad2\n' + text;
  const sha = 'a'.repeat(64);
  const filePath = '/repo/' + path;
  const puts: any[] = [];
  const snapshots: any[] = [];
  const navigated: string[] = [];
  const dispatched: any[] = [];

  let dirtyTab = true;
  let draftObj: { savedContent: string; draftContent: string } | null = {
    savedContent: shifted,
    draftContent: shifted + '// unsaved user edit\n',
  };

  const checkpointCore = await import('../src/modules/agents/agentCheckpoint.ts');
  const filesMod = loadSource(
    new URL('../src/modules/agents/agentCheckpointFiles.ts', import.meta.url),
    {
      '../../lib/api/client': {
        ApiError: class ApiError extends Error { status = 500; },
        api: {
          get: async () => ({
            path: filePath,
            content: shifted,
            sha256: sha,
            size: new TextEncoder().encode(shifted).length,
            binary: false,
            read_only: false,
            truncated: false,
          }),
          post: async (_url: string, body: any) => {
            snapshots.push(body);
            return { entry: { id: `snap-${snapshots.length}`, sha256: body.content === shifted ? sha : 'b'.repeat(64), path: filePath } };
          },
          put: async (_url: string, body: any) => {
            puts.push(body);
            return { sha256: 'b'.repeat(64) };
          },
        },
      },
      '../../lib/components/cm-ide-drafts': {
        isSecretIdePath: () => false,
        readIdeUndoDraft: () => draftObj,
      },
      '../../lib/components/cm-ide-prefs': {
        readIdePreferences: () => ({ localHistoryEnabled: true, localHistoryRetentionDays: 14 }),
      },
      '../../lib/ideWorkspacePort.svelte': {
        ideWorkspacePort: {
          get current() {
            return { tabs: dirtyTab ? [{ path: filePath, dirty: true }] : [] };
          },
        },
      },
      '../../lib/router.svelte': {
        router: { module: 'ide', go: (route: string) => navigated.push(route) },
      },
      '../../lib/toast.svelte': {
        toasts: { push: () => 1 },
      },
      './agentCheckpoint': checkpointCore,
    },
    {
      TextEncoder,
      URLSearchParams,
      window: { dispatchEvent: (ev: any) => dispatched.push(ev) },
      document: { querySelector: () => ({}) },
      CustomEvent: class CustomEvent { type: string; detail: any; constructor(t: string, o?: any) { this.type = t; this.detail = o?.detail; } },
      requestAnimationFrame: (fn: () => void) => { fn(); return 1; },
    },
  );

  const selection = { workspace: 'w1', root: '/repo', path: filePath, chunk };

  // 1. Inspection succeeds even with unsaved IDE edits + moved hunk so guided comparison works.
  const insp = await filesMod.inspectCheckpointFile(selection);
  assert.equal(insp.diagnosis.kind, 'moved');
  assert.equal(insp.diagnosis.candidate.line, 4);
  assert.equal(insp.unsavedBuffer.unsaved, true);
  assert.equal(insp.unsavedBuffer.hasDirtyTab, true);
  assert.equal(insp.unsavedBuffer.draftContent, shifted + '// unsaved user edit\n');

  // 2. Attempting to write while an unsaved IDE buffer exists MUST refuse with 0 writes.
  await assert.rejects(
    () => filesMod.saveCheckpointAt(selection, insp.file, 4, insp.diagnosis.proposedRestored, 'test', () => {}),
    /unsaved IDE changes/i,
  );
  assert.equal(puts.length, 0);
  assert.equal(snapshots.length, 0);

  // 3. Opening IDE comparison navigates to the moved line and dispatches the compare modal event.
  filesMod.openCheckpointInIdeComparison({
    root: '/repo',
    path: filePath,
    chunk,
    currentContent: shifted,
    diagnosis: insp.diagnosis,
  });
  assert.equal(navigated.length, 1);
  assert.match(navigated[0], /^ide\?.*line=4/);
  assert.equal(dispatched.length, 1);
  assert.equal(dispatched[0].type, 'otto:ide-open-compare');
  assert.equal(dispatched[0].detail.mode, 'clipboard');
  assert.equal(dispatched[0].detail.path, filePath);
  assert.equal(dispatched[0].detail.clipboardText, insp.diagnosis.proposedRestored);

  // 4. Once unsaved buffer is saved/cleared, explicit saveCheckpointAt at line 4 writes cleanly with Local History snapshots.
  dirtyTab = false;
  draftObj = null;
  const receipt = await filesMod.saveCheckpointAt(selection, insp.file, 4, insp.diagnosis.proposedRestored, 'moved-restore', () => {});
  assert.equal(puts.length, 1);
  assert.equal(puts[0].content, insp.diagnosis.proposedRestored);
  assert.equal(puts[0].expected_sha256, sha);
  assert.equal(snapshots.length, 2);
  assert.equal(receipt.before, 'snap-1');
  assert.equal(receipt.after, 'snap-2');
});

test('OT-05.29 (R2): cold IDE mount delayed beyond 30 frames opens exactly one comparison with recorded text and current buffer, and timeout offers Retry', async () => {
  const [chunk] = checkpoints(patch, path);
  const shifted = 'pad1\npad2\n' + text;
  const unsavedCurrent = shifted + '// unsaved buffer line\n';
  const filePath = '/repo/' + path;
  const diag = analyzeCheckpoint(shifted, chunk);
  assert.equal(diag.kind, 'moved');

  const checkpointCore = await import('../src/modules/agents/agentCheckpoint.ts');
  const navigated: string[] = [];
  const dispatched: Array<{ type: string; detail: Record<string, unknown> }> = [];
  const pushedToasts: Array<{ level: string; title: string; body?: string; action?: { label: string; run: () => void } }> = [];
  let ideMounted = false;
  let dialogClosed = 0;

  let rafSeq = 0;
  const rafQueue = new Map<number, () => void>();
  const flushOneFrame = () => {
    const entries = [...rafQueue.entries()];
    rafQueue.clear();
    for (const [, fn] of entries) fn();
  };

  let timerSeq = 0;
  const timers = new Map<number, { fn: () => void; ms: number }>();
  const fakeSetTimeout = (fn: () => void, ms = 0) => {
    const id = ++timerSeq;
    timers.set(id, { fn, ms });
    return id;
  };
  const fakeClearTimeout = (id: number) => { timers.delete(id); };

  const observers: Array<{ cb: () => void; disconnected: boolean }> = [];
  class FakeMutationObserver {
    entry: { cb: () => void; disconnected: boolean };
    constructor(cb: () => void) {
      this.entry = { cb, disconnected: false };
      observers.push(this.entry);
    }
    observe() {}
    disconnect() { this.entry.disconnected = true; }
  }

  const filesMod = loadSource(
    new URL('../src/modules/agents/agentCheckpointFiles.ts', import.meta.url),
    {
      '../../lib/api/client': { ApiError: class ApiError extends Error {}, api: {} },
      '../../lib/components/cm-ide-drafts': { isSecretIdePath: () => false, readIdeUndoDraft: () => null },
      '../../lib/components/cm-ide-prefs': { readIdePreferences: () => ({ localHistoryEnabled: true, localHistoryRetentionDays: 14 }) },
      '../../lib/ideWorkspacePort.svelte': { ideWorkspacePort: { current: { tabs: [] } } },
      '../../lib/router.svelte': { router: { module: 'ide', go: (r: string) => navigated.push(r) } },
      '../../lib/toast.svelte': {
        toasts: {
          push: (level: string, title: string, body?: string, _ttl?: number, opts?: { action?: { label: string; run: () => void } }) => {
            pushedToasts.push({ level, title, body, action: opts?.action });
            return pushedToasts.length;
          },
        },
      },
      './agentCheckpoint': checkpointCore,
    },
    {
      TextEncoder,
      URLSearchParams,
      MutationObserver: FakeMutationObserver,
      setTimeout: fakeSetTimeout,
      clearTimeout: fakeClearTimeout,
      requestAnimationFrame: (fn: () => void) => {
        const id = ++rafSeq;
        rafQueue.set(id, fn);
        return id;
      },
      cancelAnimationFrame: (id: number) => { rafQueue.delete(id); },
      window: { dispatchEvent: (ev: { type: string; detail: Record<string, unknown> }) => dispatched.push(ev) },
      document: {
        body: {},
        querySelector: (sel: string) => (sel === '[data-testid="ide-page"]' && ideMounted ? {} : null),
      },
      CustomEvent: class CustomEvent {
        type: string;
        detail: Record<string, unknown>;
        constructor(t: string, o?: { detail?: Record<string, unknown> }) {
          this.type = t;
          this.detail = o?.detail ?? {};
        }
      },
    },
  );

  // 1. Start Compare on a cold IDE before mount; source dialog closes immediately.
  filesMod.openCheckpointInIdeComparison({
    root: '/repo',
    path: filePath,
    chunk,
    currentContent: unsavedCurrent,
    diagnosis: diag,
    onAfterNavigate: () => { dialogClosed++; },
  });
  assert.equal(dialogClosed, 1);
  assert.equal(navigated.length, 1);

  // 2. Delay IDE chunk mount for 45 frames (well beyond the old 30-frame cap).
  for (let frame = 0; frame < 45; frame++) flushOneFrame();
  assert.equal(dispatched.length, 0, 'must wait while IDE has not mounted yet');
  assert.equal(pushedToasts.length, 0, 'no premature failure before timeout');

  // 3. IDE finally mounts on frame 46; notify MutationObserver twice and flush frames.
  ideMounted = true;
  for (const o of observers) if (!o.disconnected) o.cb();
  for (const o of observers) if (!o.disconnected) o.cb();
  flushOneFrame();
  flushOneFrame();

  // Exactly ONE comparison opens with the recorded text against the file's current buffer.
  assert.equal(dispatched.length, 1, 'delayed cold mount must open exactly one comparison');
  assert.equal(dispatched[0].type, 'otto:ide-open-compare');
  assert.equal(dispatched[0].detail.mode, 'clipboard');
  assert.equal(dispatched[0].detail.path, filePath);
  assert.equal(dispatched[0].detail.clipboardText, diag.proposedRestored);
  assert.match(String(dispatched[0].detail.leftLabel), /Recorded before/);

  // 4. Failure / timeout case: IDE never mounts before timeout -> visible Retry toast action recovers.
  ideMounted = false;
  let timedOut = 0;
  filesMod.openCheckpointInIdeComparison({
    root: '/repo',
    path: filePath,
    chunk,
    currentContent: unsavedCurrent,
    diagnosis: diag,
    timeoutMs: 500,
    onTimeout: () => { timedOut++; },
  });
  // Fire the timeout timer without mounting IDE.
  for (const [id, entry] of [...timers]) {
    timers.delete(id);
    entry.fn();
  }
  assert.equal(timedOut, 1);
  assert.equal(pushedToasts.length, 1);
  assert.equal(pushedToasts[0].level, 'warn');
  assert.equal(pushedToasts[0].action?.label, 'Retry compare');

  // User clicks Retry compare once IDE is mounted -> delivers exactly one more comparison.
  ideMounted = true;
  pushedToasts[0].action!.run();
  flushOneFrame();
  flushOneFrame();
  assert.equal(dispatched.length, 2, 'retry action opens the comparison once IDE mounts');
});

test('OT-05.29 (R2-fix): dirty edit inside moved hunk keeps recorded before, recorded after, and live dirty buffer visible in rendered IDE comparison after delayed mount without mutating tab', async () => {
  const filePath = 'src/movedDirty.ts';
  const [chunk] = checkpoints(`--- a/${filePath}\n+++ b/${filePath}\n@@ -1 +1 @@\n-original\n+agent\n`, filePath);
  const diskContent = 'preface\nagent\n';
  const liveDirtyTab = { path: filePath, dirty: true, content: 'preface\nmy typing\n', savedContent: diskContent };

  const diag = analyzeCheckpoint(diskContent, chunk);
  assert.equal(diag.kind, 'moved');
  assert.equal(diag.candidate.line, 2);

  let rafSeq = 0;
  const rafQueue = new Map<number, () => void>();
  let ideMounted = false;
  const dispatched: Array<{ type: string; detail: Record<string, unknown> }> = [];
  const checkpointCore = await import('../src/modules/agents/agentCheckpoint.ts');

  const filesMod = loadSource(
    new URL('../src/modules/agents/agentCheckpointFiles.ts', import.meta.url),
    {
      '../../lib/api/client': { api: { get: async () => { throw new Error('unexpected'); }, post: async () => { throw new Error('unexpected'); } }, ApiError: Error },
      '../../lib/components/cm-ide-drafts': {
        readIdeUndoDraft: () => ({ savedContent: liveDirtyTab.savedContent, draftContent: liveDirtyTab.content }),
        isSecretIdePath: () => false,
      },
      '../../lib/components/cm-ide-prefs': { readIdePreferences: () => ({ localHistoryEnabled: true, localHistoryRetentionDays: 14 }) },
      '../../lib/ideWorkspacePort.svelte': { ideWorkspacePort: { current: { tabs: [liveDirtyTab] } } },
      '../../lib/router.svelte': { router: { module: 'ide', go: () => {} } },
      '../../lib/toast.svelte': { toasts: { push: () => {} } },
      './agentCheckpoint': checkpointCore,
    },
    {
      TextEncoder,
      URLSearchParams,
      setTimeout,
      clearTimeout,
      requestAnimationFrame: (fn: () => void) => {
        const id = ++rafSeq;
        rafQueue.set(id, fn);
        return id;
      },
      cancelAnimationFrame: (id: number) => { rafQueue.delete(id); },
      window: { dispatchEvent: (ev: { type: string; detail: Record<string, unknown> }) => dispatched.push(ev) },
      document: {
        body: {},
        querySelector: (sel: string) => (sel === '[data-testid="ide-page"]' && ideMounted ? {} : null),
      },
      CustomEvent: class CustomEvent {
        type: string;
        detail: Record<string, unknown>;
        constructor(t: string, o?: { detail?: Record<string, unknown> }) {
          this.type = t;
          this.detail = o?.detail ?? {};
        }
      },
    },
  );

  // Open comparison from the checkpoint dialog; IDE mounts after 45 frames.
  let dialogClosed = 0;
  filesMod.openCheckpointInIdeComparison({
    root: '/repo',
    path: filePath,
    chunk,
    currentContent: diskContent,
    diagnosis: diag,
    onAfterNavigate: () => { dialogClosed++; },
  });
  assert.equal(dialogClosed, 1);
  for (let i = 0; i < 45; i++) {
    const first = rafQueue.entries().next().value;
    if (first) { rafQueue.delete(first[0]); first[1](); }
  }
  assert.equal(dispatched.length, 0);

  // IDE mounts on frame 46 and dispatches the compare event once.
  ideMounted = true;
  for (let i = 0; i < 3; i++) {
    const first = rafQueue.entries().next().value;
    if (first) { rafQueue.delete(first[0]); first[1](); }
  }
  assert.equal(dispatched.length, 1);
  const detail = dispatched[0].detail;
  assert.equal(detail.clipboardText, 'preface\noriginal\n');
  assert.equal(detail.baseText, 'preface\nagent\n');
  assert.match(String(detail.baseLabel), /Recorded after/i);

  // Render the real IdeCompareDiffPane with the dispatched leftText/baseText and live dirty tab rightText.
  const html = await renderSvelteComponent(
    new URL('../src/modules/ide/history/IdeCompareDiffPane.svelte', import.meta.url),
    {
      filePath,
      leftLabel: String(detail.leftLabel),
      rightLabel: 'Current · movedDirty.ts',
      leftText: String(detail.clipboardText),
      rightText: liveDirtyTab.content,
      baseText: String(detail.baseText),
      baseLabel: String(detail.baseLabel),
      rightExists: true,
      canEditRight: true,
    },
    {
      '../../../lib/rafCoalesce': 'export const createRafCoalescer = (fn) => Object.assign(fn, { cancel() {} });',
      '../../../lib/clipboard': 'export const copyWithToast = async () => {};',
      '../../../lib/components/Icon.svelte': 'export default function Icon() {}',
      '../../../lib/contextmenu.svelte': 'export const ctxMenu = { showAt() {} };',
      '../../../lib/hl': 'export const ensureHljs = async () => {}; export const escapeHtml = (s) => s; export const highlightLines = () => []; export const langFromPath = () => "";',
      '../../../lib/motion': 'export const scrollBehavior = () => "auto";',
      '../../../lib/plural': new URL('../src/lib/plural.ts', import.meta.url).href,
      '../../../lib/diff/DiffViewer.svelte': 'export default function DiffViewer() {}',
      '../../../lib/diff/diff-words': new URL('../src/lib/diff/diff-words.ts', import.meta.url).href,
      './ideCompareEngine': new URL('../src/modules/ide/history/ideCompareEngine.ts', import.meta.url).href,
      '../store/ideConflictMerge': new URL('../src/modules/ide/store/ideConflictMerge.ts', import.meta.url).href,
      './ideLocalHistoryDiff': 'export const buildLocalHistoryDiff = () => "";',
    },
  );

  // All three versions — recorded before ("original"), recorded after ("agent"), and live dirty edit ("my typing") — are visibly rendered!
  assert.match(html, /data-testid="ide-compare-base-content"/, 'base panel auto-expands when live tab differs from recorded after');
  assert.match(html, /original/, 'recorded before hunk is visible');
  assert.match(html, /agent/, 'recorded after postimage is visible in base panel');
  assert.match(html, /my typing/, 'live dirty tab content is visible');
  assert.equal(liveDirtyTab.content, 'preface\nmy typing\n', 'dirty open tab remains untouched');
  assert.equal(liveDirtyTab.dirty, true, 'dirty tab stays dirty');
});
