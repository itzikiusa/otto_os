// Applying a language server's edits: quick fixes, and the WorkspaceEdits of
// refactors and source actions (several files, new files). An edit to more than
// one file, or to a file that is not open, is shown in the Rename preview first.
// An open tab takes its edits as ONE undo step; a closed file goes through the
// IDE's write path; either way Local History keeps the file as it was.

import { api, ApiError } from '../../../lib/api/client';
import type { PooledLspAction } from '../../../lib/components/cm-ide-lsp-actions';
import { readIdePreferences } from '../../../lib/components/cm-ide-prefs';
import { toasts } from '../../../lib/toast.svelte';
import { toastError } from '../../../lib/toastError';
import { ideEditPreview } from './ideEditPreview.svelte';
import { EMPTY_FILE_SHA256, findContainingRoot } from './ideProjectHelpers';
import { applyTextEditsToString, changedLines, diskWriteNote, textEditToOffsets } from './ideTextEdits';
import type { IdeBufferHost, IdeBufferPerfController } from '../store/ideBufferPerf';
import {
  detectTextEol,
  diskEolsOf,
  normalizeEditorLf,
  serializeTabDiskContent,
  type IdeFileReadResp,
  type IdeOpenTab,
  type IdeRenameEdit,
  type IdeTextEdit,
} from '../store/ideTypes';

export interface IdeServerEditHost extends IdeBufferHost {
  applyAgentEdit(path: string, nextContent: string, range?: { from: number; to: number }): Promise<boolean>;
}

function fileTargetOf(host: IdeBufferHost, filePath: string): { query: string; target: IdeBufferHost['targetPayload'] } {
  const containing = host.target.kind === 'local' && host.projectRoots ? findContainingRoot(filePath, host.projectRoots) : null;
  return containing && !containing.isPrimary && host.target.kind === 'local'
    ? { query: host.targetQuery({ root: containing.path, path: filePath }), target: { ...host.targetPayload, root: containing.path } }
    : { query: host.targetQuery({ path: filePath }), target: host.targetPayload };
}

/** The file on disk; `null` when it does not exist yet (a refactor that creates it). */
async function readDiskFile(host: IdeBufferHost, filePath: string): Promise<IdeFileReadResp | null> {
  try {
    return await api.get<IdeFileReadResp>(`/ide/fs/file?${fileTargetOf(host, filePath).query}`);
  } catch (e) {
    if (e instanceof ApiError && e.status === 404) return null;
    throw e;
  }
}

function groupByFile(host: IdeBufferHost, edits: IdeTextEdit[]): Map<string, IdeTextEdit[]> {
  const byFile = new Map<string, IdeTextEdit[]>();
  for (const e of edits) {
    const p = host.resolvePath(e.path);
    let bucket = byFile.get(p);
    if (!bucket) { bucket = []; byFile.set(p, bucket); }
    bucket.push({ ...e, path: p });
  }
  return byFile;
}

// The preview owns both the text and its destination. Keep the disk hash that
// produced it so a concurrent write fails the daemon's precondition.
type EditSource = { path: string; tab?: IdeOpenTab; disk: IdeFileReadResp | null; before: string };

function editable(tab: IdeOpenTab): boolean {
  return !tab.loading && !tab.error && !tab.readOnly && !tab.truncated && !tab.binary && !tab.crashRecovery;
}

async function applyEditsNow(
  host: IdeServerEditHost, bufPerf: IdeBufferPerfController, byFile: Map<string, IdeTextEdit[]>,
  title: string, sources: EditSource[],
): Promise<boolean> {
  const owner = host.target;
  const origin = host.activePath;
  const prefs = readIdePreferences();
  const unchanged = ({ path, tab, before }: EditSource) => owner === host.target &&
    host.tabs.find((t) => t.path === path) === tab && (!tab || (editable(tab) && bufPerf.getBuffer(host, path) === before));
  const applied: string[] = [];
  const stopped = () => {
    if (applied.length) toasts.error(`Changes stopped after updating ${applied.join(', ')}`, 'Review these files before running the action again.');
    return false;
  };
  const stale = () => { toasts.info('The files changed. Run the action again to review the new changes.'); return false; };
  if (!sources.every(unchanged)) return stale();
  for (const source of sources) {
    if (!unchanged(source)) return applied.length ? stopped() : stale();
    const { path: filePath, tab, before: current, disk: read } = source;
    const fileEdits = byFile.get(filePath)!;
    const editedLines = new Set(fileEdits.map((e) => e.start_line));
    if (tab) {
      const next = applyTextEditsToString(current, fileEdits);
      // One change over the span the edits cover: one undo step, folds and marks elsewhere kept.
      const spans = fileEdits.map((e) => textEditToOffsets(current, e));
      let from = Infinity;
      let to = -Infinity;
      for (let i = 0; i < spans.length; i++) {
        if (spans[i].from < from) from = spans[i].from;
        if (spans[i].to > to) to = spans[i].to;
      }
      if (!Number.isFinite(from) || !Number.isFinite(to)) continue;
      bufPerf.pushHistorySnapshot(host, filePath, current, `Before ${title}`);
      if (!(await host.applyAgentEdit(filePath, next.slice(from, next.length - (current.length - to)), { from, to })) || host.target !== owner) return stopped();
      applied.push(filePath);
      host.problems = host.problems.filter((d) => !(host.resolvePath(d.path) === filePath && editedLines.has(d.line)));
      continue;
    }
    try {
      const { target } = fileTargetOf(host, filePath);
      const rawPrev = read?.content ?? '';
      const prevLf = normalizeEditorLf(rawPrev);
      if (read && prefs.localHistoryEnabled && host.target.kind === 'local') {
        void api.post('/ide/history/snapshot', { target, path: filePath, content: rawPrev, label: `Before ${title}` }).catch(() => {});
      }
      const nextLf = applyTextEditsToString(prevLf, fileEdits);
      const nextDisk = read ? serializeTabDiskContent({ eol: detectTextEol(rawPrev), diskEols: diskEolsOf(rawPrev), savedContent: prevLf }, nextLf) : nextLf;
      await api.put('/ide/fs/file', {
        target,
        path: filePath,
        content: nextDisk,
        expected_sha256: read?.sha256 ?? EMPTY_FILE_SHA256,
        create_dirs: !read,
        local_history_enabled: prefs.localHistoryEnabled,
        local_history_retention_days: prefs.localHistoryRetentionDays,
      });
      if (host.target !== owner) return false;
      applied.push(filePath);
      host.problems = host.problems.filter((d) => !(host.resolvePath(d.path) === filePath && editedLines.has(d.line)));
    } catch (e) {
      toastError(`Couldn’t apply the change to ${filePath}`, e);
      return stopped();
    }
  }
  // Editing another open tab switches to it; come back to where the action started.
  if (origin && host.activePath !== origin && host.tabs.some((t) => t.path === origin)) await host.openFile(origin, { preview: false });
  toasts.info(title);
  return true;
}

