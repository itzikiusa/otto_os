import { api, ApiError } from '../../lib/api/client';
import type { IdeFileReadResp, IdeFileWriteResp, IdeHistorySnapshotResp } from '../../lib/api/types';
import { readIdeUndoDraft, isSecretIdePath } from '../../lib/components/cm-ide-drafts';
import { readIdePreferences } from '../../lib/components/cm-ide-prefs';
import { ideWorkspacePort } from '../../lib/ideWorkspacePort.svelte';
import { router } from '../../lib/router.svelte';
import { toasts } from '../../lib/toast.svelte';
import {
  HISTORY_LIMIT,
  analyzeCheckpoint,
  buildCheckpointComparison,
  restoreText,
  restoreTextAt,
  type Checkpoint,
  type CheckpointDiagnosis,
} from './agentCheckpoint';

export type Selection = {
  workspace: string;
  root: string;
  path: string;
  chunk: Checkpoint;
};

export interface UnsavedIdeBufferState {
  unsaved: boolean;
  hasDirtyTab: boolean;
  draftContent: string | null;
}

export interface CheckpointInspection {
  file: IdeFileReadResp;
  diagnosis: CheckpointDiagnosis;
  unsavedBuffer: UnsavedIdeBufferState;
  localHistoryEnabled: boolean;
}

function assertSafePath(path: string): void {
  if (path.trim() !== path || isSecretIdePath(path) || path.split('/').includes('.git')) {
    throw new Error('This path is excluded from checkpoint recovery.');
  }
}

export function hasUnsavedIdeBuffer(path: string): UnsavedIdeBufferState {
  const hasDirtyTab = ideWorkspacePort.current.tabs.some((t) => t.path === path && t.dirty);
  const draft = readIdeUndoDraft(path);
  const hasDirtyDraft = !!draft && draft.savedContent !== draft.draftContent;
  return {
    unsaved: hasDirtyTab || hasDirtyDraft,
    hasDirtyTab,
    draftContent: hasDirtyDraft ? draft!.draftContent : null,
  };
}

function writePreferences(path: string) {
  assertSafePath(path);
  const prefs = readIdePreferences();
  if (!prefs.localHistoryEnabled) throw new Error('Enable Local History in IDE settings to keep recovery copies.');
  if (hasUnsavedIdeBuffer(path).unsaved) {
    throw new Error('This file has unsaved IDE changes. Review and save them in the IDE before trying again.');
  }
  return { local_history_enabled: true, local_history_retention_days: prefs.localHistoryRetentionDays };
}

async function readLocalCheckpointFile(
  { root, workspace, path }: Pick<Selection, 'root' | 'workspace' | 'path'>,
  signal?: AbortSignal,
): Promise<IdeFileReadResp> {
  assertSafePath(path);
  const query = new URLSearchParams({ kind: 'local', workspace_id: workspace, root, path });
  const file = await api.get<IdeFileReadResp>('/ide/fs/file?' + query, signal);
  if (file.path !== path || file.binary || file.read_only || file.truncated || file.size > HISTORY_LIMIT ||
      !/^[a-f0-9]{64}$/.test(file.sha256) || new TextEncoder().encode(file.content).length !== file.size) {
    throw new Error('Choose a complete, writable local text file of up to 2 MiB at its original path.');
  }
  return file;
}

/** Inspect the current local file and classify exact / moved / duplicate /
 *  missing / unsaved-buffer states without ever modifying disk or losing
 *  comparison context. */
export async function inspectCheckpointFile(
  selection: Selection,
  signal?: AbortSignal,
): Promise<CheckpointInspection> {
  const file = await readLocalCheckpointFile(selection, signal);
  const unsavedBuffer = hasUnsavedIdeBuffer(selection.path);
  const prefs = readIdePreferences();
  const diagnosis = analyzeCheckpoint(file.content, selection.chunk);
  return {
    file,
    diagnosis,
    unsavedBuffer,
    localHistoryEnabled: prefs.localHistoryEnabled,
  };
}

