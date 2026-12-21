export type LeftMode = 'files' | 'search' | 'tags';
export type CenterMode = 'note' | 'graph' | 'empty' | 'docs-agents' | 'file' | 'trash' | 'history';

/** One open page in the vault center pane (persisted per vault). */
export interface VaultTab {
  kind: 'note' | 'file';
  path: string;
}
