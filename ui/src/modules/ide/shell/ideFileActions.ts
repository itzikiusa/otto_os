// Formatting and code actions for open buffers and unopened project files.
import { api } from '../../../lib/api/client';
import { toasts } from '../../../lib/toast.svelte';
import { toastError } from '../../../lib/toastError';
import { auth } from '../../../lib/stores/auth.svelte';
import type { IdeBufferPerfController } from '../store/ideBufferPerf';
import { normalizeEditorLf, type IdeCodeAction, type IdeFileReadResp, type IdeQuickFix } from '../store/ideTypes';
import { buildFallbackQuickFixes } from './ideFallbackQuickFixes';
import type { IdeLspSearchHost } from './ideLspAndSearchHelpers';
import { findContainingRoot } from './ideProjectHelpers';
import { runApplyQuickFixEdits, runApplyWorkspaceEdit, runLspAction } from './ideServerEdits';
import { noteFormatSkipped, type IdeFormatAnswer } from './ideWorkspaceOpGuards';

export async function runFormatActiveFile(
  host: IdeLspSearchHost,
  bufPerf: IdeBufferPerfController,
  opts: { organizeImports?: boolean; path?: string } = {},
): Promise<void> {
  const tab = opts.path ? (host.tabs.find((t) => t.path === opts.path) ?? null) : host.activeTab;
  if (!tab || tab.readOnly || tab.truncated || tab.loading || tab.error || tab.crashRecovery) return;
  const targetPath = tab.path;
  const content = bufPerf.flush(host, targetPath);
  const local = opts.organizeImports ? null : /\.(sql|xml|svg)$/i.exec(targetPath)?.[1].toLowerCase(); // no daemon formatter
  try {
    const resp: IdeFormatAnswer & { formatted: string; changed: boolean; formatter: string } = local
      ? await (await import('../filetools/lib/format')).formatForIde(local, content)
      : await api.post('/ide/lsp/format', {
          target: host.targetPayload,
          path: targetPath,
          content,
          language: tab.language,
          organize_imports: Boolean(opts.organizeImports),
        });
    if (noteFormatSkipped(targetPath, resp)) return; // on purpose, not an error: buffer untouched
    if (resp.changed && typeof resp.formatted === 'string') {
      if (!host.tabs.includes(tab)) return;
      if (bufPerf.getBuffer(host, targetPath) !== content) {
        toasts.info('The file changed while formatting. Format it again');
        return;
      }
      const formattedText = normalizeEditorLf(resp.formatted);
      let textToApply = formattedText;
      if (!opts.organizeImports && tab.savedContent !== content) {
        const bridgeMod = await import('./ideSearchFormatBridge').catch(() => null);
        if (bridgeMod) {
          const resolved = await bridgeMod.resolveSelectiveFormatText({
            path: targetPath,
            savedContent: tab.savedContent ?? '',
            currentContent: content,
            formattedText,
            checkStillFresh: () => host.tabs.includes(tab) && bufPerf.getBuffer(host, targetPath) === content,
          });
          if (!resolved.apply) return;
          textToApply = resolved.text;
        }
      }
      if (host.activePath && targetPath !== host.activePath && targetPath !== host.splitPath) {
        if (!host.canEditCollab || tab.readOnly || tab.loading || tab.error || tab.crashRecovery) return;
        host.updateBuffer(targetPath, textToApply);
        bufPerf.flush(host, targetPath);
      } else if (!(await host.applyAgentEdit(targetPath, textToApply))) return;
      toasts.info(opts.organizeImports ? 'Optimized imports' : `Formatted with ${resp.formatter || 'formatter'}`);
    } else {
      toasts.info(opts.organizeImports ? 'Imports are already in order'
        : resp.formatter === 'builtin' ? 'No changes: no formatter is installed for this file type'
        : `Already formatted (${resp.formatter || 'formatter'})`);
    }
  } catch (e) {
    toastError(opts.organizeImports ? 'Couldn’t optimize imports' : 'Couldn’t format file', e);
  }
}

export function toIdeCodeAction(
  path: string,
  item: IdeCodeAction | IdeQuickFix,
  idx = 0,
  content = '',
): IdeCodeAction {
  if ('id' in item) return item;
  let edits = item.edits;
  if (!edits || edits.length === 0) {
    const lines = content ? content.split('\n') : null;
    const endIdx = Math.max(0, item.end_line - 1);
    if (item.delete_line) {
      const hasNext = lines ? item.end_line < lines.length : true;
      edits = hasNext
        ? [{ path, start_line: item.line, start_col: 1, end_line: item.end_line + 1, end_col: 1, new_text: '' }]
        : [{ path, start_line: item.line, start_col: 1, end_line: item.end_line, end_col: (lines?.[endIdx]?.length ?? 0) + 1, new_text: '' }];
    } else {
      // Problems can replace a line in a closed tab. Resolve its end against
      // the actual text in the preview, leaving the original terminator intact.
      const endCol = lines?.[endIdx] !== undefined ? lines[endIdx].length + 1 : Number.MAX_SAFE_INTEGER;
      edits = [{ path, start_line: item.line, start_col: 1, end_line: item.end_line, end_col: endCol, new_text: item.replacement }];
    }
  }
  return {
    id: `qf-${item.line}-${idx}`,
    title: item.title,
    kind: 'quickfix',
    is_preferred: item.is_preferred ?? idx === 0,
    edits,
  };
}

