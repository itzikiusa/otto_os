// These are owned by the macOS menu before a keydown reaches the webview.
// Keep in sync with apps/desktop/src-tauri/src/lib.rs.
import { KEYMAP } from './shortcutSheet.ts';
import { prettyChord } from './chords.ts';

const desktopMenu: Record<string, string> = {
  '⌘,': 'Settings', '⌘Q': 'Quit', '⌘⇧N': 'New window', '⌘T': 'New session',
  '⌘W': 'Close tab', '⌘⇧W': 'Close window', '⌘Z': 'Undo', '⌘⇧Z': 'Redo',
  '⌘X': 'Cut', '⌘C': 'Copy', '⌘V': 'Paste', '⌘A': 'Select all',
  '⌘1': 'Toggle Navigator', '⌘J': 'Toggle Side panel', '⌘⌃⇧R': 'Hard reload',
  '⌘=': 'Zoom in', '⌘-': 'Zoom out', '⌘0': 'Actual size',
};

function canonical(s: string): string {
  const labels: Record<string, string> = { Enter: '↵', Tab: '⇥', Backspace: '⌫', ArrowLeft: '←', ArrowRight: '→', ArrowUp: '↑', ArrowDown: '↓' };
  const key = s.replace(/[⌘⌥⇧⌃]/g, '');
  return [...'⌘⌃⌥⇧'].filter(m => s.includes(m)).join('') + (labels[key] ?? key);
}

export function desktopShortcut(keys: string): string {
  return keys.split(' / ').map(key => desktopMenu[canonical(key)]).filter(Boolean).join(' / ');
}

export function shortcutConflict(accel: string): string {
  if (!accel) return '';
  const glyph = prettyChord(accel);
  const wanted = canonical(glyph);
  const names = new Set<string>();
  if (desktopMenu[wanted]) names.add('Desktop menu · ' + desktopMenu[wanted]);
  for (const group of KEYMAP) {
    if (group.category.startsWith('System-wide')) continue;
    for (const row of group.bindings) {
      if (row.keys.split(' / ').some(k => canonical(k) === wanted)) names.add(group.category + ' · ' + row.label);
    }
  }
  if (/^⌃[1-4]$/.test(wanted)) names.add('Command bar · Switch space');
  if (/^⌃[1-9]$/.test(wanted)) names.add('Sessions · Jump to tab');
  if (wanted === '⌘⇧=') names.add('Zoom · Zoom in');
  return names.size ? glyph + ' is already used in Otto. ' + [...names].join(' • ') + '. Choose another shortcut.' : '';
}