/** Per-file before/after lines of `edits`, as the Rename preview lists them, and its line on the files written straight to disk. */
function previewFiles(host: IdeServerEditHost, sources: EditSource[], byFile: Map<string, IdeTextEdit[]>): { files: IdeRenameEdit[]; note?: string } {
  const written: string[] = [];
  const created: string[] = [];
  const files = sources.map(({ path, tab, disk, before }) => {
    const fileEdits = byFile.get(path)!;
    // typescript-language-server creates a moved-to file empty before it sends the edit.
    if (!tab) (disk?.content ? written : created).push(path);
    const preview_lines = changedLines(before, applyTextEditsToString(before, fileEdits));
    return { path, occurrences: fileEdits.length, preview_lines };
  });
  return { files, note: diskWriteNote(written, created, readIdePreferences().localHistoryEnabled && host.target.kind === 'local') };
}

/**
 * Apply quick-fix or code-action edits: one open file directly, anything else
 * (several files, a closed or new file) after the Rename preview. `false` when
 * nothing applied (cancelled, or the edits could not be written).
 */
export async function runApplyQuickFixEdits(
  host: IdeServerEditHost,
  bufPerf: IdeBufferPerfController,
  edits: IdeTextEdit[],
  title = 'Applied quick fix',
  closedSource?: { path: string; content: string },
): Promise<boolean> {
  const byFile = groupByFile(host, edits ?? []);
  if (byFile.size === 0) return false;
  const owner = host.target;
  let sources: EditSource[];
  try {
    const tabByPath = new Map(host.tabs.map((t) => [t.path, t] as const));
    sources = await Promise.all([...byFile.keys()].map(async (path) => {
      const tab = tabByPath.get(path);
      if (tab?.loading) await host.openFile(path, { background: true });
      const disk = tab ? null : await readDiskFile(host, path);
      if (owner !== host.target || (tab && (!host.tabs.includes(tab) || !editable(tab))) ||
          (disk && (disk.truncated || disk.read_only || disk.binary || !disk.sha256))) {
        throw new Error('Open the affected files and check that they can be edited.');
      }
      return { path, tab, disk, before: tab ? bufPerf.flush(host, path) : normalizeEditorLf(disk?.content ?? '') };
    }));
  } catch (e) {
    if (host.target === owner) toastError('Couldn’t preview the change', e);
    return false;
  }
  if (host.target !== owner) return false;
  if (closedSource && sources.some((s) => s.path === closedSource.path && (!s.disk || s.before !== closedSource.content))) {
    toasts.info('The file changed. Run the action again.');
    return false;
  }
  if (sources.length === 1 && sources[0].tab) return applyEditsNow(host, bufPerf, byFile, title, sources);
  const preview = previewFiles(host, sources, byFile);
  ideEditPreview.current?.decide(false);
  const decision = new Promise<boolean>((resolve) => { ideEditPreview.current = { title, ...preview, decide: resolve }; });
  const dialog = ideEditPreview.current;
  const apply = await decision;
  if (ideEditPreview.current !== dialog) return false;
  ideEditPreview.current = null;
  return apply && host.target === owner && applyEditsNow(host, bufPerf, byFile, title, sources);
}

/** Run a server code action chosen in ⌥⏎ or Refactor ▸. */
export async function runLspAction(host: IdeServerEditHost, bufPerf: IdeBufferPerfController, action: PooledLspAction, stillCurrent?: () => boolean): Promise<boolean> {
  try {
    // A command's edit comes back through `workspace/applyEdit` (the IDE's sink applies it here too).
    if (action.execute) { await action.execute(); return true; }
    const owner = host.target;
    const edits = (await action.edits?.()) ?? [];
    if (host.target !== owner || (stillCurrent && !stillCurrent())) return false;
    if (edits.length === 0) { toasts.info(`“${action.title}” has nothing to change here`); return false; }
    return await runApplyQuickFixEdits(host, bufPerf, edits, action.title);
  } catch (e) {
    toastError(`Couldn’t run “${action.title}”`, e);
    return false;
  }
}