export async function previewFile({ root, workspace, path, chunk }: Selection, signal?: AbortSignal) {
  writePreferences(path);
  const file = await readLocalCheckpointFile({ root, workspace, path }, signal);
  return { file, next: restoreText(file.content, chunk) };
}

export type Preview = Awaited<ReturnType<typeof previewFile>>;
export type Receipt = { before: string; after: string; sha: string };

let pendingIdeComparison: { cancel: () => void } | null = null;

/** Cancel any in-flight cold-mount IDE comparison handoff. */
export function cancelPendingIdeComparison(): void {
  pendingIdeComparison?.cancel();
  pendingIdeComparison = null;
}

const DEFAULT_IDE_COMPARE_TIMEOUT_MS = 15_000;

/** Open the IDE comparison view for a checkpoint recovery so the user can
 *  inspect recorded before/after alongside the current file (and any unsaved
 *  IDE buffer) without losing unsaved edits. Keeps the pending comparison alive
 *  across arbitrarily slow cold IDE chunk mounts until IDE mounts and consumes
 *  it exactly once, or surfaces an actionable Retry toast on timeout (OT-05.29). */
export function openCheckpointInIdeComparison(opts: {
  root: string;
  path: string;
  chunk: Checkpoint;
  currentContent: string;
  diagnosis: CheckpointDiagnosis;
  chosenLine?: number | null;
  onAfterNavigate?: () => void;
  onTimeout?: () => void;
  timeoutMs?: number;
}): { cancel: () => void } {
  cancelPendingIdeComparison();
  const spec = buildCheckpointComparison(
    opts.chunk,
    opts.currentContent,
    opts.diagnosis,
    opts.chosenLine ?? null,
  );
  const q = new URLSearchParams({ file: opts.path, root: opts.root, line: String(spec.focusLine) });
  router.go(`ide?${q}`);
  opts.onAfterNavigate?.();
  if (typeof window === 'undefined' || typeof document === 'undefined') {
    return { cancel: () => {} };
  }

  let finished = false;
  let deliveryScheduled = false;
  let rafId: number | null = null;
  let timeoutId: ReturnType<typeof setTimeout> | null = null;
  let observer: MutationObserver | null = null;

  const stopWaiting = () => {
    if (rafId !== null && typeof cancelAnimationFrame === 'function') {
      cancelAnimationFrame(rafId);
      rafId = null;
    }
    if (timeoutId !== null) {
      clearTimeout(timeoutId);
      timeoutId = null;
    }
    if (observer) {
      observer.disconnect();
      observer = null;
    }
  };

  const handle = {
    cancel() {
      if (finished) return;
      finished = true;
      stopWaiting();
      if (pendingIdeComparison === handle) pendingIdeComparison = null;
    },
  };
  pendingIdeComparison = handle;

  const scheduleFrame = (fn: () => void): void => {
    if (typeof requestAnimationFrame === 'function') {
      rafId = requestAnimationFrame(() => {
        rafId = null;
        fn();
      });
    } else {
      timeoutId = setTimeout(fn, 0);
    }
  };

  const deliverOnce = () => {
    if (finished) return;
    finished = true;
    stopWaiting();
    if (pendingIdeComparison === handle) pendingIdeComparison = null;
    window.dispatchEvent(new CustomEvent('otto:ide-open-compare', {
      detail: {
        mode: 'clipboard',
        path: opts.path,
        clipboardText: spec.leftText,
        leftLabel: spec.leftLabel,
        ...(spec.baseText != null ? { baseText: spec.baseText, baseLabel: spec.baseLabel } : {}),
      },
    }));
  };

  const checkIdeReady = (): boolean => {
    if (finished || deliveryScheduled) return true;
    if (document.querySelector('[data-testid="ide-page"]')) {
      deliveryScheduled = true;
      stopWaiting();
      // Wait one frame after `[data-testid="ide-page"]` enters the DOM so
      // IdePage's `$effect` has registered its `otto:ide-open-compare` listener.
      scheduleFrame(deliverOnce);
      return true;
    }
    return false;
  };

  const pollFrame = () => {
    if (finished || deliveryScheduled) return;
    if (!checkIdeReady()) scheduleFrame(pollFrame);
  };

  if (typeof MutationObserver !== 'undefined') {
    const rootNode = document.body ?? document.documentElement;
    if (rootNode) {
      observer = new MutationObserver(() => {
        checkIdeReady();
      });
      observer.observe(rootNode, { childList: true, subtree: true });
    }
  }

  const timeoutMs = opts.timeoutMs ?? DEFAULT_IDE_COMPARE_TIMEOUT_MS;
  timeoutId = setTimeout(() => {
    if (finished || deliveryScheduled) return;
    finished = true;
    stopWaiting();
    if (pendingIdeComparison === handle) pendingIdeComparison = null;
    opts.onTimeout?.();
    if (!router.module || router.module === 'ide') {
      toasts.push(
        'warn',
        'Couldn’t open IDE comparison yet',
        `${opts.path} took too long to mount in the IDE. Retry once the IDE finishes loading.`,
        12_000,
        {
          action: {
            label: 'Retry compare',
            run: () => {
              openCheckpointInIdeComparison(opts);
            },
          },
        },
      );
    }
  }, timeoutMs);

  scheduleFrame(pollFrame);
  return handle;
}