/** A file's text: the open buffer, else the disk copy (from the project folder that holds it). */
export async function readProjectFile(host: IdeLspSearchHost, resolved: string, bufPerf?: IdeBufferPerfController): Promise<string | null> {
  if (host.tabs.some((t) => t.path === resolved)) return bufPerf ? bufPerf.flush(host, resolved) : host.getBuffer(resolved);
  try {
    const containing = host.target.kind === 'local' && host.projectRoots
      ? findContainingRoot(resolved, host.projectRoots)
      : null;
    const q = containing && !containing.isPrimary && host.target.kind === 'local'
      ? host.targetQuery({ root: containing.path, path: resolved })
      : host.targetQuery({ path: resolved });
    const disk = await api.get<IdeFileReadResp>(`/ide/fs/file?${q}`);
    return disk.binary || disk.truncated ? null : normalizeEditorLf(disk.content);
  } catch {
    return null;
  }
}

export async function runFetchCodeActions(
  host: IdeLspSearchHost,
  bufPerf: IdeBufferPerfController,
  path: string,
  line: number,
  column: number,
): Promise<IdeCodeAction[]> {
  const resolved = host.resolvePath(path);
  const target = host.target, tab = host.tabs.find((t) => t.path === resolved);
  if (tab?.loading) await host.openFile(resolved, { background: true });
  if (target !== host.target || tab?.loading || tab?.error || tab?.crashRecovery) return [];
  const content = await readProjectFile(host, resolved, bufPerf);
  if (content === null) return [];
  const closedSource = tab ? undefined : { path: resolved, content };
  const stillCurrent = () => target === host.target && host.tabs.find((t) => t.path === resolved) === tab &&
    (!tab || bufPerf.getBuffer(host, resolved) === content);
  const owned = (actions: IdeCodeAction[]) => stillCurrent() ? actions.map((a) => ({ ...a, stillCurrent, closedSource })) : [];
  if (!stillCurrent()) return [];
  // The live server's own fixes (an import for an unknown name, …) rank first; its refactors and
  // source actions for the selection or caret (command-only ones for root on a local project)
  // are asked at the same time.
  const [lspFixes, lspMore] = await Promise.all([
    host.editorHandleForPath(resolved)?.lspQuickFixes?.(line).catch(() => null),
    import('../../../lib/components/cm-ide-lsp-actions').then((m) => m.queryPooledLspActionsAt(resolved, line, column, auth.isRoot && host.target.kind === 'local')).catch(() => null),
  ]);
  if (!stillCurrent()) return [];
  const lspActions: IdeCodeAction[] = [
    ...(lspFixes ?? []).map((f, idx): IdeCodeAction => ({
      id: `lsp-${line}-${idx}`,
      title: f.title,
      kind: 'quickfix',
      is_preferred: f.isPreferred,
      edits: f.edits,
      workspaceEdit: f.workspaceEdit,
    })),
    ...(lspMore ?? []).map((a, idx): IdeCodeAction => ({ id: `lsp-r-${line}-${idx}`, title: a.title, kind: a.kind, is_preferred: a.isPreferred, lsp: a })),
  ];
  const diagOnLine = host.problems.find((d) => host.resolvePath(d.path) === resolved && d.line === line);
  const diagActions = (diagOnLine?.quick_fixes ?? []).map((qf, idx) => toIdeCodeAction(resolved, qf, idx, content));
  try {
    const resp = await api.post<{ actions: IdeCodeAction[] }>('/ide/lsp/code-actions', {
      target: host.targetPayload,
      project_folders: host.targetPayload.project_folders,
      path: resolved,
      line,
      column,
      content,
    });
    const serverActions = resp.actions ?? [];
    if (serverActions.some((a) => (a.edits && a.edits.length > 0) || typeof a.replacement_content === 'string')) {
      return owned([...lspActions, ...serverActions]);
    }
    const fallbacks = buildFallbackQuickFixes(resolved, content, line, diagOnLine?.message);
    return owned([...lspActions, ...diagActions, ...fallbacks, ...serverActions]);
  } catch {
    return owned([...lspActions, ...diagActions, ...buildFallbackQuickFixes(resolved, content, line, diagOnLine?.message)]);
  }
}

export async function runApplyCodeAction(
  host: IdeLspSearchHost,
  bufPerf: IdeBufferPerfController,
  path: string,
  rawAction: IdeCodeAction | IdeQuickFix,
): Promise<boolean> {
  const resolved = host.resolvePath(path);
  const action = 'id' in rawAction ? rawAction : toIdeCodeAction(resolved, rawAction, 0, bufPerf.flush(host, resolved));
  if (action.stillCurrent && !action.stillCurrent()) { toasts.info('The file changed. Run the action again.'); return false; }
  if (action.lsp) return runLspAction(host, bufPerf, action.lsp, action.stillCurrent);
  if (action.workspaceEdit) {
    return runApplyWorkspaceEdit(host, bufPerf, action.workspaceEdit, action.title, action.closedSource);
  }
  if (action.edits && action.edits.length > 0) {
    return runApplyQuickFixEdits(host, bufPerf, action.edits, action.title, action.closedSource);
  }
  if (typeof action.replacement_content === 'string') {
    if (action.closedSource) {
      const edit = { path: resolved, start_line: 1, start_col: 1, end_line: Number.MAX_SAFE_INTEGER, end_col: 1, new_text: action.replacement_content };
      return runApplyQuickFixEdits(host, bufPerf, [edit], action.title, action.closedSource);
    }
    const ok = await host.applyAgentEdit(resolved, action.replacement_content);
    if (ok) toasts.info(action.title);
    return ok;
  }
  return false;
}
