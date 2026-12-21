// Context menu builders and file/folder CRUD prompts for `IdeProjectTree.svelte`.

import type { IdeTargetSpec } from '../../../lib/api/types';
import { copyWithToast } from '../../../lib/clipboard';
import { confirmer } from '../../../lib/confirm.svelte';
import { type MenuItem } from '../../../lib/contextmenu.svelte';
import {
  buildGitSubmenuItems,
  captureMenuAnchor,
  showIdeMenu,
  type IdeMenuAnchor,
} from '../git/ideGitQuickMenu';
import { ide, ideBasename, type IdeFsEntry } from '../ideStore.svelte';
import { isScratchesRoot } from '../shell/ideScratches.svelte';
import { ideAgent } from '../store/ideAgentController.svelte';
import { resolveRepoRootForPath } from '../store/ideRepoTestAndBuildTags';
import { promptPutLocalHistoryLabel, type IdeCompareMode } from './ideComparisonLoader';
import { buildManifestMenuItems } from './ideManifestActions';
import { scratchMockupPath, showMockups } from '../mockups/openMockup';
import { onScratches } from '../shell/ideScratches.svelte';
import { auth } from '../../../lib/stores/auth.svelte';

export interface FlatTreeNode {
  entry: IdeFsEntry;
  depth: number;
  isProjectRoot?: boolean;
  isPrimaryRoot?: boolean;
  defaultExpanded?: boolean;
  subtitle?: string;
  /** A folder's failed listing, rendered as an inline row with Retry under it. */
  loadError?: string;
  /** For a `loadError` row: the folder to retry. */
  errorDir?: string;
  /** A file with nested siblings (go.mod → go.sum): how many, and whether they show. */
  nestKids?: number;
  nestOpen?: boolean;
}

export function parentDirOfPath(fullPath: string): string {
  const idx = fullPath.lastIndexOf('/');
  return idx > 0 ? fullPath.slice(0, idx) : ide.target.root;
}

export function rootForProjectPath(targetPath: string): string {
  const clean = targetPath.replace(/\/+$/, '') || '/';
  let best = '';
  for (let i = 0; i < ide.projectRoots.length; i++) {
    const rp = ide.projectRoots[i].path.replace(/\/+$/, '') || '/';
    if ((clean === rp || clean.startsWith(`${rp}/`)) && rp.length > best.length) best = rp;
  }
  return best || (ide.target.root.replace(/\/+$/, '') || '/');
}

export async function promptCreateTreeEntry(
  baseDir: string,
  op: 'create_file' | 'mkdir',
  extHint = '',
): Promise<void> {
  const isDir = op === 'mkdir';
  const relLabel = ide.relativePath(baseDir);
  const displayDir = relLabel === baseDir ? ideBasename(baseDir) : relLabel || '.';
  const normBase = baseDir.replace(/\/+$/, '');
  const existingSiblings = (): IdeFsEntry[] =>
    normBase === ide.target.root.replace(/\/+$/, '') ? ide.treeRootEntries : (ide.childrenByDir[normBase] ?? []);
  let initialName = '';
  let conflictHint = '';
  while (true) {
    const baseMsg = isDir ? `Folder name inside ${displayDir}` : `File name inside ${displayDir}`;
    const name = await confirmer.promptText(
      conflictHint ? `${conflictHint} ${baseMsg}` : baseMsg,
      {
        title: isDir
          ? 'New folder'
          : extHint === '.go'
            ? 'New Go file'
            : extHint === '.kt'
              ? 'New Kotlin file'
              : extHint === '.zig'
                ? 'New Zig file'
                : extHint === '.cpp'
                  ? 'New C++ file'
                  : extHint === '.hpp'
                    ? 'New C++ header'
                    : extHint === '.cs'
                      ? 'New C# file'
                      : 'New file',
        confirmLabel: 'Create',
        initial: initialName,
        placeholder: isDir
          ? 'pkg/handlers'
          : extHint === '.go'
            ? 'service.go'
            : extHint === '.kt'
              ? 'Service.kt'
              : extHint === '.zig'
                ? 'module.zig'
                : extHint === '.cpp'
                  ? 'engine.cpp'
                  : extHint === '.hpp'
                    ? 'engine.hpp'
                    : extHint === '.cs'
                      ? 'Service.cs'
                      : 'handler.go',
        validate: (v) => {
          if (v.includes('..')) return 'Relative parent segments (..) aren’t allowed.';
          const clean = extHint && !v.includes('.') ? `${v}${extHint}` : v;
          if (!clean.includes('/') && existingSiblings().some((e) => e.name === clean)) {
            return `“${clean}” already exists in ${displayDir}.`;
          }
          return null;
        },
      },
    );
    if (!name) return;
    const cleanName = extHint && !name.includes('.') ? `${name}${extHint}` : name;
    const targetPath = `${normBase}/${cleanName.replace(/^\/+/, '')}`;
    const ok = isDir ? await ide.mutateFs('mkdir', targetPath) : await ide.createFileWithTemplate(targetPath);
    if (ok) return;
    // Keep the entered name visible if creation was rejected (e.g. existing file in an unloaded subfolder).
    initialName = name;
    conflictHint = `“${cleanName}” couldn’t be created (it may already exist).`;
  }
}

