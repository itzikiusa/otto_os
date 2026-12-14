import type { RightPanelTab } from './panelTabTypes';

// A look owns the navigation geometry and reading measure. Theme, scheme,
// custom accent, side-panel widths and module order stay independent.
export const workspaceLooks = [
  { id: 'atlas', name: 'Atlas', rail: 'icons', darkAccent: '', accent: '' },
  { id: 'horizon', name: 'Horizon', rail: 'tabs', darkAccent: '#76a6ff', accent: '#3069de' },
  { id: 'paper', name: 'Paper', rail: 'text', darkAccent: '#e2946b', accent: '#a44e2c' },
  { id: 'signal', name: 'Signal', rail: 'labels', darkAccent: '#49b4ae', accent: '#007875' },
  { id: 'focus', name: 'Focus', rail: 'search', darkAccent: '#aaaac2', accent: '#656677' },
  { id: 'grid', name: 'Grid', rail: 'grid', darkAccent: '#cc8cc8', accent: '#974695' },
  { id: 'prism', name: 'Prism', rail: 'icons', darkAccent: '#a99aff', accent: '#7054d5' },
  { id: 'relay', name: 'Relay', rail: 'strip', darkAccent: '#e480a2', accent: '#b03b61' },
  { id: 'index', name: 'Index', rail: 'index', darkAccent: '#8eb878', accent: '#426633' },
  { id: 'studio', name: 'Studio', rail: 'captions', darkAccent: '#5cb5de', accent: '#186d98' },
] as const;

export type WorkspaceLook = typeof workspaceLooks[number];

export function workspaceLook(id: string | null): WorkspaceLook {
  return workspaceLooks.find((look) => look.id === id) ?? workspaceLooks[0];
}

export function isTopNavigation(look: WorkspaceLook): boolean {
  return ['tabs', 'text', 'search', 'strip', 'captions'].includes(look.rail);
}

export function railKey(look: WorkspaceLook): string {
  return look.id === 'atlas' ? 'otto_rail_expanded' : `otto_rail_expanded.${look.id}`;
}

export function savedRail(look: WorkspaceLook, read: (key: string) => string | null): boolean {
  const saved = read(railKey(look));
  return saved === null ? look.id === 'atlas' : saved === '1';
}

// A task selects a starting arrangement of the existing looks and Side panel.
// Only the active choice belongs to this window. Each task remembers its own
// edits on this device. No task means the original keys, including on upgrade.
export const taskLayouts = [
  { id: 'develop', name: 'Develop', look: 'atlas', railWidth: 220, panelWidth: 420, tabs: ['files', 'git'] },
  { id: 'supervise', name: 'Supervise', look: 'signal', railWidth: 270, panelWidth: 380, tabs: ['info', 'activity', 'outputs'] },
  { id: 'investigate', name: 'Investigate', look: 'horizon', railWidth: 240, panelWidth: 540, tabs: ['git', 'files', 'api'] },
  { id: 'plan', name: 'Plan', look: 'index', railWidth: 260, panelWidth: 440, tabs: ['notes', 'info'] },
  { id: 'focus', name: 'Focus', look: 'focus', railWidth: 240, panelWidth: 400, tabs: [] },
] as const satisfies readonly {
  id: string; name: string; look: WorkspaceLook['id']; railWidth: number; panelWidth: number; tabs: readonly RightPanelTab[];
}[];

export type TaskLayout = typeof taskLayouts[number];
export const ACTIVE_TASK_LAYOUT = 'otto_task_layout';
export function taskLayout(id: string | null): TaskLayout | null {
  return taskLayouts.find(item => item.id === id) ?? null;
}
export function layoutKey(key: string, task: TaskLayout | null): string {
  return task ? `${key}.task.${task.id}` : key;
}

export const RIGHT_MIN = 260;
// The shell applies its measured layout limit without losing the saved width.
export const RIGHT_MAX = 2000;
export const RAIL_MIN = 190;
export const RAIL_MAX = 420;
export function clampRight(px: number): number {
  return Math.max(RIGHT_MIN, Math.min(RIGHT_MAX, Math.round(px)));
}
export function clampRail(px: number): number {
  return Math.max(RAIL_MIN, Math.min(RAIL_MAX, Math.round(px)));
}

export const geometryKeys = {
  right: 'otto_right_open', rightTab: 'otto_right_tab', rightWidth: 'otto_right_width',
  railWidth: 'otto_rail_width', look: 'otto_workspace_look',
};
export function savedLayout(task: TaskLayout | null, read: (key: string) => string | null) {
  const get = (key: string) => read(layoutKey(key, task));
  const look = workspaceLook(get(geometryKeys.look) ?? task?.look ?? null);
  const first: RightPanelTab | undefined = task?.tabs[0];
  const open = get(geometryKeys.right);
  return {
    task, look, preferredRail: savedRail(look, get),
    rightOpen: open === null ? !!first : open === '1',
    rightTab: (get(geometryKeys.rightTab) ?? first ?? 'git') as RightPanelTab,
    rightWidth: clampRight(Number(get(geometryKeys.rightWidth)) || task?.panelWidth || 440),
    railWidth: clampRail(Number(get(geometryKeys.railWidth)) || task?.railWidth || 240),
  };
}
