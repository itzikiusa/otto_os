// A look owns the navigation geometry and reading measure. Theme, scheme,
// custom accent, side-panel widths and module order stay independent.
export const workspaceLooks = [
  { id: 'atlas', name: 'Atlas', description: 'Grouped sidebar · balanced spacing', rail: 'icons', darkAccent: '', accent: '' },
  { id: 'horizon', name: 'Horizon', description: 'Top tabs · room for wide diffs', rail: 'tabs', darkAccent: '#76a6ff', accent: '#3069de' },
  { id: 'paper', name: 'Paper', description: 'Text navigation · serif reading column', rail: 'text', darkAccent: '#e2946b', accent: '#a44e2c' },
  { id: 'signal', name: 'Signal', description: 'Labeled tools · tall targets', rail: 'labels', darkAccent: '#49b4ae', accent: '#007875' },
  { id: 'focus', name: 'Focus', description: 'Command search · narrow reading column', rail: 'search', darkAccent: '#aaaac2', accent: '#656677' },
  { id: 'grid', name: 'Grid', description: 'Two columns of tools · square controls', rail: 'grid', darkAccent: '#cc8cc8', accent: '#974695' },
  { id: 'prism', name: 'Prism', description: 'Inset workspace · translucent chrome', rail: 'icons', darkAccent: '#a99aff', accent: '#7054d5' },
  { id: 'relay', name: 'Relay', description: 'Centered shortcuts · compact header', rail: 'strip', darkAccent: '#e480a2', accent: '#b03b61' },
  { id: 'index', name: 'Index', description: 'Side index · wide reading column', rail: 'index', darkAccent: '#8eb878', accent: '#426633' },
  { id: 'studio', name: 'Studio', description: 'Top tools with captions · inset canvas', rail: 'captions', darkAccent: '#5cb5de', accent: '#186d98' },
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