export async function promptRenameTreeEntry(entry: IdeFsEntry): Promise<void> {
  const nextName = await confirmer.promptText(`New name for “${entry.name}”`, {
    title: 'Rename',
    confirmLabel: 'Rename',
    initial: entry.name,
    validate: (v) =>
      v.includes('/') || v.includes('..') ? 'Enter a single file or folder name.' : null,
  });
  if (!nextName || nextName === entry.name) return;
  await ide.mutateFs(
    'rename',
    entry.path,
    `${parentDirOfPath(entry.path).replace(/\/+$/, '')}/${nextName}`,
  );
}

/** The delete prompt. Open tabs under the deleted path that hold unsaved edits are
 *  dropped with it, so the prompt names them instead of losing them silently. */
export function deleteConfirmText(entryName: string, where: string, unsavedNames: readonly string[]): string {
  const base = `Permanently delete “${entryName}” from ${where}?`;
  if (unsavedNames.length === 0) return base;
  const shown = unsavedNames.slice(0, 3).map((n) => `“${n}”`).join(', ');
  const more = unsavedNames.length > 3 ? ` and ${unsavedNames.length - 3} more` : '';
  const verb = unsavedNames.length === 1 ? 'has' : 'have';
  return `${base} ${shown}${more} ${verb} unsaved changes that will be lost.`;
}

export async function confirmDeleteTreeEntry(entry: IdeFsEntry): Promise<void> {
  const unsaved = ide.tabs
    .filter((t) => (t.path === entry.path || t.path.startsWith(`${entry.path.replace(/\/+$/, '')}/`)) && ide.getBuffer(t.path) !== t.savedContent)
    .map((t) => t.name);
  const ok = await confirmer.ask(
    deleteConfirmText(entry.name, ide.target.kind === 'ssh' ? 'the remote host' : 'disk', unsaved),
    {
      title: `Delete ${entry.kind === 'dir' ? 'folder' : 'file'}`,
      confirmLabel: 'Delete',
      danger: true,
    },
  );
  if (ok) await ide.mutateFs('delete', entry.path);
}

export async function confirmDetachProjectRoot(rootPath: string, rootName: string): Promise<void> {
  const ok = await confirmer.ask(
    `Detach “${rootName}” from this project? No files on disk will be deleted.`,
    { title: 'Remove folder from project?', confirmLabel: 'Remove folder', danger: true },
  );
  if (ok) await ide.removeProjectFolder(rootPath);
}

export interface TreeMenuCallbacks {
  previewTidy?: (path: string, target: IdeTargetSpec) => void;
  isDirty?: (path: string) => boolean;
  showChanges?: (path: string) => void;
  openCompare: (opts: {
    mode: IdeCompareMode;
    path?: string;
    isDir?: boolean;
    filter?: 'all' | 'deleted';
  }) => void;
  onOpenFolderPicker: () => void;
  onManifestOutput: (title: string, output: string) => void;
}

