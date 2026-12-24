// ---------------------------------------------------------------------------
// Cheat-sheet data — the single source of truth for the `?` overlay
// (ShortcutsOverlay.svelte). Keep these rows in sync with the chords handled
// in keys.ts so the overlay stays accurate; the overlay derives entirely from this.
// The Help guide's tables (modules/help/sections/keyboard-shortcuts.md) carry
// the SAME groups and rows — unit/keymapHelp.test.ts fails on any drift, so
// add a chord in both places (md: `⌃1` – `⌃4` ranges, backticked keys).
// ---------------------------------------------------------------------------

export interface ShortcutBinding {
  /** display chord, e.g. "⌘K" or "⌃1…⌃9" */
  keys: string;
  /** what it does */
  label: string;
}

export interface ShortcutGroup {
  category: string;
  bindings: ShortcutBinding[];
}

export const KEYMAP: ShortcutGroup[] = [
  {
    category: 'App and navigation',
    bindings: [
      { keys: '⌘K', label: 'Floating bar — commands and Ask Otto (the palette sheet on phone, tablet, in a pop-out or with the bar hidden)' },
      { keys: '⌘I', label: 'Ask Otto in plain English (not in a code editor)' },
      { keys: '⌘,', label: 'Open Settings' },
      { keys: '?', label: 'Show the keyboard shortcut sheet' },
      { keys: '⌘1', label: 'Show or hide the sidebar' },
      { keys: '⌘B', label: 'Hide or show this page\'s list (Threads, Files, Tables …)' },
      { keys: '⌥⌘B', label: 'Hide or show this page\'s details pane' },
      { keys: '⌘J', label: 'Show or hide the Side panel' },
      { keys: '⌘⇧← / ⌘⇧→', label: 'Go back / forward through the pages you visited (not while typing in a field)' },
      { keys: '⌘\\', label: 'Open or close the side-by-side pane' },
      { keys: '⌥-click', label: 'On a sidebar item: open it side by side' },
      { keys: '⌥↑ / ⌥↓', label: 'In the sidebar or its collapsed rail: move a Favorite up / down (any row while customizing)' },
      { keys: '⌘F', label: 'Find: in the focused terminal or query editor, else in the active session\'s terminal, otherwise on the page' },
      { keys: '⌘⇧R', label: 'Reload the UI. Sessions keep running in the daemon' },
      { keys: '⌘U / ⌘⇧U', label: 'Update all installed agent CLIs (asks first; not in a text field)' },
      { keys: '⌘⇧S', label: 'Take a snip: capture a screen region and annotate it' },
      { keys: '⌘⇧B', label: 'Broadcast a message to your sessions' },
      { keys: '⌘⇧A', label: 'Open the cross-workspace triage bar (approvals, waiting sessions and workflow runs)' },
    ],
  },
  {
    category: 'Command bar',
    bindings: [
      { keys: '↑ / ↓', label: 'Move through the results' },
      { keys: '↵', label: 'Run the selected row' },
      { keys: '⌘↵', label: 'Ask Otto with what you typed' },
      { keys: '⌃1…⌃4', label: 'Switch space (while the bar has focus)' },
      { keys: 'Esc', label: 'Close space settings, clear the text, then close the bar' },
      { keys: '⇥', label: 'In the palette sheet: switch between Commands and Plain English' },
      { keys: '⌘↵', label: 'In Plain English mode: plan the request' },
    ],
  },
  {
    category: 'Sessions and tabs',
    bindings: [
      { keys: '⌘T', label: 'New session' },
      { keys: '⌃⇧T', label: 'New session, when Otto runs in a browser tab (the browser keeps ⌘T)' },
      { keys: '⌘W', label: 'Close the current tab' },
      { keys: '⌃⇧W', label: 'Close the current tab, when Otto runs in a browser tab' },
      { keys: '⌘⇧T', label: 'Reopen the last closed tab' },
      { keys: '⌃⇥ / ⌃⇧⇥', label: 'Next / previous tab' },
      { keys: '⌘] / ⌘[', label: 'Next / previous session (not in a code editor)' },
      { keys: '⌃1…⌃9', label: 'Jump to session tab 1–9' },
      { keys: '⌥⌘N', label: 'Jump to the next session that needs you' },
      { keys: '← / →', label: 'Move between tabs when a tab has focus (Home / End for the first / last)' },
      { keys: '⌥⇧← / ⌥⇧→', label: 'Move the focused tab left / right (also in the tab\'s right-click menu)' },
      { keys: '⌫', label: 'Close the focused tab' },
    ],
  },
  {
    category: 'New session dialog',
    bindings: [
      { keys: '← / →', label: 'Choose a provider' },
      { keys: '+ / -', label: 'Add or remove one more session of the selected provider' },
      { keys: '⌘↵', label: 'Create the sessions' },
    ],
  },
  {
    category: 'Split panes',
    bindings: [
      { keys: '⌘D', label: 'Split vertically (not in a code editor)' },
      { keys: '⌘⇧D', label: 'Split horizontally' },
      { keys: '⌘⌥← / ⌘⌥→', label: 'Move the focused pane left / right' },
      { keys: '⌘⌥↑ / ⌘⌥↓', label: 'Move the focused pane up / down' },
      { keys: '⌘⌥S', label: 'Swap the focused pane with the next one' },
    ],
  },
  {
    category: 'Terminal',
    bindings: [
      { keys: '⇧↵', label: 'New line in an agent\'s prompt instead of sending it' },
      { keys: '⌘C', label: 'Copy the selected terminal text (⌃C still interrupts)' },
      { keys: '⌘V', label: 'Paste' },
      { keys: '⌘F', label: 'Search the scrollback (also the pane header\'s search button)' },
      { keys: '↵ / ⇧↵', label: 'In terminal search: older / newer match' },
      { keys: '↑ / ↓', label: 'In terminal search: step through the full-scrollback results list' },
      { keys: '⌘+ / ⌘- / ⌘0', label: 'Terminal font bigger / smaller / reset (while the terminal has focus)' },
    ],
  },
  {
    category: 'Find on page',
    bindings: [
      { keys: '↵ / ⇧↵', label: 'Next / previous match' },
      { keys: 'Esc', label: 'Close find' },
    ],
  },
  {
    category: 'Zoom',
    bindings: [
      { keys: '⌘+', label: 'Zoom in (the terminal font when a terminal has focus)' },
      { keys: '⌘-', label: 'Zoom out' },
      { keys: '⌘0', label: 'Reset zoom' },
    ],
  },
  {
    category: 'Desktop app menus',
    bindings: [
      { keys: '⌘⇧N', label: 'New window' },
      { keys: '⌘Q', label: 'Quit Otto and remember your windows for next launch' },
      { keys: '⌘H', label: 'Hide Otto' },
      { keys: '⌘M', label: 'Minimise the window' },
      { keys: '⌃⌘F', label: 'Enter or exit full screen' },
      { keys: '⌘A', label: 'Select all' },
      { keys: '⌃⌘Space', label: 'Emoji & Symbols picker' },
    ],
  },
  {
    category: 'System-wide (desktop app, work in any app)',
    bindings: [
      { keys: '⌥Space', label: 'Show or hide the Otto bar over any app' },
      { keys: '⌘⌃⇧2', label: 'Take a snip' },
    ],
  },
  {
    category: 'Threads',
    bindings: [
      { keys: '⌘T', label: 'New thread (instead of a terminal session)' },
      { keys: '⌥⌘↓ / ⌥⌘↑', label: 'Next / previous thread in the list' },
      { keys: '⌥⌘N', label: 'Open the next thread that needs you' },
      { keys: '⌘K', label: 'Threads first: ↵ opens one, ⌘↵ opens it beside the current one' },
      { keys: 'F2', label: 'Rename the thread (or double-click its title)' },
      { keys: '⌘Z', label: 'Undo the last pin, Move to History or side-chat dismiss (outside a text field)' },
      { keys: '↵ / ⌘↵', label: 'Send; while the agent works, the default delivery (Queue or Steer) / the other one' },
      { keys: 'Esc / ⌘.', label: 'Stop the agent (Esc twice when the composer has text)' },
      { keys: '⌘↵ / ⌘⌫', label: 'With an approval waiting and the composer empty: Allow once / Deny' },
      { keys: '⇧⇥', label: 'Turn Plan mode on or off' },
      { keys: '↑ / ↓', label: 'In an empty composer: earlier / later prompts you sent in this thread' },
      { keys: '⌥↑ / ⌥↓', label: 'In a long thread: previous / next message of yours (not while typing)' },
      { keys: '⌘F', label: 'Find in the thread, older loaded messages included' },
    ],
  },
  {
    category: 'Page shortcuts',
    bindings: [
      { keys: '⌘S', label: 'Save what you are editing: a Vault note, a skill, a Design Hall artifact, a brand kit, an API request or a database query' },
      { keys: '⌘E', label: 'In a Vault note: switch between editing and reading' },
      { keys: '⌘O / ⌘N', label: 'On the Vault page: open or switch vault / new note' },
      { keys: '⌘F', label: 'In the Git graph: search commits instead of the page' },
      { keys: '⌘⇧F', label: 'On the Git page: fetch' },
      { keys: '⌘⇧L', label: 'On the Git page: pull' },
      { keys: '⌘⇧P', label: 'On the Git page: push (or publish) the branch' },
      { keys: '⌥⌘S', label: 'On the Git page: stash the working changes' },
      { keys: '⌘⇧O', label: 'On the Git page: switch branch (type to filter)' },
      { keys: '⌘B', label: 'In a Database query: collapse or restore the schema sidebar' },
      { keys: '⌥⌘V', label: 'In a Database query: paste from the clipboard ring (copies made in Otto)' },
      { keys: '⌘R', label: 'In a live browser tab: reload the page instead of Otto' },
      { keys: '⌘↵', label: 'On the API page: send the request' },
      { keys: '⌘T', label: 'On the API page: new request tab instead of a new session' },
      { keys: '⌘D', label: 'On the API page: duplicate the request instead of splitting' },
      { keys: '⌘⌥← / ⌘⌥→', label: 'In a Database pane: previous / next query tab instead of moving the pane' },
      { keys: '?', label: 'In a Kubernetes cluster view: that view\'s own key hints instead of this sheet' },
    ],
  },
];
