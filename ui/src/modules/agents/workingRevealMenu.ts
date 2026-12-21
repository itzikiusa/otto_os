// Pure row-menu & sort-menu item builders for revealing the exact sessions
// counted by the green Agents badge ("Show N working") and restoring filters.
import type { MenuItem } from '../../lib/contextmenu.svelte';
import { hasPausedFilter, showWorkingMenuLabel, type WorkingRevealState } from '../../lib/stores/sessionBuckets.ts';

export interface WorkingRevealMenuHost {
  workingCount: number;
  workingReveal: WorkingRevealState | null;
  openWorkingSessions: () => boolean;
  restoreWorkingReveal: () => boolean;
}

export function workingRevealRowMenuItems(
  host: WorkingRevealMenuHost,
  hiddenWorking: number,
  filtering: boolean,
): MenuItem[] {
  if (host.workingReveal) {
    return [
      {
        label: hasPausedFilter(host.workingReveal) ? 'Restore previous filter' : 'Exit working view',
        icon: 'refresh',
        action: () => void host.restoreWorkingReveal(),
      },
      { separator: true },
    ];
  }
  if (host.workingCount > 0 && (hiddenWorking > 0 || filtering)) {
    return [
      {
        label: showWorkingMenuLabel(host.workingCount),
        icon: 'terminal',
        action: () => void host.openWorkingSessions(),
      },
      { separator: true },
    ];
  }
  return [];
}

export function workingRevealSortMenuItems(host: WorkingRevealMenuHost): MenuItem[] {
  const active = host.workingReveal !== null;
  if (host.workingCount <= 0 && !active) return [];
  return [
    {
      label: showWorkingMenuLabel(host.workingCount),
      icon: 'terminal',
      checked: active,
      action: () => void (active ? host.restoreWorkingReveal() : host.openWorkingSessions()),
    },
    { separator: true },
  ];
}

export function pausedFilterDescription(reveal: WorkingRevealState | null | undefined): string {
  if (!reveal) return '';
  const parts: string[] = [];
  if (reveal.savedNeedsYouFilter) parts.push('Only what needs you');
  if (reveal.savedQuery.trim()) parts.push(`“${reveal.savedQuery.trim()}”`);
  return parts.join(' · ');
}
