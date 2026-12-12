// Lazy-loaded tab context menus, code-dive (⌘B / ⌘⌥B) resolution, and Git blame
// fetching for `IdeTabBar` and `ideEditorStoreBridge`.

import type { IdeLspJumpTarget } from '../../../lib/components/cm-ide-lsp-dive';
import { api } from '../../../lib/api/client';
import { gitApi } from '../../../lib/api/git';
import type { BlameLine, IdeGitBaseResp } from '../../../lib/api/types';
import { copyWithToast } from '../../../lib/clipboard';
import { toasts } from '../../../lib/toast.svelte';
import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
import { isBroadNonProjectRootClient, normalizeMacPrivatePath } from '../../../lib/fileUri';
import { ideGit } from '../git/ideGitController.svelte';
import { ide, ideBasename, type IdeOpenTab } from '../ideStore.svelte';
import { ideLayout } from '../shell/ideLayout.svelte';
import { ideAgent } from '../store/ideAgentController.svelte';
import { ideEditorChrome } from './ideEditorChrome.svelte';
import { ideLspLangFor, ideLspServerName } from './ideStatusModel';
import { normalizeEditorLf, type IdeReferenceLocation } from '../store/ideTypes';
import {
  closeAllIdeTabs,
  closeUnmodifiedIdeTabs,
  flushAutoLocalHistorySnapshot,
  formatIdeTabDisplayName,
  getIdeProjectFolders,
  idePreviewMode,
  isIdeTabPinned,
  openIdeTerminalForPath,
  pushIdeNavLocation,
  putIdeLocalHistoryLabel,
  revealInIdeProjectTree,
  toggleIdeTabPinned,
} from './ideEditorStoreBridge.svelte';
import { ideParentFolderHint } from './ideCrumbs';
import { resolveLocalFastDive } from './ideLangAnalyzer';
import { isMakefilePath } from '../../../lib/components/makefilePath';
import { findMakefileDefinition, makefileOutline, makefileWordAt } from '../../../lib/components/makefileModel';
import type { IdeFileReadResp } from '../../../lib/api/types';
import { auth } from '../../../lib/stores/auth.svelte';
import { isJenkinsfilePath, isJenkinsProjectFile } from '../jenkins/ideJenkinsModel';

