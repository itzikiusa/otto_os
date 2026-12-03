// Pure menu, command-palette, and status-message builders for ArtifactView.
import type { Command } from '../../lib/commands.svelte';
import type { MenuItem } from '../../lib/contextmenu.svelte';
import { popoutItems } from '../../lib/popoutMenu';
import type { DesignArtifact, DesignProject, DesignStatus, DesignVersion } from '../../lib/api/types';
import type { DetailsTab } from './DetailsPanel.svelte';
import { exportItems } from './exportMenu';
import { mirrorSourceLabel } from './versionRows';

export function buildStatusMenuItems(opts: {
  artifact: DesignArtifact;
  head: DesignVersion | null;
  canEdit: boolean;
  canUnarchive: boolean;
  dirty: boolean;
  setStatus: (s: DesignStatus) => void;
  approve: () => void;
  unarchive: () => void;
}): MenuItem[] {
  const { artifact, head, canEdit, canUnarchive, dirty, setStatus, approve, unarchive } = opts;
  const cur = artifact.status;
  const headApproved = artifact.approved_version_id === head?.id;
  if (cur === 'archived') {
    return [{ label: 'Unarchive', icon: 'archive', disabled: !canUnarchive, action: unarchive }];
  }
  return [
    { label: 'Draft', icon: 'edit', disabled: cur === 'draft' || !canEdit, action: () => setStatus('draft') },
    { label: 'In review', icon: 'eye', disabled: cur === 'review' || !canEdit, action: () => setStatus('review') },
    { label: dirty ? 'Approve (saving…)' : `Approve v${head?.seq ?? ''}…`, icon: 'check', disabled: !canEdit || dirty || !head || headApproved, action: approve },
    { label: 'Shipped', icon: 'send', disabled: cur === 'shipped' || !canEdit, action: () => setStatus('shipped') },
  ];
}

export function buildMoveMenuItems(
  projects: DesignProject[],
  currentProjectId: string | null | undefined,
  moveTo: (projectId: string) => void,
): MenuItem[] {
  const items: MenuItem[] = projects
    .filter((p) => !p.archived)
    .map((p) => ({ label: p.name, icon: 'folder', disabled: p.id === currentProjectId, action: () => moveTo(p.id) }));
  items.push({ separator: true }, { label: 'Unfiled', icon: 'archive', disabled: !currentProjectId, action: () => moveTo('') });
  return items;
}

export function buildMoreMenuItems(opts: {
  artifact: DesignArtifact;
  head: DesignVersion | null;
  versionsCount: number;
  readonly: boolean;
  dirty: boolean;
  canEdit: boolean;
  canUnarchive: boolean;
  shownSource: string | null;
  shownBlob: string | null;
  d2Svg: (source: string) => Promise<string>;
  onSaveNamed: () => void;
  onDiscard: () => void;
  onCompare: () => void;
  onApprove: () => void;
  onRename: () => void;
  onMove: () => void;
  onDuplicate: () => void;
  onExport: (items: MenuItem[]) => void;
  onUnarchive: () => void;
  onArchive: () => void;
}): MenuItem[] {
  const { artifact: a, head } = opts;
  const archived = a.status === 'archived';
  return [
    { label: 'Save named version…', icon: 'commit', hint: '⌘S', disabled: opts.readonly, action: opts.onSaveNamed },
    { label: 'Discard edits…', icon: 'refresh', disabled: !opts.dirty, action: opts.onDiscard },
    { label: 'Compare versions…', icon: 'columns', disabled: opts.versionsCount < 2, action: opts.onCompare },
    { label: `Approve v${head?.seq ?? ''}…`, icon: 'check', disabled: !opts.canEdit || opts.dirty || !head || a.approved_version_id === head?.id, action: opts.onApprove },
    { separator: true },
    { label: 'Rename…', icon: 'edit', disabled: !opts.canEdit, action: opts.onRename },
    { label: 'Move to project…', icon: 'folder', disabled: !opts.canEdit, action: opts.onMove },
    { label: 'Make a copy', icon: 'copy', action: opts.onDuplicate },
    { label: 'Export…', icon: 'download', action: () => opts.onExport(exportItems(a, opts.shownSource, opts.shownBlob, false, opts.d2Svg)) },
    ...popoutItems(`design/a/${encodeURIComponent(a.id)}`, a.title),
    { separator: true },
    archived
      ? { label: 'Unarchive', icon: 'archive', disabled: !opts.canUnarchive, action: opts.onUnarchive }
      : { label: 'Archive…', icon: 'archive', danger: true, disabled: !opts.canEdit, action: opts.onArchive },
  ];
}

export function buildArtifactCommands(actions: {
  saveNamed: () => void;
  openCompare: () => void;
  openTab: (t: DetailsTab, findRefs?: boolean) => void;
  approve: () => void;
}): Command[] {
  return [
    { id: 'design.named', title: 'Save named version…', group: 'Design Hall', shortcut: '⌘S', keywords: 'save commit message', run: actions.saveNamed },
    { id: 'design.compare', title: 'Compare versions', group: 'Design Hall', keywords: 'diff history restore', run: actions.openCompare },
    { id: 'design.versions', title: 'Show versions', group: 'Design Hall', keywords: 'history restore undo', run: () => actions.openTab('versions') },
    { id: 'design.approve', title: 'Approve this version…', group: 'Design Hall', keywords: 'status review sign off', run: actions.approve },
    { id: 'design.references', title: 'Find references', group: 'Design Hall', keywords: 'inspiration library search', run: () => actions.openTab('links', true) },
    { id: 'design.otto', title: 'Ask Otto about this design', group: 'Design Hall', keywords: 'agent assist variants accessibility refine', run: () => actions.openTab('otto') },
    { id: 'design.comments', title: 'Show comments', group: 'Design Hall', keywords: 'review feedback pin notes', run: () => actions.openTab('comments') },
  ];
}

export function assistBlockedReason(
  canEdit: boolean,
  mirrored: boolean,
  textual: boolean,
  sourceKind: string | null | undefined,
): string | null {
  if (!canEdit) return 'You can view this design, but asking Otto to change it needs edit access.';
  if (mirrored) return `This design mirrors ${mirrorSourceLabel(sourceKind)} — choose Edit here to work on it with Otto.`;
  if (!textual) return 'Otto edits text and JSON designs. Images, PDFs and 3D models can’t be changed by an agent.';
  return null;
}
