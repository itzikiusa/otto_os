// The Git page's own chords (G-545) — one table for its key handler
// (GitPage's page claim) and the ⌘K hints (gitCommands.ts); the ? sheet
// (keys.ts KEYMAP) lists the same rows (unit/gitChords.test.ts). None shadows an app-level chord (unit/gitChords.test.ts
// runs each through the global key map); they act only while Git is the page.

export interface GitChord {
  /** The ⌘K command it runs (registered by GitToolbar). */
  id: string;
  keys: string;
  label: string;
  /** `KeyboardEvent.code` letter (⌥ changes `key` on a Mac). */
  code: string;
  shift?: boolean;
  alt?: boolean;
}

export const GIT_CHORDS: readonly GitChord[] = [
  { id: 'git.fetch', keys: '⌘⇧F', label: 'fetch', code: 'KeyF', shift: true },
  { id: 'git.pull', keys: '⌘⇧L', label: 'pull', code: 'KeyL', shift: true },
  { id: 'git.push', keys: '⌘⇧P', label: 'push (or publish) the branch', code: 'KeyP', shift: true },
  { id: 'git.stash', keys: '⌥⌘S', label: 'stash the working changes', code: 'KeyS', alt: true },
  { id: 'git.switch-branch', keys: '⌘⇧O', label: 'switch branch (type to filter)', code: 'KeyO', shift: true },
];

/** The command id `e` asks for, or null. */
export function gitChordFor(e: KeyboardEvent): string | null {
  if (!(e.metaKey || e.ctrlKey)) return null;
  return GIT_CHORDS.find((c) => c.code === e.code && !!c.shift === e.shiftKey && !!c.alt === e.altKey)?.id ?? null;
}

/** The display chord of a command, for its ⌘K row. */
export function gitShortcut(id: string): string | undefined {
  return GIT_CHORDS.find((c) => c.id === id)?.keys;
}
