import { confirmer } from '../../../lib/confirm.svelte';
import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
import { ide, type IdeNamedProject } from '../ideStore.svelte';
import { openScratches } from './ideScratches.svelte';

export function openProjectContextMenu(e: MouseEvent, proj: IdeNamedProject, closePopover: () => void): void {
  e.preventDefault();
  // Every item opens a dialog or switches project: close the popover first, or
  // its backdrop sits above the dialog and eats the first click.
  closePopover();
  const items: MenuItem[] = [
    {
      label: 'Rename project…',
      icon: 'edit',
      action: () =>
        void (async () => {
          const next = await confirmer.promptText('Project name', {
            title: 'Rename IDE Project',
            initial: proj.name,
            confirmLabel: 'Rename',
          });
          if (next && next.trim()) {
            await ide.saveNamedProject({
              id: proj.id,
              name: next.trim(),
              primary_root: proj.primary_root,
              folders: proj.folders,
              pinned: proj.pinned,
            });
          }
        })(),
    },
    {
      label: 'Attach multiple repositories…',
      icon: 'plus',
      action: () =>
        void (async () => {
          await ide.activateProject(proj.id);
          if (ide.activeProjectId !== proj.id) return;
          ide.bulkRepoPickerMode = 'attach';
        })(),
    },
    {
      label: 'Project Structure & SDKs…',
      icon: 'gear',
      action: () =>
        void (async () => {
          await ide.activateProject(proj.id);
          if (ide.activeProjectId !== proj.id) return;
          ide.openSettings('project.modules');
        })(),
    },
    { separator: true },
    {
      label: 'Delete project…',
      icon: 'trash',
      danger: true,
      action: () =>
        void (async () => {
          const ok = await confirmer.ask(`Remove named project "${proj.name}"? Repository files on disk are untouched.`, {
            title: 'Delete IDE project?',
            confirmLabel: 'Delete',
            danger: true,
          });
          if (!ok) return;
          const wasActive = ide.activeProjectId === proj.id;
          await ide.deleteNamedProject(proj.id);
          // The open project is gone: land on the default project.
          if (wasActive && !ide.namedProjects.some((p) => p.id === proj.id)) await openScratches();
        })(),
    },
  ];
  ctxMenu.show(e, items);
}
