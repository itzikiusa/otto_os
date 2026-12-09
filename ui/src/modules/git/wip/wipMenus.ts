import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
import { copyWithToast } from '../../../lib/clipboard';
import { gitBridge } from '../../../lib/diff/gitBridge.svelte';
import { router } from '../../../lib/router.svelte';
import { git } from '../../../lib/stores/git.svelte';
import { buildIdeRoute } from '../gitQuickJump';
import { plural } from '../../../lib/plural';
import type { FileChange } from '../../../lib/api/types';
import type { TFolder, WipSection } from './wipTree';

/** A changed file's way to the rest of Otto (G-093): history and blame need a
 *  committed past (not for new files), the IDE needs the file on disk. */
export function wipFileTools(c: FileChange, repoId: string, ideRoute: string | null): MenuItem[] {
  const born = c.kind === 'untracked' || c.kind === 'added';
  return [
    ...(ideRoute && c.kind !== 'deleted' ? [{ label: 'Open in IDE', icon: 'ide' as const, action: () => router.go(ideRoute) }] : []),
    ...(born ? [] : [
      { label: 'File history', icon: 'note' as const, action: () => gitBridge.openFileTool({ kind: 'history', repoId, path: c.orig_path ?? c.path }) },
      { label: 'Blame', icon: 'note' as const, action: () => gitBridge.openFileTool({ kind: 'blame', repoId, path: c.orig_path ?? c.path }) },
    ]),
    { label: 'Copy path', icon: 'copy', action: () => void copyWithToast(c.path, 'Path') },
  ];
}

export function openWipFileMenu(
  e: MouseEvent,
  c: FileChange,
  section: WipSection,
  onStage: (paths: string[], stage: boolean) => void,
  onDiscard: (paths: string[], label: string, section: WipSection) => void,
  repoId?: string,
): void {
  e.preventDefault();
  const inStaged = section === 'staged';
  const repoPath = repoId ? git.allRepos.find((r) => r.id === repoId)?.path ?? git.repos.find((r) => r.id === repoId)?.path : undefined;
  ctxMenu.show(e, [
    { label: inStaged ? 'Unstage' : 'Stage', action: () => onStage([c.path], !inStaged) },
    ...(repoId ? [{ separator: true } as MenuItem, ...wipFileTools(c, repoId, buildIdeRoute(repoPath, c.path))] : []),
    { separator: true },
    {
      label: inStaged ? 'Discard…' : section === 'untracked' ? 'Delete…' : 'Discard unstaged changes…',
      icon: 'trash',
      danger: true,
      action: () => onDiscard([c.path], c.path, section),
    },
  ]);
}

export function openWipFolderMenu(
  e: MouseEvent,
  node: TFolder,
  section: WipSection,
  onStage: (paths: string[], stage: boolean) => void,
  onDiscard: (paths: string[], label: string, section: WipSection) => void,
): void {
  e.preventDefault();
  const paths = node.files.map((f) => f.path);
  const n = plural(paths.length, 'file');
  ctxMenu.show(e, [
    { label: `${section === 'staged' ? 'Unstage' : 'Stage'} ${node.name}/ (${n})`, action: () => onStage(paths, section !== 'staged') },
    { separator: true },
    { label: `Discard ${node.name}/ (${n})…`, icon: 'trash', danger: true, action: () => onDiscard(paths, `${node.path}/ (${n})`, section) },
  ]);
}
