export type RightTab = 'git' | 'files' | 'notes' | 'activity' | 'outputs' | 'info' | 'browser' | 'api' | 'canvas';
/** What the Side panel can show: a shell tab, or a tab a page contributes
 *  while it is mounted (`page:<name>`, stores/rightPanel.svelte.ts). */
export type RightPanelTab = RightTab | `page:${string}`;