/** Save a checkpoint restore at an EXPLICITLY confirmed 1-based line number.
 *  Re-verifies unsaved IDE buffers, Local History, SHA-256 and exact text at
 *  `chosenLine` immediately before writing — never silently relocates. */
export async function saveCheckpointAt(
  selected: Selection,
  expectedFile: Pick<IdeFileReadResp, 'sha256'>,
  chosenLine: number,
  expectedNext: string,
  label: string,
  check: () => void,
): Promise<Receipt> {
  const { path, root, workspace, chunk } = selected;
  const target = { kind: 'local', root, workspace_id: workspace };
  const snapshot = async (stage: string, content: string, sha: string) => {
    const { entry } = await api.post<IdeHistorySnapshotResp>('/ide/history/snapshot', {
      target, path, content, label: stage + ' · ' + label, ...writePreferences(path),
    });
    if (!entry.id || entry.sha256 !== sha || entry.path !== path) throw new Error('Couldn’t verify the Local History copy.');
    return entry.id;
  };
  const changed = 'The file changed after preview. Review a new preview before restoring.';
  check();
  writePreferences(path);
  const file = await readLocalCheckpointFile(selected);
  const next = restoreTextAt(file.content, chunk, chosenLine);
  if (file.sha256 !== expectedFile.sha256 || next !== expectedNext) throw new Error(changed);
  check();
  const before = await snapshot('Before restore', file.content, file.sha256);
  check();
  // Never call the whole-file History restore route. The normal save path
  // compares our preview hash immediately before replacing the file.
  let written: IdeFileWriteResp;
  try {
    written = await api.put<IdeFileWriteResp>('/ide/fs/file', {
      target, path, content: next, expected_sha256: file.sha256, create_dirs: false, ...writePreferences(path),
    });
  } catch (e) {
    if (e instanceof ApiError && e.status === 409) throw new Error(changed);
    throw new Error('Couldn’t confirm the save. Inspect the file and Local History before trying again.');
  }
  // A failed label must never offer to replay a successful write.
  const after = await snapshot('After restore', next, written.sha256).catch(() => '');
  return { before, after, sha: written.sha256 };
}

export async function saveCheckpoint(
  selected: Selection, preview: Preview, label: string, check: () => void,
): Promise<Receipt> {
  const { path } = selected;
  const changed = 'The file changed after preview. Review a new preview before restoring.';
  check();
  writePreferences(path);
  const fresh = await previewFile(selected);
  if (fresh.file.sha256 !== preview.file.sha256 || fresh.next !== preview.next) throw new Error(changed);
  return saveCheckpointAt(selected, preview.file, selected.chunk.line, preview.next, label, check);
}