export function openIdeTabContextMenu(
  anchor: HTMLElement | MouseEvent,
  tab: IdeOpenTab,
  onsave: (path: string) => void,
): void {
  const tabDirty = tab.dirty ?? (tab.content !== tab.savedContent);
  const pinned = isIdeTabPinned(tab);
  const tabIdx = ide.tabs.findIndex((t) => t.path === tab.path);
  const hasTabsToRight = tabIdx >= 0 && tabIdx < ide.tabs.length - 1;
  const items: MenuItem[] = [
    {
      label: 'Save',
      icon: 'download',
      hint: '⌘S',
      disabled: tab.readOnly || !tabDirty,
      action: () => onsave(tab.path),
    },
    { label: pinned ? 'Unpin tab' : 'Pin tab', icon: 'pin', action: () => toggleIdeTabPinned(tab.path) },
    { separator: true },
    { label: 'Split right', icon: 'split', action: () => ide.openInSplit(tab.path, 'right') },
    { label: 'Split down', icon: 'unified', action: () => ide.openInSplit(tab.path, 'down') },
    { separator: true },
    { label: 'Close', icon: 'x', disabled: pinned, action: () => void ide.closeTab(tab.path) },
    { label: 'Close others', disabled: ide.tabs.length <= 1, action: () => ide.closeOtherTabs(tab.path) },
    { label: 'Close to the right', disabled: !hasTabsToRight, action: () => ide.closeTabsToRight(tab.path) },
    { label: 'Close unmodified', action: () => void closeUnmodifiedIdeTabs() },
    { label: 'Close all', action: () => void closeAllIdeTabs() },
    {
      label: 'Reopen closed tab',
      icon: 'undo',
      hint: '⌘⇧T',
      disabled: ide.closedTabPaths.length === 0,
      action: () => void ide.reopenClosedTab(),
    },
    { separator: true },
    {
      label: 'Local History: Show History…',
      icon: 'clock',
      action: () => {
        flushAutoLocalHistorySnapshot(tab.path);
        window.dispatchEvent(new CustomEvent('otto:ide-open-local-history', { detail: { path: tab.path } }));
      },
    },
    { label: 'Local History: Put Label…', icon: 'tag', action: () => void putIdeLocalHistoryLabel(tab.path, tab.content) },
    { separator: true },
    { label: 'Copy path', icon: 'copy', action: () => void copyWithToast(tab.path, 'file path') },
    { label: 'Copy relative path', icon: 'copy', action: () => void copyWithToast(ide.relativePath(tab.path), 'relative path') },
    { label: 'Reveal in project tree', icon: 'folder', action: () => void revealInIdeProjectTree(tab.path) },
    { label: 'Open in terminal', icon: 'terminal', action: () => void openIdeTerminalForPath(tab.path) },
    { label: 'Add to Agent context', icon: 'assistant', action: () => void ideAgent.attachFile(tab.path, { openPanel: true }) },
  ];
  // A Jenkinsfile: replay the buffer on the project's controller (design §4 layer 3).
  if (isJenkinsfilePath(tab.path) && ide.target.kind === 'local') {
    const may = auth.can('ci', 'edit');
    items.push({ separator: true }, {
      label: 'Try on controller (Replay)…',
      icon: 'pipeline',
      disabled: !may,
      title: may ? 'Run this buffer on the Jenkins controller without a commit' : 'Your Otto role may not start Jenkins builds (CI: Edit)',
      action: () => void import('../jenkins/ideJenkinsReplay').then((m) => m.tryOnController(tab.path)),
    });
  }
  if (anchor instanceof HTMLElement) ctxMenu.showAt(anchor, items, { align: 'start' });
  else ctxMenu.show(anchor, items);
}

export function openIdeOverflowTabsMenu(anchor: HTMLElement | null): void {
  const items: MenuItem[] = ide.tabs.map((t) => {
    const dirty = t.dirty ?? (t.content !== t.savedContent);
    const pinned = isIdeTabPinned(t);
    const rel = ide.relativePath(t.path);
    const dirHint = ideParentFolderHint(rel);
    const stateTag = [pinned ? 'pinned' : '', dirty ? 'modified' : ''].filter(Boolean).join(', ');
    return {
      label: `${formatIdeTabDisplayName(t, ide.tabs, 34)}${dirty ? ' •' : ''}`,
      icon: t.path === ide.activePath ? 'check' : pinned ? 'pin' : t.readOnly ? 'lock' : 'file',
      hint: [dirHint, stateTag].filter(Boolean).join(' · ') || undefined,
      title: rel,
      action: () => {
        if (ide.activePath && ide.activePath !== t.path) flushAutoLocalHistorySnapshot(ide.activePath);
        ide.activePath = t.path;
        queueMicrotask(() => ide.editorHandleForPath(t.path)?.focus());
      },
    };
  });
  // The tab strip's Editor | Preview control, again here only on a phone (a menu row is
  // easier to hit there); on a desktop it already sits next to this menu's button.
  const pvModes = ideLayout.stack ? idePreviewMode.available(ide.activePath) : [];
  const pvCur = idePreviewMode.modeFor(ide.activePath);
  const pvLabel = { source: 'Editor', split: 'Editor and preview', preview: 'Preview' } as const;
  const pvIcon = { source: 'editorLines', split: 'editorSplit', preview: 'image' } as const;
  if (pvModes.length) {
    items.push(
      { separator: true, pinned: true },
      ...pvModes.map((m) => ({
        label: pvLabel[m],
        icon: pvIcon[m],
        checked: pvCur === m,
        pinned: true,
        action: () => idePreviewMode.set(ide.activePath, m),
      })),
    );
  }
  // Stacked layout: no status strip, so its Jenkins menu (the project's controller) lives here.
  const jenkinsPath = ide.activePath;
  if (ideLayout.stack && anchor && jenkinsPath && isJenkinsProjectFile(jenkinsPath)) {
    items.push(
      { separator: true, pinned: true },
      {
        label: 'Jenkins controller…',
        icon: 'pipeline',
        pinned: true,
        action: () => void import('../jenkins/ideJenkins.svelte').then((m) => m.ideJenkins.openMenu(anchor, jenkinsPath)),
      },
    );
  }
  items.push(
    { separator: true, pinned: true },
    // Stacked layout: the editor toolbar row is hidden to give the code that row.
    ...(ideLayout.stack
      ? [{ label: 'Show editor toolbar', icon: 'panel' as const, checked: ideEditorChrome.subbarShown, pinned: true, action: () => (ideEditorChrome.subbarShown = !ideEditorChrome.subbarShown) }]
      : []),
    {
      label: 'Reopen closed tab',
      icon: 'undo',
      hint: '⌘⇧T',
      pinned: true,
      disabled: ide.closedTabPaths.length === 0,
      action: () => void ide.reopenClosedTab(),
    },
    {
      label: 'Close current file',
      icon: 'x',
      pinned: true,
      disabled: !ide.activePath || Boolean(ide.activeTab && isIdeTabPinned(ide.activeTab)),
      action: () => { if (ide.activePath) void ide.closeTab(ide.activePath); },
    },
    { label: 'Close unmodified tabs', pinned: true, action: () => void closeUnmodifiedIdeTabs() },
    { label: 'Close all tabs', icon: 'x', pinned: true, action: () => void closeAllIdeTabs() },
  );
  ctxMenu.showAt(anchor, items, { align: 'end', filter: ide.tabs.length > 5, filterPlaceholder: 'Filter open tabs…' });
}

