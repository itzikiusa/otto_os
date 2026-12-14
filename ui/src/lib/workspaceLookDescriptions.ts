import type { WorkspaceLook } from './workspaceLooks';

// Only appearance settings and the palette need the descriptive copy.
// Keep it out of the geometry code shared by every window.
export const lookDescriptions: Record<WorkspaceLook['id'], string> = {
  atlas: 'Grouped sidebar · balanced spacing',
  horizon: 'Top tabs · room for wide diffs',
  paper: 'Text navigation · serif reading column',
  signal: 'Labeled tools · tall targets',
  focus: 'Command search · narrow reading column',
  grid: 'Two columns of tools · square controls',
  prism: 'Inset workspace · translucent chrome',
  relay: 'Centered shortcuts · compact header',
  index: 'Side index · wide reading column',
  studio: 'Top tools with captions · inset canvas',
};
