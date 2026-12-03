import { ctxMenu } from '../../../lib/contextmenu.svelte';
import { plural } from '../../../lib/plural';
import type { FileChange } from '../../../lib/api/types';
import type { TFolder, WipSection } from './wipTree';

export function openWipFileMenu(
  e: MouseEvent,
  c: FileChange,
  section: WipSection,
  onStage: (paths: string[], stage: boolean) => void,
  onDiscard: (paths: string[], label: string, section: WipSection) => void,
): void {
  e.preventDefault();
  const inStaged = section === 'staged';
  ctxMenu.show(e, [
    { label: inStaged ? 'Unstage' : 'Stage', action: () => onStage([c.path], !inStaged) },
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
