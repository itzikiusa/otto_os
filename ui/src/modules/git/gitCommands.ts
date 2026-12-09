// ⌘K: the open repo's verbs (G-543), every one listed — one that can't run
// now stays, dim, with the reason — and each with its Git chord (G-545,
// lib/gitChords.ts), which GitPage runs through the same entries.

import type { Command } from '../../lib/commands.svelte';
import { gitShortcut } from '../../lib/gitChords';

/** Why each verb can't run now (`undefined` = it can). */
export interface GitVerbState {
  branch: string;
  upstream: string | null;
  fetchWhy?: string;
  pullWhy?: string;
  pushWhy?: string;
  /** The working tree is clean: nothing to stash or commit. */
  clean: boolean;
  /** There are no stashes. */
  noStash: boolean;
}

export interface GitVerbActions {
  fetch(): unknown; pull(): unknown; push(): unknown; newBranch(): unknown; switchBranch(): unknown;
  stash(): unknown; stashNamed(): unknown; pop(): unknown; browseStashes(): unknown; commit(): unknown; search(): unknown;
}

export function gitRepoCommands(s: GitVerbState, a: GitVerbActions): Command[] {
  const clean = s.clean ? 'Nothing to change — the working tree is clean' : undefined;
  const noStash = s.noStash ? 'There are no stashes' : undefined;
  const cmd = (id: string, title: string, keywords: string, why: string | undefined, run: () => unknown): Command => ({
    id, title, group: 'Git', keywords, shortcut: gitShortcut(id), disabled: !!why, detail: why, run: () => { if (!why) void run(); },
  });
  return [
    cmd('git.fetch', 'Fetch', 'remote refresh update', s.fetchWhy, a.fetch),
    cmd('git.pull', 'Pull', 'upstream merge rebase', s.pullWhy, a.pull),
    cmd('git.push', s.upstream ? 'Push' : 'Publish branch', `upload ${s.branch}`, s.pushWhy, a.push),
    cmd('git.commit', 'Commit…', 'compose message working changes', clean, a.commit),
    cmd('git.switch-branch', 'Switch branch…', 'checkout change go to branch', undefined, a.switchBranch),
    cmd('git.branch', 'New branch…', `create checkout from ${s.branch}`, undefined, a.newBranch),
    cmd('git.stash', 'Stash', 'save shelve working changes', clean, a.stash),
    cmd('git.stash-named', 'Stash with message…', 'save shelve name untracked', clean, a.stashNamed),
    cmd('git.pop', 'Pop the newest stash', 'unstash apply restore', noStash, a.pop),
    cmd('git.stashes', 'Browse stashes…', 'stash list apply drop', noStash, a.browseStashes),
    { ...cmd('git.search', 'Search history…', 'find commit sha message author', undefined, a.search), shortcut: '⌘F' },
  ];
}