export function showTreeNodeContextMenu(
  anchor: IdeMenuAnchor,
  node: FlatTreeNode,
  cb: TreeMenuCallbacks,
): void {
  const savedAnchor = captureMenuAnchor(anchor);
  const entry = node.entry;
  const isDir = entry.kind === 'dir';
  const baseDir = isDir ? entry.path : parentDirOfPath(entry.path);
  const reopenSelf = (): void => showTreeNodeContextMenu(savedAnchor, node, cb);

  const showHistorySub = (): void => {
    const sub: MenuItem[] = [
      { label: 'Back', icon: 'chevronLeft', pinned: true, action: reopenSelf },
      {
        label: 'Show History…',
        icon: 'clock',
        action: () => cb.openCompare({ mode: 'local-history', path: entry.path, isDir, filter: 'all' }),
      },
      {
        label: 'Put Label…',
        icon: 'tag',
        action: () => void promptPutLocalHistoryLabel(rootForProjectPath(entry.path), entry.path, { isDir }),
      },
    ];
    if (isDir) {
      sub.push({
        label: 'Restore Deleted Files…',
        icon: 'undo',
        action: () =>
          cb.openCompare({ mode: 'local-history', path: entry.path, isDir: true, filter: 'deleted' }),
      });
    }
    showIdeMenu(savedAnchor, sub);
  };

  const items: MenuItem[] = [];
  const review = !isDir && scratchMockupPath(entry.path);
  if (review) items.push({ label: 'Preview', icon: 'eye', action: () => showMockups(review) });
  if (!onScratches() && ide.target.kind === 'local' && auth.can('agents', 'edit') &&
      (isDir || (entry.kind === 'file' && /\.(html?|zip)$/i.test(entry.name)))) {
    const request = { path: entry.path, target: ide.targetPayload, folder: isDir };
    items.push({
      label: isDir ? 'Save folder as a mockup ZIP…' : 'Save mockup to Scratches',
      icon: 'gallery',
      action: () => void import('../../../lib/scratches/saveMockup').then(m => m.saveMockup(request)),
    });
  }
  if (isDir) {
    if (cb.isDirty?.(entry.path) && cb.showChanges) {
      items.push({ label: 'Show changed files…', icon: 'file', action: () => cb.showChanges?.(entry.path) });
    }
    const repo = resolveRepoRootForPath(ide.target.root, ide.projectRoots, entry.path);
    items.push(
      {
        label: `Run All Tests (${repo.name})`,
        icon: 'play',
        action: () => void ide.runRepoTests(repo.path, 'run'),
      },
      {
        label: `Run All Tests with Coverage (${repo.name})`,
        icon: 'shield',
        action: () => void ide.runRepoTests(repo.path, 'coverage'),
      },
      {
        label: `Debug All Tests (${repo.name})`,
        icon: 'bug',
        action: () => void ide.runRepoTests(repo.path, 'debug'),
      },
      { separator: true },
    );
  }
  if (!isDir) {
    items.push(
      { label: 'Open', icon: 'file', action: () => void ide.openFile(entry.path, { preview: false }) },
      {
        label: 'Split right',
        icon: 'split',
        action: () => void ide.openFile(entry.path, { preview: false, inSplit: true }),
      },
      {
        label: 'Add to Agent context',
        icon: 'assistant',
        action: () => void ideAgent.attachFile(entry.path, { openPanel: true }),
      },
      ...buildManifestMenuItems(entry.path, entry.name, cb.onManifestOutput, cb.previewTidy),
      { separator: true },
    );
  }
  // "New Go file…" only where Go is in play: a go.mod / go.work or .go file among the loaded folders.
  const isGo = Object.values(ide.childrenByDir).some((es) => es.some((e) => e.name === 'go.mod' || e.name === 'go.work' || e.name.endsWith('.go')));
  const isKotlin = Object.values(ide.childrenByDir).some((es) => es.some((e) => e.name === 'build.gradle.kts' || e.name === 'settings.gradle.kts' || e.name.endsWith('.kt')));
  const isZig = Object.values(ide.childrenByDir).some((es) => es.some((e) => e.name === 'build.zig' || e.name === 'build.zig.zon' || e.name.endsWith('.zig')));
  const isCpp = Object.values(ide.childrenByDir).some((es) =>
    es.some((e) =>
      e.name === 'CMakeLists.txt' ||
      e.name === 'meson.build' ||
      e.name === 'compile_commands.json' ||
      e.name.endsWith('.uproject') ||
      /\.(?:cpp|cc|cxx|hpp|h|c)$/i.test(e.name),
    ),
  );
  const isDotnet = Object.values(ide.childrenByDir).some((es) =>
    es.some((e) => e.name.endsWith('.csproj') || e.name.endsWith('.fsproj') || e.name.endsWith('.sln') || e.name.endsWith('.slnx') || e.name.endsWith('.cs') || e.name.endsWith('.fs')),
  );
  items.push({ label: 'New file…', icon: 'plus', action: () => void promptCreateTreeEntry(baseDir, 'create_file') });
  if (isGo) items.push({ label: 'New Go file…', icon: 'file', action: () => void promptCreateTreeEntry(baseDir, 'create_file', '.go') });
  if (isKotlin) items.push({ label: 'New Kotlin file…', icon: 'file', action: () => void promptCreateTreeEntry(baseDir, 'create_file', '.kt') });
  if (isZig) items.push({ label: 'New Zig file…', icon: 'file', action: () => void promptCreateTreeEntry(baseDir, 'create_file', '.zig') });
  if (isCpp) {
    items.push(
      { label: 'New C++ source…', icon: 'file', action: () => void promptCreateTreeEntry(baseDir, 'create_file', '.cpp') },
      { label: 'New C++ header…', icon: 'file', action: () => void promptCreateTreeEntry(baseDir, 'create_file', '.hpp') },
    );
  }
  if (isDotnet) items.push({ label: 'New C# file…', icon: 'file', action: () => void promptCreateTreeEntry(baseDir, 'create_file', '.cs') });
  items.push({ label: 'New folder…', icon: 'folder', action: () => void promptCreateTreeEntry(baseDir, 'mkdir') });
  if (ide.target.kind === 'local') {
    items.push(
      { label: 'Add folder to project…', icon: 'worktree', action: cb.onOpenFolderPicker },
      { separator: true },
      {
        label: 'Git',
        icon: 'branch',
        hint: '▸',
        action: () =>
          showIdeMenu(
            savedAnchor,
            buildGitSubmenuItems({
              absPath: entry.path,
              isDir,
              anchor: savedAnchor,
              openCompare: (mode, p) => cb.openCompare({ mode, path: p }),
              onBack: reopenSelf,
            }),
          ),
      },
      { label: 'Local History', icon: 'clock', hint: '▸', action: showHistorySub },
    );
    if (!isDir) {
      items.push({
        label: 'Compare with Clipboard',
        icon: 'columns',
        action: () => cb.openCompare({ mode: 'clipboard', path: entry.path }),
      });
      if (ide.target.kind === 'local' && isScratchesRoot(ide.target.root)) {
        items.push({
          label: 'Promote scratch to project…',
          icon: 'share',
          action: () => {
            void import('../editor/ideEditingInsightsState.svelte').then((m) => m.ideEditingInsights.openScratchPromote(entry.path));
          },
        });
      }
    } else {
      items.push({
        label: 'Restore Deleted Files…',
        icon: 'undo',
        action: () =>
          cb.openCompare({ mode: 'local-history', path: entry.path, isDir: true, filter: 'deleted' }),
      });
    }
  }
  items.push(
    { separator: true },
    {
      label: 'Find in folder…',
      icon: 'search',
      hint: '⌘⇧F',
      action: () => ide.openFindInPath({ scopePath: baseDir, replace: false }),
    },
    {
      label: 'Replace in folder…',
      icon: 'edit',
      hint: '⌘⇧R',
      action: () => ide.openFindInPath({ scopePath: baseDir, replace: true }),
    },
    { label: 'Open in terminal', icon: 'terminal', action: () => ide.openTerminalAt(baseDir) },
    { separator: true },
    { label: 'Copy path', icon: 'copy', action: () => void copyWithToast(entry.path, 'Copied path') },
    {
      label: 'Copy relative path',
      icon: 'link',
      action: () => void copyWithToast(ide.relativePath(entry.path), 'Copied relative path'),
    },
  );

  if (node.isProjectRoot) {
    items.push(
      { separator: true },
      {
        label: ide.showHidden ? 'Hide dotfiles' : 'Show dotfiles',
        icon: ide.showHidden ? 'eyeOff' : 'eye',
        action: () => {
          ide.showHidden = !ide.showHidden;
          void ide.loadTree();
        },
      },
      { label: 'Refresh project tree', icon: 'refresh', action: () => void ide.loadTree() },
    );
    if (!node.isPrimaryRoot) {
      items.push(
        { separator: true },
        {
          label: 'Remove folder from project…',
          icon: 'trash',
          danger: true,
          action: () => void confirmDetachProjectRoot(entry.path, entry.name),
        },
      );
    }
  } else {
    items.push(
      { separator: true },
      { label: 'Rename…', icon: 'edit', hint: '⇧F6', action: () => void promptRenameTreeEntry(entry) },
    );
    if (!isDir) {
      items.push({
        label: 'Duplicate',
        icon: 'copy',
        action: () => void ide.mutateFs('duplicate', entry.path),
      });
    }
    items.push(
      { separator: true },
      {
        label: 'Delete…',
        icon: 'trash',
        hint: '⌘⌫',
        danger: true,
        action: () => void confirmDeleteTreeEntry(entry),
      },
    );
  }
  showIdeMenu(anchor, items);
}