function isImportBindingLine(lineText: string): boolean {
  return /^\s*(?:import\b|(?:const|let|var)\s+.*=\s*require\()/.test(lineText);
}

/** A Makefile's variable / target / define under the cursor: in this file, else in a file
 *  it includes (resolved against its folder; open buffers first, then the disk). */
async function resolveMakefileDefinition(
  fromPath: string,
  content: string,
  line: number,
  col: number,
): Promise<{ path: string; line: number; column: number } | null> {
  const name = makefileWordAt(content.split(/\r?\n/)[line - 1] ?? '', col);
  if (!name) return null;
  const here = findMakefileDefinition(content, name);
  if (here) return here.line === line ? null : { path: fromPath, line: here.line, column: here.column };
  const dir = fromPath.slice(0, fromPath.lastIndexOf('/'));
  for (const inc of makefileOutline(content).includes) {
    if (/[$*?[]/.test(inc)) continue;
    const path = inc.startsWith('/') ? inc : `${dir}/${inc}`.replace(/\/\.\//g, '/');
    let text = ide.tabs.find((t) => t.path === path)?.content;
    if (text === undefined) {
      try {
        text = (await api.get<IdeFileReadResp>(`/ide/fs/file?${ide.targetQuery({ path })}`)).content;
      } catch {
        continue; // `-include` of a file that is not there
      }
    }
    const d = findMakefileDefinition(text, name);
    if (d) return { path, line: d.line, column: d.column };
  }
  return null;
}

export async function runPerformIdeDive(
  mode: 'definition' | 'implementation',
  fromPath: string,
  target: IdeLspJumpTarget,
  content: string,
): Promise<void> {
  const originLine = target.originLine ?? (ide.cursorInfo.line || target.line);
  const originCol = target.originColumn ?? (ide.cursorInfo.col || target.column);
  pushIdeNavLocation(fromPath, originLine, originCol);

  let sameFileImportFallback: { path: string; line: number; column: number } | null = null;
  if (target.path) {
    const sameFile = normalizeMacPrivatePath(ide.resolvePath(target.path)) === normalizeMacPrivatePath(ide.resolvePath(fromPath));
    const destLineText = sameFile ? (content.split(/\r?\n/)[target.line - 1] ?? '') : '';
    if (mode === 'definition' && sameFile && isImportBindingLine(destLineText)) {
      sameFileImportFallback = { path: target.path, line: target.line, column: target.column };
    } else {
      await ide.openFile(target.path, { line: target.line, col: target.column, preview: false, projectScoped: true });
      pushIdeNavLocation(target.path, target.line, target.column);
      return;
    }
  }

  if (mode === 'definition' && isMakefilePath(fromPath)) {
    const hit = await resolveMakefileDefinition(fromPath, content, originLine, originCol);
    if (hit) {
      await ide.openFile(hit.path, { line: hit.line, col: hit.column, preview: false, projectScoped: true });
      pushIdeNavLocation(hit.path, hit.line, hit.column);
      return;
    }
  }

  if (mode === 'definition') {
    const localHit = resolveLocalFastDive(fromPath, ide.target.root, content, originLine, target.symbol);
    if (localHit) {
      await ide.openFile(localHit.path, { line: localHit.line, col: localHit.column, preview: false, projectScoped: true });
      pushIdeNavLocation(localHit.path, localHit.line, localHit.column);
      return;
    }
  }

  const endpoint = mode === 'implementation' ? '/ide/lsp/implementation' : '/ide/lsp/definition';
  let lookupError: string | undefined;
  try {
    const resp = await api.post<{ symbol: string; locations: IdeReferenceLocation[] }>(endpoint, {
      target: { ...ide.targetPayload, additional_roots: getIdeProjectFolders().slice(1) },
      path: fromPath, line: originLine, column: originCol, symbol: target.symbol, content,
    });
    const locs = resp.locations ?? [];
    if (locs.length === 1) {
      const hit = locs[0];
      await ide.openFile(hit.path, { line: hit.line, col: hit.column, preview: false, projectScoped: true });
      pushIdeNavLocation(hit.path, hit.line, hit.column);
      return;
    }
    if (locs.length > 1) {
      const items = locs.slice(0, 40).map((loc) => ({
        label: `${ideBasename(loc.path)}:${loc.line}`,
        hint: loc.preview || ide.relativePath(loc.path),
        icon: 'file' as const,
        action: () => {
          void ide.openFile(loc.path, { line: loc.line, col: loc.column, preview: false, projectScoped: true });
          pushIdeNavLocation(loc.path, loc.line, loc.column);
        },
      }));
      const anchor = document.querySelector<HTMLElement>('[data-testid="ide-editor-area"]');
      if (anchor) ctxMenu.showAt(anchor, items, { align: 'start' });
      else await ide.openFile(locs[0].path, { line: locs[0].line, col: locs[0].column, preview: false, projectScoped: true });
      return;
    }
  } catch (error) {
    lookupError = error instanceof Error ? error.message : 'The project lookup failed.';
  }

  if (sameFileImportFallback) {
    await ide.openFile(sameFileImportFallback.path, { line: sameFileImportFallback.line, col: sameFileImportFallback.column, preview: false, projectScoped: true });
    pushIdeNavLocation(sameFileImportFallback.path, sameFileImportFallback.line, sameFileImportFallback.column);
    return;
  }
  const where = target.symbol ? ` for ${target.symbol}` : ' at the cursor';
  if (target.languageServerState === 'unavailable') {
    const lang = ideLspLangFor(fromPath);
    const server = lang ? ideLspServerName(lang) : 'The language server';
    toasts.info(`No ${mode} found${where}`, `${server} is unavailable. Check Plugins & Language Servers.`);
    return;
  }
  if (lookupError !== undefined) {
    toasts.error(`Couldn’t look up the ${mode}${where}`, lookupError);
    return;
  }
  let detail: string | undefined;
  if (ide.target.kind === 'local') {
    const { getLspCapabilities, lspLanguageIdFor, normalizeIdeLspServerLang } = await import('../../../lib/components/cm-editor-ondemand');
    const lang = lspLanguageIdFor(fromPath, true);
    const server = lang && (await getLspCapabilities())?.servers.find((s) => s.lang === normalizeIdeLspServerLang(lang));
    if (server && !server.available) detail = `${server.command} is unavailable. Check Plugins & Language Servers.`;
  }
  toasts.info(`No ${mode} found${where}`, detail);
}

type RawBlameEntry = Partial<BlameLine> & {
  start_line?: number;
  end_line?: number;
  line?: number;
  commit?: string;
};

export async function runFetchIdeGitBlame(_rootPath: string, filePath: string, signal?: AbortSignal): Promise<Record<number, string> | null> {
  try {
    const normFile = normalizeMacPrivatePath(filePath);
    let repoId = '';
    let relPath = '';
    const resolvedRepo = await ideGit.resolveRepoForPath(normFile);
    if (resolvedRepo && !isBroadNonProjectRootClient(resolvedRepo.path)) {
      const rel = ideGit.repoRelativePath(resolvedRepo, normFile);
      if (rel) {
        repoId = resolvedRepo.id;
        relPath = rel;
      }
    }
    if (!repoId || !relPath) {
      const repos = await api.bg.get<Array<{ id: string; path: string }>>('/git/repos', signal);
      const matches = (repos ?? [])
        .filter((r) => !isBroadNonProjectRootClient(r.path))
        .map((r) => ({ id: r.id, root: normalizeMacPrivatePath(r.path).replace(/\/+$/, '') }))
        .filter((r) => normFile === r.root || normFile.startsWith(`${r.root}/`))
        .sort((a, b) => b.root.length - a.root.length);
      if (!matches.length) return null;
      repoId = matches[0].id;
      relPath = normFile.slice(matches[0].root.length).replace(/^\/+/, '');
    }
    if (!relPath) return null;
    const resp = await gitApi.blame(repoId, relPath, undefined, {
      signal,
      background: true,
    });
    const list: RawBlameEntry[] = Array.isArray(resp) ? resp : (resp.lines ?? []);
    if (!list.length) return null;
    const map: Record<number, string> = {};
    for (const item of list) {
      const sha = item.short_sha || (item.sha ?? item.commit ?? '').slice(0, 7);
      const label = [item.author, sha, item.summary].filter(Boolean).join(' · ').slice(0, 56);
      const start = item.line_start ?? item.start_line ?? item.line;
      if (!label || start == null) continue;
      const count = Math.max(
        1,
        item.count ?? (item.end_line != null ? item.end_line - start + 1 : 1),
      );
      for (let ln = start; ln < start + count; ln++) map[ln] = label;
    }
    return Object.keys(map).length > 0 ? map : null;
  } catch {
    return null;
  }
}

/**
 * Resolve the Git `HEAD` baseline content for `filePath` via `/ide/fs/git-base`
 * so editor gutter change bars (`add` green / `mod` light-blue / `del` triangle)
 * compare the live buffer directly against Git `HEAD` — independent of repo
 * registration races, staged-vs-unstaged state, or session restarts.
 *
 * Transient network/API errors are intentionally NOT swallowed here so callers
 * do not memoize a stale `diskSavedContent` fallback as if `HEAD` matched disk.
 */
export async function runResolveIdeGitBaseContent(
  filePath: string,
  diskSavedContent: string | null,
  signal?: AbortSignal,
): Promise<string | null | undefined> {
  if (
    !filePath ||
    diskSavedContent == null ||
    filePath.startsWith('untitled:') ||
    filePath.startsWith('jdt://') ||
    filePath.startsWith('jar:')
  ) {
    return undefined;
  }
  const normFile = ide.target.kind === 'local' ? normalizeMacPrivatePath(filePath) : filePath;
  const folders = getIdeProjectFolders()
    .map((f) => (ide.target.kind === 'local' ? normalizeMacPrivatePath(f) : f).replace(/\/+$/, ''))
    .filter((f) => f && (normFile === f || normFile.startsWith(`${f}/`)))
    .sort((a, b) => b.length - a.length);
  const root = folders[0] || ide.target.root;
  const resp = await api.bg.get<IdeGitBaseResp>(
    `/ide/fs/git-base?${ide.targetQuery({ root, path: filePath })}`,
    signal,
  );
  if (!resp.in_repo) return undefined;
  if (resp.binary || resp.truncated) return null;
  if (!resp.head_exists) return '';
  return normalizeEditorLf(resp.content ?? '');
}
