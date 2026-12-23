import type { MenuItem } from '../../lib/contextmenu.svelte';

/** What the Git page's second row reads from the open repository's toolbar. */
export interface GitBarState {
  /** A local operation (checkout, stash, commit) holds the repository. */
  busy: boolean;
  running: string | undefined;
  noRemote: boolean;
  /** Stashes in the list; undefined until it is read. */
  stashes: number | undefined;
  /** The branch's state in words ("1 to pull"). */
  words: string;
}

/** GitToolbar's exports: the one place the repository's verbs run from. */
export interface GitToolbarHandle {
  menuItems: () => MenuItem[];
  barState: () => GitBarState;
  switchBranch: (anchor: HTMLElement, filter: boolean) => void;
  newBranch: () => void;
  stash: () => void;
  pop: () => void;
  stashMenu: (e: MouseEvent) => Promise<void>;
}
