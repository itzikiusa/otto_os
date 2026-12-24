import type { MenuItem } from '../../lib/contextmenu.svelte';

/** One of Fetch, Pull and Push as the row draws it. */
export interface GitNetVerb {
  label: string;
  /** Commits it moves ("↓3"). */
  count: string | null;
  title: string;
  disabled: boolean;
}

/** What the Git page's second row reads from the open repository's toolbar. */
export interface GitBarState {
  /** A local operation (checkout, stash, commit) holds the repository. */
  busy: boolean;
  running: string | undefined;
  /** The network operation that runs now: it can be cancelled. */
  net: 'fetch' | 'pull' | 'push' | null;
  fetch: GitNetVerb;
  pull: GitNetVerb;
  push: GitNetVerb;
  /** Commits are ready and nothing else is pending: Push is the accent. */
  pushFirst: boolean;
  /** The remote refused the last automatic fetch's sign-in. */
  refused: boolean;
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
  fetch: () => void;
  pull: () => void;
  /** Pull once with another mode. */
  pullMenu: (e: MouseEvent) => Promise<void>;
  push: () => void;
  /** Reads what Push would send, for its tooltip. */
  peekPush: () => void;
  cancel: () => void;
  switchBranch: (anchor: HTMLElement, filter: boolean) => void;
  newBranch: () => void;
  stash: () => void;
  pop: () => void;
  stashMenu: (e: MouseEvent) => Promise<void>;
}
